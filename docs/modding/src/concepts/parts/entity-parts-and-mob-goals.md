# Entity parts and mob goals

Register an `EntityPart` with `r.entity_part` to attach code to an entity type. Individual
entities of that type share the part, not their attachments.

## Picking while riding

`can_rider_interact` mirrors NeoForge's `IEntityExtension.canRiderInteract`. Attach an
`EntityPart` to the candidate's entity type and set `event.allowed = true` to let a
rider pick it like an unrelated entity. The output starts false; parts run in
dependency order and the last write wins. The hook exposes `event.subject: EntityClientScope<'_>`
(borrow the candidate's read-only `EntityClientView` with `with_view`, or `&mut dyn ClientHost`
sequentially with `host()`) and a writable `event.allowed: bool`.

The ordinary client pick excludes entities sharing the camera's root vehicle,
including other passengers, not just the directly ridden entity. The shared
accumulator preserves vanilla's running-nearest-zero exception: picking from
inside a box sets nearest to zero, and a later same-root intersection can replace
the hovered entity without changing nearest. The hook is asked only when a
non-inside candidate reaches that same-vehicle branch; true applies ordinary
nearest selection instead. No part subscription means no hook-buffer work or
dispatch. Subscribed picks reuse a retained candidate buffer. Tick and frame picks
both use it. Attack-range component rays do not exclude root-vehicle relatives
and never ask this hook. Server interaction checks remain reach-only.

The existing family traversal order is retained; exact vanilla section and
within-section insertion ordering is a separate engine correction.

## Entity events of a thrown type

`handle_entity_event` is vanilla's `Entity.handleEntityEvent` for a content mod's thrown
projectile, on the client. Attach an `EntityPart` to the thrown type, draw from `event.random`,
take item crumbs from `host.item_particle_options` and spawn each with `host.add_particle`.
`Flow::Cancel` takes the event: event 3's eight crumbs at rest are not spawned. `Flow::Continue`
leaves the game's handling.

```rust,ignore
fn handle_entity_event(&self, event: &mut HandleEntityEventEvent<'_>) -> Flow {
    if event.id != 3 {
        return Flow::Continue;
    }
    let (Some(at), Some(stack)) = (event.subject.with_view(|e| e.position()), event.stack) else {
        return Flow::Continue;
    };
    let Some(crumb) = event.subject.host().item_particle_options(stack) else {
        return Flow::Continue;
    };
    for _ in 0..12 {
        let velocity = std::array::from_fn(|_| (f64::from(event.random.next_float()) - 0.5) * 0.08);
        event.subject.host().add_particle(&crumb, at, velocity);
    }
    Flow::Cancel
}
```

## Entity tags

On the server, `entity.tags(host)` lends an `EntityTags<'_>` view of the entity's scoreboard
tags (`Entity.entityTags()`), not its entity-type registry tags. A live entity without tags
gives an empty view (`tags.is_empty()`); a stale handle, client or snapshot without live tags
gives `None`. A goal can read its own mob's tags and the tags of other live mobs lent to the tick.

Use `entity.tags(host).is_some_and(|tags| tags.contains("mymod:marked"))` for an exact match
without allocating. View equality compares exact UTF-16 tag membership, ignoring order and
repeated entries. `tags.iter_utf16()` yields tags in the tag set's own traversal order (not the order they were added), so use
`a.iter_utf16().eq(b.iter_utf16())` when the order matters. To keep the old `Vec<String>`
equality, including replacement characters for unpaired surrogates, compare
`a.iter_utf16().map(String::from_utf16_lossy).eq(b.iter_utf16().map(String::from_utf16_lossy))`.

Use `String::from_utf16(units)` to reject unpaired surrogates, `String::from_utf16_lossy(units)`
for the same replacement characters as `/tag ... list`, or `units.to_vec()` to keep the exact
units after the host borrow ends. For the old replacement-character membership check, use
`tags.iter_utf16().any(|units| String::from_utf16_lossy(units) == name)`.

