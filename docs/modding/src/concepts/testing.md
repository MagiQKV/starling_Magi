# Testing a mod

Enable the `testing` feature on your `sunrise-mod-api` test dependency. `testing::with_mods` takes an owned
`Mods` list and runs a closure with dispatch, ticket controllers and arm poses installed on the current thread.
When your test exercises registered Parts such as typed payloads, use `testing::with_registered_mods` instead:
it runs `Hooks::register` once, installs the resulting Parts table for the closure, and restores the previous
Parts, controller, pose and dispatch scopes on exit, refusal or panic unwind. The test allocation is retained
because dispatch exposes a static slice. Call `dispatch_<hook>(&mut host, args…)` inside the closure to build
the event as the game does.

`testing::FakeHost` is a server and client host built from one small fake per service, so you can test without
the game: `registries` (item reports, items with slots of their own, content menu types and their declared data
slots, the loaded mods), `players` (who is online,
their inventories by slot, what you give to them and show on their action bar), `level` (blocks, block entities
with item slots, fluid tanks and energy storage as the game answers them, and entities), `menus` (the blockless mod
menus opened, the request each was opened with and its live data), `commands` and
`messages` (what ran and what was said), `world_dir` (answered by `ServerHost::world_dir`), and `journal`, which keeps
the players, the level, the opened menus and the payload sends on each transaction and puts them back when it aborts.
The fake has no client backend, so client handle writes refuse.

Set up the world through those fields, run your code with `&mut host`, then inspect
the fakes. This example moves three items between two containers:

```rust,ignore
use mod_api::testing::FakeHost;
use mod_api::prelude::ItemsHost;
use mod_api::{HostTransaction, ITEMS, ItemResource, ItemStack, ServerHost, resource_util::move_resources};

let mut host = FakeHost::new();
let level = host.level.level();
host.level.block_entity([0, 64, 0]).with_items(1);
host.level.block_entity([1, 64, 0]).with_items(1);
let stone_id = mod_api::Identifier::parse("minecraft:stone").unwrap();
host.registries.resolve_items([stone_id.clone()]).unwrap();
let stone = ItemStack::new(host.item_key(&stone_id).unwrap(), 5).unwrap();
host.level.block_entity([0, 64, 0]).items.as_mut().unwrap().slots[0] = Some(stone);

let server: &mut dyn ServerHost = &mut host;
let from = level.capability(server, &ITEMS, [0, 64, 0], None).unwrap();
let into = level.capability(server, &ITEMS, [1, 64, 0], None).unwrap();
let moved = server.transaction(|host, tx| {
    move_resources(host, &from, &into, |_, _: &ItemResource| true, 3, Some(tx))
});
assert_eq!(moved, Ok(3));
let into = host.level.block_entity_at([1, 64, 0]).unwrap().items.as_ref().unwrap();
assert_eq!(into.count("minecraft:stone"), 3);
```

To exercise code that checks player authority, configure the `FakePlayer` returned by
`host.join`: call `set_game_mode`, set `permission_level`, and override `infinite_materials`
if needed. Use `host.players.get_mut(uuid)` to change those facts later and test the same
player handle before and after the change.

Payload sends (`ToClient::send`, `ToClient::send_to_all`, `PayloadBundle::send`, `PayloadBundle::send_to_all`,
and explicit-recipient `players_send_payload` / `send_bundled_payloads`; level, near, chunk and entity discovery
defaults still panic) are kept in `host.payloads`: one `FakePayload` (`player`, `id`, `bytes`) per entry, in
bundle order, recorded as sent and restored if the enclosing transaction aborts. Register your channels
through `testing::with_registered_mods` so their tokens match the installed load; a token this load's registrar
did not hand out is `StaleToken` and records nothing, and a player the fake no longer has answers `StaleEpoch`.
The bytes are the exact application body: decode them with the same `Wire` type the token's handler takes.

To test the code that opens a blockless mod menu and keeps its data fresh, declare your content menu
type on the fake with `host.registries.menu_type("mymod:status", data_slots)`, which interns the
key without altering shared menu enumeration order and returns the `MenuKey` for `ModMenuOpen`;
`host.menu_keys()` lists that fake's declared types in declaration order and `key.id(host)` names
one. `player.open_mod_menu(host, request)` checks the fixture subset (declared type, data count,
opening bytes up to 32 KiB, and an online player) and keeps the open menu in `host.menus`; read it
with `host.menus.get(menu)` for the type, title, extra, data, position and hand.
`menu.set_data_slot(host, index, value)` writes the live data, and `menu.close_container(host)`
closes it. Opens and closes requested inside a transaction defer in order until the outermost
commit, while in-transaction reads and data writes continue against the live menu; an abort keeps
the old menu and restores its data.

Sounds and game events a hook plays in the level are kept in `host.sounds` and `host.game_events`, in order and
outside the journal, as the game sends them at once. Fluids a test uses are resolved with
`host.registries.resolve_fluids([...])`, `host.registries.fluid_sounds(fluid, fill, empty)` gives one the
bucket sounds `FluidKey::pickup_sound` and `FluidKey::empty_sound` answer through `host.block_states()`, and
`host.registries.fluid_bucket(fluid, item)` the bucket the game registers for it, which `FluidKey::bucket` answers
and `ItemKey::bucket_fluid` answers back through `host.block_states()`, so the empty bucket's `ITEM_FLUIDS` fills
to it and the filled one drains.

A fake's constructors do not install or resolve entity types. Declare its entities with
`host.level.entity(id, kind)`, then call `host.resolve_entity_types().unwrap()` explicitly.
This freezes the current load's table with requested mod keys, the player type and every kind in
that fake level. After `host.join(1, 10)` and this explicit setup, read the entity type with
`host.player(1).unwrap().body(&host).unwrap().entity().kind(&host).unwrap()` (with `PlayersHost` in scope).
Assert that `kind.id(&host).as_deref() == Some("minecraft:player")` without copying the name.
Existing kinds may be instantiated after resolution; inserting a new undeclared kind panics at the
fake setup boundary. Repeated resolution checks the frozen table rather than extending it. A new
load requires a new part installation.

An unsupported host method panics with its name, so an unexpected call fails
loudly. You can write your own double for behavior the fakes do not model,
implementing the services your hook calls; `testing::FakeJournal` gives such a host the same transaction journal over its own state.

To supply `player.profile(host)` from a custom host, store a `testing::GameProfileFixture` in
that host. Set it up with the player's UUID, name, and `(String, String, Option<String>)`
property tuples in login order, or pass `[]` for no properties:

```rust,ignore
use mod_api::testing::GameProfileFixture;

let profile = GameProfileFixture::new(42, "Alex", [
    ("textures".into(), "fixture-skin".into(), Some("fixture-signature".into())),
]);
```

If the host stores the fixture as `self.profile`, its `PlayerSessionBackend::player_profile`
returns `Some(self.profile.profile())` for the matching player, borrowing the fixture instead of
rebuilding `GameProfile<'_>` on each call.
