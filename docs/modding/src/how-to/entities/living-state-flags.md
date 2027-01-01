# Living entity state

`host.living(entity)` and `host.mob(entity)` give you handles for living entities and mobs. State flags follow vanilla ownership: the ones `LivingEntity` owns read and write through `LivingRef`, the ones
`Mob` owns through `MobRef`. Reads take the shared host, writes the server one; a stale handle or a kind the game keeps
no such state for reads `None` and writes `false`, as every handle does.

## Living flags

Through `LivingRef`: the glide (`is_gliding`, `gliding_ticks`, `start_gliding`, `stop_gliding`), the sleep of a server player or a
villager (`is_sleeping`, `sleeping_pos`, `start_sleeping`, `stop_sleeping`, `set_sleeping_pos`, `clear_sleeping_pos`),
the jump of the player in place (`is_jumping`, `set_is_jumping`), the jump cooldown (`no_jump_delay`:
`LivingEntity.noJumpDelay`, 10 after a ground jump and counting down, for the player in place and mobs on a server and the
local player on a client), climbing (`is_climbing`, the same `onClimbable`
movement uses, including the gliding exclusion for vines), the baby read (`baby`) and shield blocking
(`is_blocking`: `LivingEntity.isBlocking`, an item with `blocks_attacks` in use past its block delay, for players
and mobs). Server player sleep writes
work for the integrated owner, LAN guests and dedicated-server guests in the level in place, both inside and
outside their own turn; guests in another dimension and fake players refuse all four sleep writes without
mutation. A suspended outer actor is unavailable during a nested turn. Glide counters and starts and stops follow the
same authoritative body across turns. `start_gliding` is vanilla's raw `startFallFlying` flag write, not
`tryToStartFallFlying`: it does not check the glider, the ground, levitation or a liquid, so the caller decides. A
client mod starts the local player's glide with `ClientHost::start_local_player_gliding` from `player_tick_pre`; the
tick then reports `START_FALL_FLYING` as a jump-started glide does. These reads do not add client tracked-entity coverage.

`start_sleeping` requires a bed with an available sleep shape before changing any state (a villager also refuses an
occupied bed). It moves the sleeper onto that shape and occupies the bed. `stop_sleeping` stands the sleeper up
beside the bed with the normal wake animation, teleport and pose sync; the usual level pass frees a player's bed.
`set_sleeping_pos` and `clear_sleeping_pos` only change a player's sleeping position/pose, without moving them,
occupying a bed or playing a wake animation. The next entity sync publishes the changed pose and bed to clients.
Villagers use `start_sleeping`/`stop_sleeping`, not the raw player position setters.

## Sprinting

`EntityRef::is_sprinting` reads `Entity.isSprinting` and `EntityRef::set_sprinting(host, sprinting)` sets it
(`Entity.setSprinting`, server only): a player's flag with the movement speed modifier that goes with it, or a mob's flag, which the
mob's movement speed already reads as that modifier (a cat's or ocelot's own AI may set it again on its next step). It returns `false` for a stale
handle, on a client and for a kind with no sprinting flag. The read also answers on a client: the local player's
predicted flag, or a tracked entity's synced one. It is the flag `Entity.isSprinting` reads, not
the player's sprint key: a player's own client sets its flag again from its input.

## Pose

`EntityRef::pose` reads `Entity.getPose` and `EntityRef::set_pose(host, pose, hold)` sets it (`Entity.setPose`,
server only), so a mod can lay a mob down or make an entity crawl. `pose` is a `Pose`; the entity's box and eye height
follow `getDimensions(pose)` at once and the pose goes out to the clients as the synched `DATA_POSE`. Sleeping is the
fixed 0.2 box of every living entity, a player's box follows `Avatar.POSES`, and any other pose gives a mob its own
default box. It returns `false` for a stale handle, on a client, for a kind with no pose (items, armor stands,
projectiles), for a pose a player cannot take (a player takes `Standing`, `FallFlying`, `Sleeping`, `Swimming`,
`SpinAttack` and `Crouching`), for a warden, breeze or camel, which read their pose from their own state, for a
mannequin, whose pose is its avatar stance, and for a sleeping villager (wake it with `stop_sleeping` first). Unlike
vanilla's `refreshDimensions`, it does not move the entity out of a block a grown box now overlaps.

The engine's own pose updates decide how long a pose lasts:

- A player's pose is recomputed every tick (`Player.updatePlayerPose`, from `Player.getDesiredPose`: sleeping,
  gliding, swimming, sneaking). A pose set with `hold: false` is taken back at the next tick. With `hold: true` that update
  leaves the pose as set, fitting or not, until a later `set_pose` call without `hold` releases it; the held pose is also
  what the other players are sent.