## Goals

`r.entity_part("minecraft:zombie", ZombieGoals)` attaches an `EntityPart` to one entity type, a mod's
own or vanilla's. Its method `register_goals` runs at every `Mob` construction of that type —
spawned or loaded, the moment vanilla's `registerGoals` fan-out ends — and the goals it adds join the
mob's two selectors beside the species' own, with the same priorities, flag locks and interruption:

```rust,ignore
struct ZombieGoals;
#[mod_api::sunrise_part]
impl EntityPart for ZombieGoals {
    fn register_goals(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut RegisterGoalsEvent<'_, '_>,
    ) {
        // event.goals.mob().id() is "minecraft:zombie": branch as per-species code does.
        event.goals.add_goal(7, Stare::default());
        event.goals.add_target_goal(3, Remember::default());
    }
}
```

`goals.add_goal(priority, goal)` and `goals.add_target_goal(priority, goal)` are `GoalSelector.addGoal`
on the mob's two selectors; `GoalFlags` claims `MOVE`, `LOOK`, `JUMP` and `TARGET` as vanilla's `Goal.Flag`
does, and an eligible goal with a higher priority (a lower number) interrupts a running goal
holding the same flag only when the running goal's `Goal::is_interruptable` returns true. A goal
object is per mob, built fresh at every construction, and its state is never saved: a goal that needs
memory across loads keeps it in attachments. The goal wrapper and read view are created only where a mod goal runs.

