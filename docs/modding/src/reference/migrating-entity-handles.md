# Migrating to exact entity and player handles

This page lists every breaking change to the mod API that comes with exact entity and player handles, each with the
code that stops compiling and the code that replaces it. It is written so that a coding agent can work through it
top to bottom: apply the search patterns in [Find every use](#find-every-use), then fix each compile error by its
entry in [Compile errors and fixes](#compile-errors-and-fixes), then run the [self-check](#self-check).

Every native mod rebuilds against the new build: a native binary targets the exact game build, and the changed
types below change their layout. Content-only mods have nothing to change.

## What changed, in one paragraph

An `EntityRef` now names one incarnation of one network id, so a handle kept across a removal never silently
resolves to a different entity that later reuses the id. A `PlayerRef` now names one player record (one login),
not a body: it stays equal across respawns and goes stale when the player disconnects. The body of a player at a
given moment is a new handle, `PlayerBodyRef`, which you get from `PlayerRef::body`. `PlayerRef::entity` is gone.

## The breaking rows

| # | Symbol | Before | After |
|---|---|---|---|
| 1 | `EntityRef::id` | `-> u32` | `-> EntityId` |
| 2 | `LivingRef::id` | `-> u32` | `-> EntityId` |
| 3 | `LivingView::id` | `-> u32` | `-> EntityId` |
| 4 | `EntitySubjectView::id` | `-> u32` | `-> EntityId` |
| 5 | `EntityClientView::id` | `-> u32` | `-> EntityId` |
| 6 | `EntityRef` equality and hash | epoch and id | epoch, id and incarnation |
| 7 | `EntityRef` wire bytes | epoch, id (`u32`) | epoch, id (`u32`), incarnation (`u64`) |
| 8 | `PlayerRef::entity` | `fn entity(self) -> EntityRef` | removed; `PlayerRef::body(host) -> Option<PlayerBodyRef>` |
| 9 | `From<PlayerRef> for EntityRef` | present | removed |
| 10 | `PlayerRef` equality and hash | the entity handle and the UUID | the world epoch and the record |
| 11 | `PlayerRef` wire bytes | entity handle, UUID | epoch, record (`u64`), UUID |
| 12 | `CommandInvocation::with_player` | `PlayerRef` | `PlayerBodyRef` |
| 13 | `PickupError::InTransaction` | variant | removed; use `Unsettled` |
| 14 | `LevelWriteError::InTransaction` | variant | removed; use `Unsettled` |
| 15 | `PortalError::InTransaction` | variant | removed; use `Unsettled` |
| 16 | `StructureTemplateError::InTransaction` | variant | removed; use `Unsettled` |
| 17 | `EntityTags::iter_utf16` order | saved list order | the tag set's own traversal order |
| 18 | A retained `EntityRef` after a replacement | resolved to the new entity with the same id | stale |
| 19 | A retained `PlayerRef` after a disconnect | resolved to a later login with the same UUID | stale (`None` from reads) |
| 20 | `LevelWriteError::InvalidStack(StackWriteError)` | absent | variant, case 3; `From<StackWriteError> for LevelWriteError` builds it |
| 21 | `LevelWriteError` traits | `Copy` | `Clone`, `Debug`, `PartialEq`, `Eq` only: it carries a `StackWriteError` |
| 22 | `LevelWriteError` wire bytes | the earlier case list | `Stale` 0, `Unavailable` 1, `InvalidState` 2, `InvalidStack` 3, `InvalidDispenser` 4, `Unsettled` 5 |
| 23 | Wire bytes of every public type that holds an `EntityRef`, `PlayerRef` or `PlayerBodyRef` | bytes of the old handles | bytes of the new handles; see [the list](#stored-and-in-flight-handle-bytes-rows-7-11-23-and-24) |
| 24 | Wire bytes of `PickupError`, `PortalError`, `StructureTemplateError` and `LevelWriteError` | cases that include `InTransaction` | cases without it; later cases shift down |

Rows 1 to 17 and 20 to 24 are compile or wire changes. Rows 18 and 19 compile unchanged and behave differently, so
they are listed in [Behaviour that compiles unchanged](#behaviour-that-compiles-unchanged).

Added and not breaking: `EntityId`, `Incarnation`, `PlayerRecord`, `ReplicaSerial` and `ZeroId` (all at the root of
`mod_api`), `PlayerBodyRef`, `EntityRef::wire_id` and `EntityRef::incarnation`, `wire_id` on the other four types of rows 2 to 5,
`PlayerRef::record` and `PlayerRef::epoch`, `CommandInvocation::player_body`, `EntityTags::contains_utf16`, and more of
vanilla's `Mth` functions in `mod_api::mth`.

## Find every use

Run these in the mod's crate. Each one finds code that needs a change, and a miss means a compile error later, not a
silent bug.

```sh
rg -n '\.entity\(\)' src                       # PlayerRef::entity (rows 8, 9); not every hit is a player
rg -n 'InTransaction' src                      # rows 13 to 16
rg -n '\.id\(\)' src                           # rows 1 to 5, where the number is used as a u32
rg -n 'iter_utf16' src                         # row 17
rg -n 'with_player\(' src                      # row 12
rg -n 'EntityRef::new|PlayerRef \{' src tests # hand-built handles in tests
rg -n 'LevelWriteError' src                    # rows 14, 20 to 22: moves of a Copy value, a new arm, stored bytes
rg -n '\b(CollisionContext|DisplayRef|DragonRef|EntityRayHit|EntitySpawn|ExperienceOrbRef|FishingHookRef|GameEventContext|GuiEntity|ItemDamageSource|ItemEntityRef|LeashHolder|LivingRef|MenuRef|MenuSlotBacking|MenuSlotPlace|MerchantRef|MinecartRef|MobRef|PlayerAction|ProjectileRef|SceneEntity|ScoreHolder|SpawnGroup|Spawner|CommandArgument|CommandArgumentValue|CommandInvocation|CommandSource)\b' src
                                               # rows 23, 24: only where a value is stored or sent as bytes
```

`.entity()` is also the right call on a `LivingRef`, a `MobRef`, an item or orb handle and a `PlayerBodyRef`; only
the ones whose receiver is a `PlayerRef` change.

## Compile errors and fixes

### `no method named entity found for struct PlayerRef` (rows 8 and 9)

A player's entity now depends on the body they have at that moment, which can be absent (between death and
respawn) or replaced (a respawn). Ask for it once where you need it, and handle `None`.

Before:

```rust,ignore
let position = player.entity().position(host);
let living = host.living(player.entity());
```

After:

```rust,ignore
let position = player.body(host).and_then(|body| body.entity().position(host));
let living = player.body(host).and_then(|body| host.living(body.entity()));
```

`PlayerBodyRef::entity` returns an exact `EntityRef`, and `From<PlayerBodyRef> for EntityRef` and
`From<PlayerBodyRef> for PlayerRef` exist, so `let entity: EntityRef = body.into();` works.
`body(host)` is `None` for a stale handle (the player disconnected, or the handle belongs to an earlier world open)
and while the player has no body. Treat `None` as you treated a stale `EntityRef`: skip the work, do not guess.

Read the body once and use it for several calls in the same hook. Do not keep a `PlayerBodyRef` across ticks: a
respawn makes it stale. Keep the `PlayerRef` and ask for the body again.

Where a hook gives you a `PlayerRef` and you want something that takes an `EntityRef`, the same rewrite applies:

Before:

```rust,ignore
let source = LootDamageSource::new(&damage_type, Some(player.entity()), Some(player.entity()));
```

After:

```rust,ignore
let attacker = player.body(host).map(PlayerBodyRef::entity);
let source = LootDamageSource::new(&damage_type, attacker, attacker);
```

A command executor that needs the player's entity gets it from the invocation: `invocation.player_body()` returns the
`PlayerBodyRef` the command runs as, under the same rule as `invocation.player()`.

### `expected u32, found EntityId` and the reverse (rows 1 to 5)

The id is a nonzero token, so `Option<EntityId>` is as small as a `u32`. The number the network carries is still
there: `get()` gives the `u32` that `host.entity(id)` takes, and `wire_id()` gives the signed Java `int` that
packets carry.

Before:

```rust,ignore
let id: u32 = entity.id();
let found = host.entity(id);
let instance = i64::from(holder.id());
```

After:

```rust,ignore
let id: u32 = entity.id().get();
let found = host.entity(id);
let instance = i64::from(holder.id().get());
```

To go the other way, from a raw number to the token, use `EntityId::new(raw)` (a `u32`, `None` for zero) or
`EntityId::from_wire(java_int)` (an `i32`, `None` for zero, all 32 bits kept). `host.entity(id: u32)` keeps taking a
`u32` and returns the handle for the entity that holds that id now, so the clientbound frame in
[Audio streams](../how-to/client/audio-streams.md) still carries the plain number.

If you compared an id to a literal or used it as a map key, compare `entity.id().get()`, or key the map by `EntityId`,
which is `Copy`, `Eq`, `Ord` and `Hash`.

### `EntityRef::new` or `PlayerRef { .. }` in a test (rows 6 and 10)

A mod never builds these in production code; the game mints them. A test that needs a handle gets it from the fake
host instead of making one up:

Before:

```rust,ignore
let entity = EntityRef::new(WorldEpoch::new(1), 7);
let kind = host.player(1).unwrap().entity().kind(&host).unwrap();
```

After:

```rust,ignore
let entity = host.entity(7).unwrap();
let body = host.player(1).unwrap().body(&host).unwrap();
let kind = body.entity().kind(&host).unwrap();
```

Declare the entity in the fake level first (`host.level.entity(7, kind)`), as [Testing a mod](../concepts/testing.md)
describes. `FakeHost::player(uuid)` gives a `PlayerRef` whose record is distinct for each joined player.

### `with_player` takes the wrong type (row 12)

`CommandInvocation::with_player` takes the body the command executes as.

Before:

```rust,ignore
let invocation = invocation.with_player(player);
```

After:

```rust,ignore
let Some(body) = player.body(host) else { return };
let invocation = invocation.with_player(body);
```

`invocation.player()` still returns the `PlayerRef`; it is `None` as before when the invocation's entity is no longer
that player.

### `no variant named InTransaction` (rows 13 to 16)

The four errors that said "an open transaction forbids this" now say `Unsettled`, the variant the other
transaction-sensitive operations already used. `Unsettled` means an open transaction (or other unsettled state)
holds something the operation could touch, and nothing changed. The fix is the same as before: run the operation
after the transaction ends.

Before:

```rust,ignore
let placed = level.place_template(host, &source, at, pivot, rotation, mirror);
if let Err(StructureTemplateError::InTransaction) = placed {
    retry_after_the_transaction();
}
```

After:

```rust,ignore
let placed = level.place_template(host, &source, at, pivot, rotation, mirror);
if let Err(StructureTemplateError::Unsettled) = placed {
    retry_after_the_transaction();
}
```

The same rename applies to `PickupError`, `LevelWriteError` and `PortalError`. On `LevelWriteError`, `Unsettled` takes
the place of `InTransaction`: a match that listed both lists `Unsettled` once. These are `#[non_exhaustive]` enums, so
a `_` arm keeps compiling, but check that it does not swallow the case you meant to retry. The wire tags of the later
variants shift where a variant was removed (row 24), which matters only if you stored an encoded error.

### `use of moved value` on a `LevelWriteError`, and a new `InvalidStack` case (rows 20 to 22)

Playerless placement and dispenser calls report a detached item stack the game cannot convert as
`LevelWriteError::InvalidStack(StackWriteError)`, and `From<StackWriteError> for LevelWriteError` builds it
(`StackWriteError::Unavailable` becomes `LevelWriteError::Unavailable`). `StackWriteError` is not `Copy`, so
`LevelWriteError` is not either: a value you used twice by copy now moves.

Before:

```rust,ignore
let error: LevelWriteError = placed.unwrap_err();
log_refusal(error);
retry_with(error);
```

After, borrow it where a borrow is enough and clone where both callers keep ownership:

```rust,ignore
let error: LevelWriteError = placed.unwrap_err();
log_refusal(&error);
retry_with(error.clone());
```

Add the case where a rejected stack should be reported, next to the transaction case:

```rust,ignore
match placed {
    Err(LevelWriteError::InvalidStack(why)) => report_stack(&why),
    Err(LevelWriteError::Unsettled) => retry_after_the_transaction(),
    Err(other) => log_refusal(&other),
    Ok(_) => {}
}
```

The cases are numbered in declaration order on the wire: `Stale` 0, `Unavailable` 1, `InvalidState` 2, `InvalidStack`
3, `InvalidDispenser` 4, `Unsettled` 5. An encoded `LevelWriteError` from an older build does not decode into this
layout (see [the next section](#stored-and-in-flight-handle-bytes-rows-7-11-23-and-24)).

### Stored and in-flight handle bytes (rows 7, 11, 23 and 24)

A handle's bytes changed (rows 7 and 11), so every public type that holds an `EntityRef`, `PlayerRef` or
`PlayerBodyRef` changed its `Wire` layout with it. Bytes written by an older build do not decode. This matters only
where your mod keeps such a value outside the running game or sends it between builds: in a file or attachment it
writes, in a payload it sends to another build of itself, or in a value a hook parked across a restart.

These types change their bytes:

- Handles: `EntityRef`, `PlayerRef`, `LivingRef`, `MobRef`, `DragonRef`, `DisplayRef`, `ItemEntityRef`,
  `ExperienceOrbRef`, `FishingHookRef`, `MerchantRef`, `MinecartRef`, `ProjectileRef`, `MenuRef`
- World and entity values: `CollisionContext`, `EntityRayHit`, `EntitySpawn`, `GameEventContext`, `ItemDamageSource`,
  `LeashHolder`, `PlayerAction`, `ScoreHolder`, `SpawnGroup`, `Spawner`
- Menu and client values: `GuiEntity`, `MenuSlotBacking`, `MenuSlotPlace`, `SceneEntity`
- Commands: `command::CommandArgument`, `command::CommandArgumentValue`, `command::CommandInvocation`,
  `command::CommandSource`
- Errors (row 24): `PickupError`, `PortalError`, `StructureTemplateError`, `LevelWriteError`

`PlayerBodyRef` is new, so it has no older bytes to drop.

The fix is the same for all of them. Rebuild the mod against this build, drop every stored or in-flight value of
these types that an older build produced, and rebuild each one from data that does not depend on handle bytes: keep a
UUID (`entity.uuid(host)`, `player.uuid()`) or a plain id and resolve it again with `host.entity(id)` or
`host.player(uuid)`. Do not write a decoder for the old layout: a value that names an entity or a login from an earlier
run names nothing now.

### `iter_utf16` yields tags in another order (row 17)

`EntityTags` over a live entity now borrows the entity's tag set, which iterates in the order vanilla's
`HashSet<String>` does, not in the order the tags were added or saved. Membership tests are unchanged and stay
exact: `tags.contains("mymod:marked")`, and the new `tags.contains_utf16(units)` for a tag you hold as UTF-16 units.
Equality of two views still ignores order.

Before, relying on the saved order:

```rust,ignore
let first = tags.iter_utf16().next();
```

After: do not rely on an order. If the mod needs the oldest tag, store its own list in an attachment, or sort the
collected tags itself:

```rust,ignore
let mut all: Vec<&[u16]> = tags.iter_utf16().collect();
all.sort();
```

`a.iter_utf16().eq(b.iter_utf16())` is still the ordered comparison, now over traversal order, which two views of the
same set share. See [Entity tags](../concepts/parts/entity-parts-and-mob-goals.md#entity-tags).

## Riding errors and the transition layer

The mod API did not change shape for riding: `EntityRef::start_riding(host, vehicle, force)` still returns
`Result<(), StartRidingRefusal>`, `EntityRef::stop_riding(host)` and `EntityRef::eject_passengers(host)` still return
`bool`, and `EntityRef::ride_player` still returns `Result<(), RidePlayerRefusal>`. What changed is where the answer
comes from: every server mount, dismount and ejection now goes through one transition layer in
`crates/sunrise-gameplay/src/game/entities/ride_transitions.rs`, so the refusals below are the only ones a call can
return, and each names one cause.

| Game transition | Mod call it serves | Answer |
|---|---|---|
| `ride_start(host, rider, vehicle, force, cause)` | `start_riding`, `ride_player` | `Result<u16, RideRefusal>`; the `u16` is the seat |
| `ride_stop(host, rider, force)` | `stop_riding` | `Result<bool, RideRefusal>`; `Ok(false)` when the rider rides nothing or is gone |
| `ride_eject(host, vehicle)` | `eject_passengers` | the number of passengers that left, last seat first |

The transitions are internal to the game; a mod calls the handle methods and reads `StartRidingRefusal`. The game's
own `RideRefusal` (in `sunrise_sim::store::riding`) maps onto it one for one:

| `RideRefusal` | `StartRidingRefusal` |
|---|---|
| `SelfRide` | `SameEntity` |
| `Cycle` | `Cycle` |
| `AlreadyRiding` | `AlreadyRiding` |
| `DifferentLevel` | `NoEntity` |
| `Disallowed` | `UnsupportedVehicle` |
| `Vetoed` | `Canceled` |

`StartRidingRefusal` also has `PlayerVehicle`, `UnsupportedRider`, `CannotRide` and `Full`, which the game raises from
its own checks before the store is asked. A match on `StartRidingRefusal` must keep a `_` arm: the enum is
`#[non_exhaustive]`.

Two things follow from the exact handles:

- A handle that went stale between the call and the transition answers `NoEntity`, not a refusal about another entity
  that took its id. `stop_riding` and `eject_passengers` return `false` for a stale handle.
- `Canceled` and `false` from `stop_riding` mean an `entity_mount` listener kept the rider seated; the transition
  re-resolves both handles after the listener runs and refuses rather than mounting a replacement.

Before, a mod that matched the refusal to find out why a mount failed had nothing to do. After, match the cause you
can act on and leave the rest to the log:

```rust,ignore
match rider.start_riding(host, vehicle, false) {
    Ok(()) => {}
    Err(StartRidingRefusal::Full | StartRidingRefusal::CannotRide) => retry_next_tick(),
    Err(StartRidingRefusal::NoEntity) => forget_this_pair(),
    Err(other) => eprintln!("can't mount: {other}"),
}
```

## Settlement gates: `Unsettled`, `ConfigHost` and world tables

### `Refusal::Unsettled`

Rows 13 to 16 all come from one place. An irrevocable operation (one that cannot be rolled back with the transaction)
asks `IrrevocableGate::admit` in `crates/sunrise-gameplay-common/src/game/irrevocable_gate.rs` first. The gate reads
the footprint of the operation (`Affects`: levels, players, windows and shared resources) and refuses with
`Refusal::Unsettled` while an open frame, an unsealed commit or a level pin overlaps it. The game does nothing in
that case. The gate checks twice, before and after recomputing the footprint, and `GateToken::revalidate` checks again
at each callback gap, so a listener that opens a transaction mid-operation gets `Unsettled` from the next gap instead
of a half-applied effect.

`Refusal` has one variant, and it is what the four `Unsettled` variants of rows 13 to 16 report. Handle it as before:
run the operation after the transaction ends.

### `ConfigHost` reads that need a world

`ConfigHost` and `ConfigServerHost` (`crates/sunrise-mod-vocab/src/host/config.rs`) are the `config` areas of `Host`
and `ServerHost`, and the server reads below are gated on the world or the server being there. They do not panic and
do not guess: a gated read answers in its return type.

| Call | Gate | Answer when the gate is shut |
|---|---|---|
| `world_dir()` | a world is open | `None` |
| `visit_game_rules(visit)` | the server-wide rule store exists | `Err(ServerReadError::Unavailable)` |
| `game_rule(id)` | the rule store exists and `id` is known | `Err(GameRuleReadError)`, `UnknownRule` for an unknown id |
| `server_view_distance()`, `server_simulation_distance()` | a logical server player list exists | `None` |
| `tick_rate_is_frozen()` | the host is a server | `None` |
| `visit_tick_times(visit)` | the host has a server clock | `Err(ServerReadError::Unavailable)` |
| `on(mod_id)` | the player left the mod on in Options > Mods | `false`; a mod that is off does nothing, so test it first in each hook |

`ServerReadError::Unavailable` means the view has no backend or the current phase cannot read it. Treat it like a
stale handle: skip the work and try again at the next hook.

World tables are the recipes, loot tables and tags a server builds from the world's pack stack when the world opens
and on `/reload` (`WorldTables` in `crates/sunrise-gameplay-common/src/game.rs`). A `ServerReloadListener::prepare`
runs only after they prepare: if the server cannot prepare them, no listener applies its new state and the previous
data stays. A mod that reads world data in `prepare` must not assume another listener's new state is visible.

## Level handles and entity residency

### `ConfigHost` has no `level` (nothing to migrate)

There is no `ConfigHost::level`, and none was removed or renamed. `ConfigHost::dimension()` still returns the name of
the level in place (`minecraft:overworld`) for a hook that is not told which level it runs in. A `LevelRef` comes from
`host.level(dimension)` on `Host` (`crates/sunrise-mod-vocab/src/host/entities.rs`), which this change leaves as it
was: it answers `None` with no world open or for a dimension the server has not loaded, and a handle from before a
login, reconfiguration or respawn into another level stays stale, so ask `host.level(dimension)` again. From a handle
you already hold, `entity.level(host)` gives the level it is in.

Before and after are the same:

```rust,ignore
let Some(level) = host.level(host.dimension()) else { return };
```

### `EntityResidency` keeps its shape (row 18)

`mod_api::EntityResidency` answers where the entity an `EntityRef` names is now. `entity.residency(host)` reads it; a
host with no backend answers `Gone`. It is a process-local snapshot, not a `Wire` type, and it is `#[non_exhaustive]`
and `Copy`, with `Gone` as its default. The cases and what a Part's state calls make of them:

| Case | Meaning | `EntityPartState` call |
|---|---|---|
| `InPlace` | resident in the level this host is in, and reachable | proceeds |
| `Busy` | resident in this host's level, but out of its lists for its own tick | `PartStateError::HolderBusy` |
| `OtherLevel` | resident in another level of the open world | proceeds |
| `Gone` | removed or its removal pending, unloaded, moved under a new id, or a handle of another world open | `PartStateError::Stale` |

The type and its cases did not change. What changed is which handles land on `Gone`: a handle whose entity was
replaced under a new incarnation (row 18) is `Gone`, where the same id used to resolve to the replacement. Keep a `_`
arm when you match it. A mod that read `residency` to detect a removed entity needs no edit, and one that compared an id
to find the same entity again should follow the entity's UUID instead (see [Behaviour that compiles
unchanged](#a-retained-entityref-goes-stale-instead-of-resolving-to-a-replacement-row-18)).

## Replacement ABI fingerprint

A replacement slot's signature now reaches the new handle types, so the build's replacement ABI changes with them. The
game exports that ABI as `replaceable_abi.json`, beside the surface document, from `sunrise-stage surface <tree> <out>
--with-replaceable-abi` (`crates/sunrise-mod-api-gen/src/surface/abi.rs`). It lists each admitted slot's resolved
signature and the canonical definition of every type the signature reaches, with a SHA-256 `fingerprint` of each
definition. A slot is dirty when its signature changed or when any type it reaches has a new fingerprint, so changing
the layout of `EntityRef`, `PlayerRef` or `EntityId` moves every slot whose signature reaches one. The types whose
layout moved are those of rows 7, 11, 23 and 24, plus the new `EntityId`, `Incarnation` and `PlayerRecord`.

`tools/ci/surface_report.py` compares the base's export with the head's and prints the result in the surface report:

```sh
python3 tools/ci/surface_report.py --base <sha>             # this checkout against a commit, as CI does
python3 tools/ci/surface_report.py --base <sha> --abi-only  # the replacement ABI alone
```

The report lists the changed types, then the slots that changed signature, reach a changed type, or were added or
removed. `--abi-only` exports both trees with this checkout's analyzer, so it compares a base whose own `sunrise-stage`
cannot export the ABI, such as the build before this change. `--abi-head-tool` makes the full report do the same.

For a mod, this has one consequence: a native binary that replaces a slot was built against the old fingerprints, so
it must rebuild and re-pin (self-check step 9). A fingerprint change with no signature change is a layout change, not a
rename: the compiler will not point at it, and the surface report is where you find which slots moved.

## Worked example: `sunrise-machine-sample`

[sunrise-machine-sample](https://github.com/sunrise-org/sunrise-machine-sample) builds against the commit's mod API
(the daily `machine-sample` leg), so it moves with every row above. Its fluid tour (`src/tour/fluids.rs`) read the
player's entity from a `PlayerRef`; it is the model for the rewrite in
[Compile errors and fixes](#no-method-named-entity-found-for-struct-playerref-rows-8-and-9):

Before:

```rust,ignore
let entity = player.entity();
```

After, in a function that returns `Option`:

```rust,ignore
let entity = player.body(host)?.entity();
```

A player between death and respawn has no body, so the `?` skips the work as it would for a stale handle. Update the
sample in the same change as the API, as the clean-break rules require.

## Behaviour that compiles unchanged

### A retained `EntityRef` goes stale instead of resolving to a replacement (row 18)

Before, `EntityRef` held the network id, so after an entity was removed and another took the id, the old handle read
the new entity. Now the handle holds the incarnation too, and every read and write on the old one refuses as stale
(`None`, `Err(Stale)`, `EntityResidency::Gone`). If your mod kept handles across ticks, nothing changes while the entity
lives. If it kept a handle to something that was removed, it now sees the removal.

Handles go stale in these cases:

- the entity was removed or unloaded, even if its id is reused;
- a non-player entity changed dimension: it is rebuilt under a new id, so the handle from before the trip is stale. To
  follow one entity across dimensions, follow its UUID (`entity.uuid(host)`) and ask `host.entity(id)` for the new
  handle. A vehicle that a player rides keeps its id and its handle;
- the world was reopened: handles of an earlier open are stale as before.

### A retained `PlayerRef` names one login (rows 10, 11 and 19)

Equality and `Hash` now follow the world epoch and the record:

| Situation | Result |
|---|---|
| The same player before and after a respawn | equal handles; `body(host)` returns the new body |
| The player disconnects | the handle is stale: reads return `None`, `body(host)` returns `None` |
| The same account logs in again | a new handle, not equal to the old one |
| Two live records with one UUID (a fake player made with a real player's profile) | distinct handles |

So a `HashMap<PlayerRef, _>` keyed before a respawn still finds its entry after it, and one keyed before a
disconnect does not find the reconnected player. Key long-lived data by UUID (`player.uuid()`) when it must survive a
reconnect, and by `PlayerRef` when it must not.

`host.player(uuid)` and `host.players().server_players()` return the current handles.

### A vehicle carrying one player is saved with the player

A root vehicle carrying exactly one player is not written to its chunk once the player's file durably holds it. A mod
that read such a vehicle's NBT out of the chunk files on disk will not find it there. Read it from the running world
through its `EntityRef`.

### Logging out saves the player first

On logout the player's file is saved before the mount is removed, and the mount is released only after that save
has a durable outcome. If the save is rolled back, the mount is admitted again under the owner that is durably saved.

### The order of things you can observe

These follow vanilla now. They are not API changes, but a mod that relied on the earlier order may notice:

- entities tick in vanilla's tick-list order, fixed for the pass, not in per-kind batches;
- passengers are listed in `Entity.addPassenger` order;
- an entity's saved NBT writes its keys in `saveWithoutId` order;
- levels are visited Overworld first, then in key order;
- `LevelRef::visit_entities_in` keeps vanilla's untyped rule for dragon parts.

Mod hooks keep their names, sides and signatures; only the types listed above changed.

## Self-check

Work through this list before shipping the rebuilt mod:

1. `rg -n 'InTransaction' src` prints nothing.
2. `rg -n 'player\.entity\(\)|\.entity\(\)' src` prints only receivers that are not `PlayerRef` (a `LivingRef`, a
   `MobRef`, a `PlayerBodyRef`, an item or orb handle).
3. Every `body(host)` has a `None` path that skips the work, not an `unwrap` that panics in a hook.
4. No `PlayerBodyRef` is stored in a field, a static or an attachment. Store the `PlayerRef`, or the UUID.
5. No code keys a map by `EntityRef` expecting it to survive a dimension change. Key by UUID.
6. Every `entity.id()` that feeds a `u32` or an `i64` uses `.get()`, and a value that goes on the wire as a Java
   `int` uses `.wire_id()`.
7. No code reads the first tag from `iter_utf16` as the oldest.
8. `cargo sunrise-mod check` passes, then `cargo test`, then run the mod once on a world with a respawn, a death
   and a dimension change.
9. `cargo sunrise-mod pin` (the tool's own command) has re-pinned the mod to the build you rebuilt against.
10. Every `start_riding` match keeps a `_` arm (`StartRidingRefusal` is `#[non_exhaustive]`), and no code treats `false`
    from `stop_riding` as an error: it also means the rider rode nothing.
11. Every `host.game_rule`, `world_dir` and `visit_game_rules` call has a path for the unavailable answer.
12. No `LevelWriteError` is used after a move: borrow it or `clone()` it, and every match handles `InvalidStack` and
    `Unsettled` or keeps a `_` arm that logs the case.
13. No mod file, attachment or payload carries bytes of a type in [the list](#stored-and-in-flight-handle-bytes-rows-7-11-23-and-24)
    from an older build: they are dropped or rebuilt from UUIDs and ids, and the mod resolves them again with the host.

For the rules a changed signature follows, see [The manifest and the package](manifest.md) and
[Wire types](../concepts/wire-types.md). For how the API reports a change between two builds, see
[the SDK's surface](sdk/02-surface.md).