- A mob keeps the pose it was given until something sets it again. `hold` has no effect on a mob, and a mob AI that sets
  its own pose (a frog's, a goat's or a cat's) does so on its next step.
- A remote player's own client predicts its pose itself every tick, so a held pose is shown to the other players, not
  in that player's own first-person view.

## No gravity

`EntityRef::no_gravity(host)` reads `Entity.isNoGravity` and
`EntityRef::set_no_gravity(host, enabled)` sets it on the server. Both cover every kind of
entity, saved as `NoGravity`, including an `EntityRef` resolved from
`ItemPart::on_entity_item_update`; an item honours the flag in its own tick. Only a stale
handle reads `None` and refuses the write, and so do a fishing bobber, a leash knot and a
dragon's part, which keep no entity data. The write marks the item for its next sync, as it
does for a mob. `is_silent`, `glowing` and `permanently_invulnerable` and their setters
(`Silent`, `Glowing`, `Invulnerable`) work the same way for every kind.

## Fire, water and consumption

`EntityRef::is_on_fire(host)` reads vanilla `Entity.isOnFire` on either side: an entity that is not
fire immune and has positive fire ticks or, on a client, synced shared flag 0. It covers every kind of
entity, and every entity a client tracks (a general entity's `Fire`, with `fire_ticks` and
`set_remaining_fire_ticks`, is synced as bit 0 of the shared flags). On a client it reads that
client's copy, including the local player's predicted timer, not a server query. The synced fire
flag does not populate the client's remaining fire ticks.

`EntityRef::fire_immune(host)` reads type immunity or a live grant on that side, not
separate species-specific damage rules. On the server, use `set_fire_immunity(host, immune)` for a player, mob or armor
stand. Granting it stops ignition and fire damage and silently clears any existing burn.
Clearing the grant cannot remove built-in immunity. The grant belongs to the live body:
it is not saved, a replacement body (including a respawn) starts without it, and a level
transfer keeps it only if it carries the same body. The last write wins.

For equipment-driven immunity, recompute the grant from the wearer's gear on the server and
use `set_client_fire_immunity(host, immune)` on the client copy from its synced equipment.
There is no grant packet: fire itself still uses vanilla's synced flag. The client grant only
affects local prediction and drawing, without replacing remote entities' synced fire state.
It ends when that entity copy is discarded.

`EntityRef::is_under_water(host)` reads `Entity.isUnderWater` for players and mobs on either side:
the previous eye-in-water sample AND current water contact. The local client player follows the
`LocalPlayer.isUnderWater` override instead: its saved eye sample alone, even when current water
contact is false. It is deliberately not equivalent to checking the current `eye_fluid` sample.
`entity.eye_fluid(host)` returns `Some(Some(id))` with an `&'static str` in fluid and
`Some(None)` in air. Both reads return `None` for unsupported kinds or stale handles.
`entity.visit_fluid_heights(host, &mut visit)` lends each body contact's ID and depth,
deepest first, with water before lava on a tie. No contacts is a successful empty visit.
A retired handle returns `EntityReadError::Stale`; a parked or otherwise unreadable body
returns `EntityReadError::Unavailable` without calling the visitor.

On the server, `LivingRef::can_breathe_underwater(host)` reads whether the mob's type is currently in
`minecraft:can_breathe_under_water`. It does not predict drowning: it ignores effects, species-specific
breathing overrides and invulnerability.

`EntityRef::is_swimming` reads the swimming flag, not the player's current pose.
[Swimming eligibility](entity-hooks.md#swimming-eligibility) can change entry on
both sides without changing either of the fluid reads above or the conditions
for continuing a swim.

`PlayerRef::trigger_consume_item(host, &stack)` is server-only and fires just
`CriteriaTriggers.CONSUME_ITEM.trigger(serverPlayer, stack)`, the vanilla public call that NeoForge
mods can also use. It uses the same advancement path as food and potions, with the supplied stack,
in the player's own level. It does not eat, update inventory, or award a used statistic.
`Ok(())` means reached, whether or not a criterion matched. Invalid stacks return
`TriggerCriterionError::Stack` before firing; clients return `NotServer`. A stale, offline or
nested-turn displaced player, or a player whose level cannot be entered, returns `PlayerUnavailable`.
The generic `trigger_criterion` refuses this
exact built-in key, not every identifier in the `minecraft` namespace. See [advancement triggers](advancement-progress.md#advancement-triggers).

## Active effects and attributes

`living.visit_effects(host, &mut visit)` passes each `ActiveEffect` by value.
`living.visit_attributes(host, &mut visit)` lends attribute IDs in registry order, and
`living.visit_attribute_modifiers(host, id, &mut visit)` lends an `AttributeModifierView`
for each modifier in addition order. Return `ControlFlow::Break(())` to stop and copy a
borrowed ID only to retain it. An attribute with no modifiers is a successful empty visit;
an unknown or unreadable attribute returns `EntityReadError::Unavailable` instead. Like fluid
visits, these distinguish a retired handle from a body the current view cannot read.

## Portals and leashes

`EntityRef::portal_cooldown` takes `&dyn Host` and reads the remaining portal cooldown in ticks from the
server's portal state: a player's own (the acting player inside its turn and other players outside it), and the
level's for mobs, items, experience orbs, boats, minecarts, primed TNT, falling blocks, arrows and the thrown items
and fireballs a chunk saves, fireworks and tridents; an ender pearl's comes from End gateways only. Zero means no
cooldown; `None` means a kind with no portal cooldown (armor stands, wind charges, the separately modelled dragon and
others), a client, or a stale, parked or otherwise unavailable handle. The read does not load levels.

`EntityRef::set_portal_cooldown` takes `&mut dyn ServerHost` and writes the value the read returns, for the kinds
whose cooldown the level's portal walk owns: mobs, items, experience orbs, boats, minecarts, primed TNT, fireworks,
tridents, arrows and the thrown items and fireballs a chunk saves. A positive value blocks portal entry on the next
tick (and is refilled while the entity stands in a portal), and `0` lets it enter at once. A negative value, a
client-side write and a stale handle are refused (`false`). The write also refuses a player, an acting guest, a
falling block and an ender pearl by name: each keeps its cooldown in a store of its own (the player and guest portal
states, the falling block's saved field, an End gateway traveller) that this write does not own, so a write can only
reach them once that kind has its own owner decision.

On the server, `EntityRef::tick_count(host)` reads the signed 32-bit `Entity.tickCount` for a player, mob, item entity, experience
orb or minecart. A local player and the guest whose turn is running read their active `PlayerMotion`; a guest outside
its turn reads the motion kept in the guest record, or its carried count while a teleport is between bodies. A newly
admitted player with no body has count 0. The value wraps like Java's `int`, and a stale handle or another entity
kind returns `None`.

On a client, the read answers for every entity of the level the client shows, whatever its kind, from the client's
own copy: as in vanilla, each copy counts the ticks the client level gives it from when the server added it
(`Entity.commonTick` in `ClientLevel.tickNonPassenger` and `tickPassenger`), not the server's count. A frozen level
ticks only the players and the entities carrying them. The local player counts before its own update, so also before
it has loaded and while it sleeps. A root counts at its own visit, once its `entity_tick_pre` let it through (a
canceled root does not count that tick), and a passenger counts before its own tick, whatever its Pre answers; a
`player_tick_pre` callback already reads the player's new count. The new local player that a
respawn or a dimension change makes starts again at 0 as soon as it is admitted, and counts from there, before the
server's first teleport gives it a body.

`MobRef::can_use_portal` reads the existing server portal decision for a mob in the current level, including mounts and player riders. It takes `&dyn Host`: `Some(false)` means the mob is ineligible, while `None` means a client, stale or unavailable handle, parked mob, or the separately modelled dragon. It does not load a level.

`EntityRef::leash_holder` takes `&dyn Host` and reads the live lead of a mob or boat. `LeashHolder::Unleashed`
is a definite absence; `Entity` holds an existing entity handle for a player, mob or boat, and `Knot` holds
fence coordinates. `None` means an entity that takes no lead, that the entity or holder is unavailable, that the
level is parked, or that a saved holder has not resolved; this read neither loads a level nor changes the lead.

`EntityRef::leash_to` and `leash_to_knot` take `&mut dyn ServerHost` and hand the lead to a player, mob, boat or
fence as `Leashable.setLeashedTo` does: the entity lets go of any other holder and gets off its vehicle, and neither
`canBeLeashed` nor the distance is asked, so a holder too far away snaps the lead on the next tick. `detach_leash`
drops the lead as an item or removes it; a mob's removal fires `entity_unleash`.

A successful mob mount through `EntityRef::start_riding` drops the mob's lead as an item without a sound
and emits `entity_unleash`. A refused mount leaves the leash alone. Natural mob boarding follows the same rule.

## Physics

`EntityRef::no_physics` takes `&dyn Host` and reads `Entity.noPhysics`: whether the entity's moves pass
through blocks. A player's is its spectator state; a mob's and an unsimulated kind's is the value a mod
wrote, `Some(false)` until then; an armor stand's is `Marker || NoGravity` until a mod writes it; an item
entity reads `None`, because its own tick recomputes the flag from the blocks it is in. The ender dragon, an
area-effect cloud, an ominous item spawner and a shulker bullet start at `Some(true)`, the value their
constructors set, and answer it until a mod writes another.
`set_no_physics` takes `&mut dyn ServerHost` and writes it on the server only.
It is refused for a player, an item entity and a vex, whose own tick rewrites the flag. An arrow's or a
trident's write also updates the synced flag clients read. An armor stand recomputes the flag as
`Marker || NoGravity` when it is loaded, so its write is not persisted; an unsimulated kind keeps the value
in its saved compound.

## Mob flags

Through `MobRef`: `no_ai`/`set_no_ai` (`Mob.isNoAi` and `setNoAi`: the mob stands, saved as `NoAI`),
`is_in_sitting_pose`/`set_in_sitting_pose` (`TamableAnimal.isInSittingPose` and `setInSittingPose`, on the tamable
animals: wolf, cat, parrot, nautilus and zombie nautilus) and
`set_baby` (`Mob.setBaby` through the canonical species-specific setup). Ageable mobs start at their species'
baby age (`-48000` for a sniffer, otherwise `-24000`) or become adults at `0`, including the age-boundary
attribute, navigation and AI changes. Their age is saved as `Age` where the kind saves one. Non-ageable babies,
such as zombies and piglins, keep their non-growing baby state instead. A species with no baby form refuses
`set_baby` without changing anything. The sitting write changes the synced pose only, not the saved
`isOrderedToSit` order, so the pet's own sit goal may write the pose again on its next tick, as vanilla. Neither
`set_baby` nor `set_no_ai` changes `PersistenceRequired`.

`ai_paused`/`set_ai_paused` pause a mob's AI step while its physics runs on, as vanilla's `isImmobile` does for a
dying mob or a stunned ravager. A paused mob skips `Mob.serverAiStep` whole: its Brain or its goal and target
selectors, its navigation and its controls, for brain mobs (allays, piglins, villagers) and goal mobs alike.
`LivingEntity.aiStep` runs with every move input and the jump flag zeroed, so it still falls, swims, is pushed,
knocked back, hurt and killed, which `NoAI` does not allow. Its path, move target, target, running goals and brain
memories are kept and resume on the next AI step, and the navigation timeout does not count the pause. `NoAI` is
neither read nor written. The pause is saved with the mob as an attachment-style value (`sunrise:attachments`,
`sunrise` / `ai_paused`, never a vanilla key) and read back on load. A refusal is a `MobAiPauseRefusal`: `Stale`
(another epoch's handle or no such entity), `Client`, `HeldOut` (a mob held out of the level for its own tick),
`NoAiStep` (the dragon and its parts) or `NotAMob` (a player, an armor stand). None changes anything.

For an Allay, the expiring liked-player memory, liked-note-block cooldown and item-pickup cooldown also
stop during the pause. Passive healing, the duplication countdown, dancing and animation continue.

```rust
{{#include ../../../examples/src/entity_and_native.rs:pause_mob_ai}}
```

The persistence pair `persistence_required`/`set_persistence_required` reads and sets `Mob.isPersistenceRequired`;
vanilla gives that setter no way back. `requires_custom_persistence` is a separate despawn predicate
(`Mob.requiresCustomPersistence` and its species overrides): passengers, leashes and species-specific reasons
such as an enderman carrying a block. It is independent of `PersistenceRequired` and `NoAI`, not an alias for
either flag. The separately modeled dragon has no such predicate and answers `None` to this query, even though
its persistence flag can be read and set. A `/summon` and a spawn egg set their flags before the entity-join hook
runs, so a mod's own write in that hook is what stays.

## Riding topology and resident handles

On the server, `EntityRef` names only an entity resident in the current level.
A rejected Mob passenger can remain a full object in a riding tree without becoming resident;
its saved UUID does not make another object's handle refer to it.

`is_passenger` and `is_vehicle` describe the actual relationships, including
retained off-level objects. Thus `is_passenger` can be `Some(true)` while
`vehicle` is `None`, and `is_vehicle` can be `Some(true)` while `visit_passengers`
completes without visiting anyone. Dying passengers keep their place until removed.

`entity.visit_passengers(host, &mut visitor)` visits resident direct passengers in boarding order.
`entity.visit_indirect_passengers(host, &mut visitor)` visits each passenger before its riders,
walking through retained objects without lending their handles: it still visits a resident grandchild
below an off-level passenger. Both visitors take an `EntityRef` and return `ControlFlow<()>`.
Return `ControlFlow::Break(())` to stop, or `ControlFlow::Continue(())` to visit the next rider.
`Ok(Continue(()))` means the visit completed, even if there were no handles. A stale handle returns
`Err(EntityReadError::Stale)`. A parked server vehicle or otherwise unreadable view returns
`Err(EntityReadError::Unavailable)`. Push handles into your own collection inside the visitor
only if you need to keep a list.

`root_vehicle` also traverses retained intermediaries, but returns `None` if the actual root is
off-level; it never returns a resident descendant in its place. `is_passenger_of_same_vehicle`
compares the actual roots, so two resident entities can share an off-level root even though neither
can obtain its handle. Cyclic relationships have no root and return `None`.

`controlling_passenger` chooses the actual first passenger before checking whether
its handle can be returned. An off-level first passenger means `None`, not a later
resident rider. All these reads refuse stale input handles; none loads a retained
object into the level or exposes a handle for it.

On a client, `vehicle`, `is_passenger`, `visit_passengers`, `root_vehicle` and
`is_vehicle` read the riding relationships sent in the server's passenger
packets. They work for every tracked entity and the local player without a projected body.
A stale or untracked input returns `None` for the optional reads and `Err(EntityReadError::Stale)`
for the visitor while a client world is live. With no live client world, the visitor returns
`Err(EntityReadError::Unavailable)`. Passenger lists for unknown vehicles and entities that cannot
carry passengers (markers and ominous item spawners) are ignored. Unknown
passengers and links that would form a cycle do not board. `visit_passengers`
visits client handles in packet seat order. The other riding reads and all
riding writes are server-only.

A declared general entity can ride a supported vehicle, and players, mobs and
other general entities can ride a general vehicle. The vehicle type's optional
`passenger_attachment` is a local offset in blocks: it rotates with the vehicle's
yaw and defaults to the top center of the declared box. A rider sits at that point
minus its own vehicle attachment. A general rider has no offset of its own.
The client uses the same placement from the server's passenger lists.

Saved passengers of either family go under the root's ordinary NBT `Passengers`
list and leave with the root's chunk. A general type declared `NoSave` can ride
but isn't written to disk and cannot carry a passenger, even when forced.

During boat or cart destruction, mob dismount notifications run, but remaining
riding relationships are unlinked even when a listener cancels. Each mob keeps its
resident or off-level classification, and descendant state remains frozen.
Cancellation can prevent ejection while the vehicle remains live, including
underwater or activator ejection.

## A type's default attributes

`host.entity_type_default_attribute(entity_type, attribute)` reads what a new entity of a type has, with no entity
spawned and before any modifier: `DefaultAttributes.getSupplier(type).getValue(attribute)`, the supplier's base inside
the attribute's range. It works for vanilla's types and mods' registered ones (a mod type's declared row, with the
attributes other mods added to it), on both sides. The Host and typed reload and client setup contexts read the same
published catalog without unwinding. Registration and config contexts do not expose the read.

```rust,ignore
// The Zombie's 20 health and 2 armor, for a screen that lists a mob's stats.
let health = host.entity_type_default_attribute("minecraft:zombie", "minecraft:max_health");
let armor = host.entity_type_default_attribute("minecraft:zombie", "minecraft:armor");
```

`None` means the catalog has not been published yet, the type is not registered or has no attribute supplier
(such as `minecraft:item`), or the supplier has no entry for that attribute. Names are read as `Identifier.parse` reads them: `zombie` and `:zombie` are `minecraft:zombie`.

## Extinguishing fire

`EntityRef::extinguish_fire(host)` exposes vanilla `Entity.extinguishFire` on
players, guests, mobs, armor stands and dropped items. If the entity is burning,
it first emits `minecraft:entity.generic.extinguish_fire` at its feet with volume
0.7 and vanilla's pitch from two ordered random float draws. It then clears
positive remaining fire ticks, preserving a negative fire-immunity countdown.
Intrinsically fire-immune mobs, living entities with a live fire immunity grant,
and dropped stacks resistant to in-fire damage do not count as burning, even when their timer is positive.
Extinguishing them draws no pitch randomness and emits no sound.

The sound uses the entity's sound source, including `SoundSource::Players` for
players and guests. The operation draws no pitch randomness for a non-burning
entity and returns `false` for stale or unsupported handles.

`EntityRef::clear_fire(host)` is the distinct vanilla `Entity.clearFire` operation:
it is silent, draws no random, and preserves the same negative countdown. Choose
it only when the original behavior explicitly calls `clearFire`, rather than
using it as a substitute for extinguishing.