A `Goal` reads and writes through its `GoalContext`: `mob()` is a fresh handle of the mob it runs on,
`host()` the tick's read view, `random()` the mob's own random (`mob.getRandom()`, so a mod's draws
keep the mob's stream in shape). The read view answers the ticking mob itself directly, the player the
tick sees, and every other entity from the tick's snapshot — a `getEntities` of the moment the mob
list was taken out — so a read the snapshot does not carry (a mob's gear or effects, its species id)
answers `None`, and the handle docs mark the reads that carry the snapshot rule. Writes apply to the
mob itself through the engine's own paths: `move_to(pos, speed)` and `stop_navigation()`
(`PathNavigation`), `move_to_path(Vec<PathNode>, speed)` to follow a path the mod computed.
It returns `Result<(), MoveToPathError>`: `NotFinite` for a non-finite speed or coordinate,
`Unavailable` when no navigable mob is available, and `Empty` when no node remains after trimming.
`NotFinite` and `Unavailable` preserve navigation; `Empty` leaves no path in progress.
The engine classifies and trims every supplied node and follows the path as given. As in vanilla,
a block change on the path re-searches to the target the navigation last searched for (with none,
the path is kept), and the stuck check drops it. Unloaded and out-of-world positions
are classified using void air without loading chunks; finite positions are not refused for their
size. Submission, classification and trimming take linear work and allocate per-node storage.
Optional per-node type overrides are not supported: the engine supplies every classification.
Other writes include `look_at(pos)` (`LookControl`), `jump()`, and `set_target(Option<LivingRef>)`
(`Mob.setTarget`, with the write handle's rules: a fox, an enderman or a zombified piglin stores it
with its setter's side effects, and a brain-backed species refuses, since its target is a brain
memory that `MobRef::set_brain_target` writes from a server host). Writes to other entities
are not part of a goal; the write handles a `ServerHost` takes do not exist in a goal tick.
Clearing a fox's target ends defending without changing its trusted entities. An enderman's
target controls its creepy flag and attacking speed modifier; clearing it also clears its stared-at
flag. A zombified piglin schedules its first anger sound and next alert when it acquires a target
from none, not when switching between targets. Targeting a player does not count as player damage.
A goal moves its own mob with `set_delta_movement([x, y, z])` and `add_delta_movement([x, y, z])`
(`Entity.setDeltaMovement` and `addDeltaMovement`, in blocks a tick), and reads the current value with
`delta_movement()`, as `LeapAtTargetGoal` and `DolphinJumpGoal` do. The write applies at once, inside the
mob's AI step, so the travel that follows in the same tick uses it, and clients see it through ordinary motion
tracking. A component that is not finite (in the delta or the sum) answers false and leaves the velocity
unchanged; nothing is clamped.


## Part state

An entity Part that keeps a value on each entity of its type (a robot's charge, a mob's mood)
declares it with `EntityPartState` and attaches with `r.entity_part_with_state(kind, part)`, beside
`entity_part`. The value lives in the entity's attachment map, saved with the entity through the
attachment codec and kept by transactions, through the same calls and rules as
[block entity Part state](block-entity-types.md#part-state).

```rust,ignore
struct Robot {
    charge: AttachmentKey<u32>,
}
impl EntityPartState for Robot {
    type Data = u32;
    fn state_key(&self) -> &AttachmentKey<u32> {
        &self.charge
    }
}
// Inside Hooks::register(&self, r: &mut dyn Registrar, _) (returns `()`):
if let Ok(charge) = r.register_attachment_type(
    AttachmentDescriptor::new("mymod:charge", || 0).serialize(CHARGE_CODEC),
) {
    let _ = r.entity_part_with_state("mymod:robot", Robot { charge });
}

let full = self.edit_state(host, robot, |_, _tx, charge| {
    *charge += 1;
    *charge >= 100
})?;
```

- `state` and `state_existing` lend a snapshot value and insert nothing. `edit_state` lends the
  mutable draft and transaction context in a nested transaction, as for block entities. If the transaction cannot open, it returns
  `PartStateError::Unavailable` without calling the edit closure.
- Every call checks the handle first:
  - a handle of another world open, or of an entity that was removed (or whose removal waits for
    the root commit), unloaded or moved under a new id, gives `PartStateError::Stale`, and
    `edit_state` creates no map;
  - an entity resident in another level than the host's gives `OtherLevel`;
  - an entity out of its level's lists for its own tick gives `HolderBusy`.
- A reloaded entity has a new handle, which reads the saved value; a value without a codec is gone.
- Changing level, a lone mob or general entity is rebuilt under a new id: the old handle is `Stale`,
  and the state arrives with the entity under its new id. A vehicle a player rides keeps its id, and
  its handle still resolves in the new level. Travel fires no join or leave hook, and Part state
  expects none: a mod that needs continuity follows the entity's UUID, not its `EntityRef`.
- Inside an action that is rolled back after the entity changed level, the state stays with the
  entity under its new id, and the old handle stays `Stale`. The map's own writes inside the action
  roll back, and the old level's attachment queries still see the entity until the action ends.
- Only mob types (vanilla and mod) and mod general entity types keep Part state, the kinds whose
  entity Parts the game consults. The type is checked once every type is known, when the game loads:
  `minecraft:player` (a player's respawn identity is not decided yet), every other vanilla family
  (boats, minecarts, items, projectiles, armor stands...) and an unknown id refuse the load with
  `PartStateRefusal::EntityKind`, naming the type. `entity_part` itself checks no type.
- The declaration is refused at the call as for block entities, copying on death included. Part
  state is server-side. Its registration errors, residency checks and state errors are
  local values; only the attachment's state value is saved through its codec.

## Brain behaviors

`EntityPart::register_behaviors` receives a `RegisterBehaviorsEvent` carrying `event.behaviors: &mut BehaviorRegistrar<'_>` whenever a brain-driven species builds or rebuilds its brain. Use `event.behaviors.add(activity, priority, min_duration, max_duration, requirements, behavior)` to join a fresh `Behavior` to the species' supported activity. Registration returns a `BehaviorRefusal` for an unsupported activity or invalid duration. Behaviors start and stop in vanilla `Brain.tick` order: priority, activity bucket, then insertion order, with mod behaviors after vanilla behaviors in the same bucket. Their state is not saved. `BehaviorCx` provides the mob, host, random source and typed brain memory access; each species refuses memories it does not support.

## Spawn groups and shearing

The part's `spawn_cluster_size` changes how large a natural spawn group of the type grows
(`Mob.getMaxSpawnClusterSize`); [controlling spawns](../../how-to/world/spawning.md#changing-how-large-a-spawn-group-grows)
shows it.

`is_shearable` and `on_sheared` make the type shearable, as NeoForge's `IShearable` does: shears in a player's
hand and a dispenser's ask `is_shearable` first with an `IsShearableEvent` carrying `event.entity`,
`event.player` and a lazy `event.shears: ItemStackView<'_>`, and the part that says `Some(true)` shears the
entity in `on_sheared` by pushing drops into `event.drops: &mut Vec<ItemStack>`, which the game spawns before
damaging the shears. `Some(false)` keeps the entity unsheared, and `None` leaves it to the species (a sheep
keeps shearing as vanilla's does).
Both hooks run on both sides, as `ShearsItem.interactLivingEntity` does: their first parameter is a `HostSide`, a client predicting a player's click answers `is_shearable` and runs `on_sheared` on its copy of the mob, and the drops, the shears' damage and a dispenser's shearing stay the server's.

## Equipped durability

`living.hurt_and_break(host, slot, amount)` changes equipped durability on the server;
negative amounts repair. It returns the pre-shrink stack only on break, and `None` when
nothing breaks or the entity or slot is unavailable. Creative players' equipment is
exempt. The operation does not fire equip effects.

Vanilla mobs do not wear out their head, chest, leg or foot armor. For a mob that should,
`living.hurt_armor(host, damage_type, damage, slots)` wears the listed pieces as
`LivingEntity.doHurtEquipment` does for a player: `damage` is the hit before armor absorbed
any, a `#minecraft:bypasses_armor` type wears nothing, and `armor_hurt` hears the pieces and
may change or cancel the wear. Call it once for a hit the mob took, from code that holds a
`ServerHost` such as a command executor, with `&[Head, Chest, Legs, Feet]`. It returns `false`
inside a transaction, because a worn-out piece cannot be taken back, and from an `armor_hurt`
listener, which changes the wear through `new_damage` instead.

`mob.set_wanted_position(host, [x, y, z], speed)` writes `MoveControl` directly,
without pathfinding or requiring loaded terrain. `wanted_position(host)` and
`speed_modifier(host)` read its stored position and speed, including after the
wish is consumed. The mob moves by its own control; its AI may replace the wish
next tick. Finite negative speed is accepted as in vanilla. Non-finite coordinates
return `WantedPositionError::NonFinitePosition`; non-finite speed returns
`NonFiniteSpeed`. Refused inputs leave the old wish intact. The setter returns
`Ok(false)` (reads return `None`) for stale handles, clients, the dragon and mobs
held out of the level. These methods are server side.

A slime, magma cube or sulfur cube ignores the wanted position: its `SlimeMoveControl` hops
by a direction instead. `mob.set_slime_direction(host, yaw, aggressive, speed)` is
`setDirection(yRot, aggressive)` then `setWantedMovement(speed)`, the pair the slime's own goals
steer with: it turns to `yaw` (degrees, `getYRot`'s convention: `atan2(-dx, dz)` toward a point)
and hops at `speed`, a third as often when `aggressive`. Its goals may replace the direction on
their next tick. It returns false, with nothing changed, for any other mob, a non-finite yaw or
speed, a stale handle, a client and the dragon. It is server side.

The mob handle also reads `can_open_doors`, `can_pass_doors`, and `can_float`
and writes them with `set_can_open_doors`, `set_can_pass_doors`, and `set_can_float`.
Reads take `&dyn Host`; writes take `&mut dyn ServerHost`. Set these navigation
wishes from `entity_join`; the mob's own setup may set them again. Each setter
changes only its flag and leaves any current path intact. Reads return `None`
and writes return `false` for stale handles, clients, mobs held out of the level,
and mobs without ground or flying navigation (including water and amphibious navigation).
