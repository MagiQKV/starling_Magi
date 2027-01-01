//! A minecart's block hurts land in the middle of its tick, as `Entity.applyEffectsFromBlocks` applies them (`stepOn`, then `InsideBlockEffectApplier.applyAndClear`), not after it (#7643): the burn sound comes before the pass's extinguish sound, and a cart a hurt breaks takes no later block pass but runs the rest of its tick: a spawner minecart still spawns, a minecart still pushes and picks up a mob, a primed TNT minecart still explodes, and a command block minecart still runs its command. The TNT fuse a lava hurt primes is counted down in the same tick in `lava_cauldron_contact_tests`'s `tnt_minecart_draws_from_its_own_random` and in `tools/command_exec_corpus.py`'s `tnt cart lava fuse` group, which reads it from a vanilla 26.3 server.
use super::{
    ServerGame,
    lava_cauldron_contact_tests::{CAULDRON, host_lan, summon, with_cauldron, with_new_minecarts},
    native_entity_refs::tests::{
        prepare_entity_ticking_neighborhood, run_fresh_cases, with_game_at,
    },
};
use crate::game::server_side::ServerTurn;
use mod_api::{BlockPart, Hooks, ModEntry, Registrar, RegistrationContext};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart, cart_key};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
    occupant::ServerOccupant,
};

const CASE: &str = "SUNRISE_CART_BLOCK_HURT_CASE";

/// The wire id of the cart standing on the spiked stone.
const SPIKED_ID: u32 = 900;

/// How many times the stone's `step_on` Part ran.
static STEPPED_ON: AtomicUsize = AtomicUsize::new(0);

/// A `step_on` Part that hurts the stepping body for 5 cactus damage, which a vehicle takes ten times over: 50, past `VehicleEntity.hurtServer`'s 40, so the first one breaks a cart.
#[derive(Clone)]
struct Spikes {
    damage_type: mod_api::DamageTypeKey,
}

#[mod_api::sunrise_part]
impl BlockPart for Spikes {
    fn step_on(&self, _: mod_api::LevelRandomSide<'_>, event: &mut mod_api::StepOnEvent<'_>) {
        STEPPED_ON.fetch_add(1, Ordering::SeqCst);
        note("step_on");
        event.write_entity(mod_api::EntityWrite::Hurt {
            damage_type: self.damage_type,
            amount: 5.0,
        });
    }
}

#[derive(Clone)]
struct SpikedStone;

#[mod_api::__subscriptions]
impl Hooks for SpikedStone {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        let damage_type = r.damage_type_key("minecraft:cactus");
        r.block_part(stone, Spikes { damage_type });
    }
}

/// The game event whose first telling [`KillFurnaceCarts`] answers; loaded only when set.
static KILL_ON: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);

/// A mod that kills every furnace minecart the first time it hears [`KILL_ON`]'s game event.
struct KillFurnaceCarts;

#[mod_api::__subscriptions]
impl Hooks for KillFurnaceCarts {
    fn vanilla_game_event(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::VanillaGameEventEvent<'_>,
    ) -> mod_api::Flow {
        let heard: &str = event.event;
        let due = {
            let mut on = KILL_ON.lock().unwrap();
            let due = *on == Some(heard);
            if due {
                *on = None;
            }
            due
        };
        if due {
            let kill = "kill @e[type=minecraft:furnace_minecart]";
            assert!(host.commands().run_command(kill));
        }
        mod_api::Flow::Continue
    }
}

/// Whether [`KillFurnaceCarts`] kills the furnace carts at the first `vehicle_damage`.
static KILL_ON_DAMAGE: AtomicBool = AtomicBool::new(false);

/// A mod that kills every furnace minecart at the first `vehicle_damage`, while [`KILL_ON_DAMAGE`] is set.
struct KillFurnaceCartsOnDamage;

#[mod_api::__subscriptions]
impl Hooks for KillFurnaceCartsOnDamage {
    fn vehicle_damage(
        &self,
        host: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::VehicleDamageEvent<'_>,
    ) -> mod_api::Flow {
        if KILL_ON_DAMAGE.swap(false, Ordering::SeqCst) {
            let kill = "kill @e[type=minecraft:furnace_minecart]";
            assert!(host.commands().run_command(kill));
        }
        mod_api::Flow::Continue
    }
}

/// What [`NoteMounts`] and the spikes saw, in order, while [`NOTING`] is set.
static NOTED: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
static NOTING: AtomicBool = AtomicBool::new(false);

fn note(what: &'static str) {
    if NOTING.load(Ordering::SeqCst) {
        NOTED.lock().unwrap().push(what);
    }
}

/// A mod that notes each mount and dismount.
struct NoteMounts;

#[mod_api::__subscriptions]
impl Hooks for NoteMounts {
    fn entity_mount(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        note(if event.mounting { "mount" } else { "dismount" });
        mod_api::Flow::Continue
    }
}

/// Run `test` with [`SpikedStone`] loaded, and [`KillFurnaceCarts`] when [`KILL_ON`] is set.
fn with_spiked_stone(test: impl FnOnce()) {
    let mut mods = vec![ModEntry::new("spiked_stone", Box::new(SpikedStone))];
    if KILL_ON.lock().unwrap().is_some() {
        mods.push(ModEntry::new(
            "kill_furnace_carts",
            Box::new(KillFurnaceCarts),
        ));
    }
    if KILL_ON_DAMAGE.load(Ordering::SeqCst) {
        mods.push(ModEntry::new(
            "kill_furnace_carts_on_damage",
            Box::new(KillFurnaceCartsOnDamage),
        ));
    }
    if NOTING.load(Ordering::SeqCst) {
        mods.push(ModEntry::new("note_mounts", Box::new(NoteMounts)));
    }
    let mods: mod_api::Mods = mods.into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        sunrise_gameplay_common::game::native_hooks::bounce_restitution::install_block_contact_hooks();
        test();
    });
}

/// Run `test` in a cauldron level, inside one turn of the game.
fn in_cauldron(test: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn)) {
    with_cauldron(|game| game.with_turn(test));
}

/// The keys of the level's carts, in the order their rows were admitted.
fn cart_keys(lp: &ServerTurn) -> Vec<EntityKey> {
    lp.common
        .lv
        .bodies
        .carts
        .iter()
        .map(|(key, _)| key)
        .collect()
}

/// How many carts the level's rows hold.
fn cart_count(lp: &ServerTurn) -> usize {
    lp.common.lv.bodies.carts.iter().len()
}

/// The `n`th cart's body.
fn cart(lp: &ServerTurn, n: usize) -> &Minecart {
    lp.common.lv.bodies.carts.get(cart_keys(lp)[n]).unwrap()
}

/// The `n`th cart's body, to change.
fn cart_mut(lp: &mut ServerTurn, n: usize) -> &mut Minecart {
    let key = cart_keys(lp)[n];
    lp.common.lv.bodies.carts.get_mut(key).unwrap()
}

/// The wire id of the entity `key`.
fn id_of(lp: &ServerTurn, key: EntityKey) -> u32 {
    lp.common.lv.store.base(key).unwrap().id.get()
}

/// Where the store holds the entity `key`.
fn position_of(lp: &ServerTurn, key: EntityKey) -> Vec3 {
    lp.common.lv.store.base(key).unwrap().position()
}

/// The velocity the store holds for the entity `key`.
fn velocity_of(lp: &ServerTurn, key: EntityKey) -> Vec3 {
    lp.common.lv.store.base(key).unwrap().velocity
}

/// The key of the cart standing on the spiked stone.
fn spiked_key(lp: &ServerTurn) -> EntityKey {
    let id = mod_api::EntityId::new(SPIKED_ID).unwrap();
    let key = lp.common.lv.store.by_id(id).unwrap().entity_key().unwrap();
    assert!(lp.common.lv.bodies.carts.contains(key));
    key
}

/// One tick of every cart the level holds, in row order.
fn tick_carts(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    for key in cart_keys(lp) {
        game.tick_cart_body(lp, key).unwrap();
    }
}

/// Run the console command `command`.
fn console(game: &mut ServerGame<'_>, lp: &mut ServerTurn, command: &str) {
    assert!(
        game.as_console(lp, |g, lp| g.run_command(lp, command)),
        "{command}"
    );
}

/// Put the fixture's player at `at`, at rest.
fn place_player(lp: &mut ServerTurn, at: Vec3) {
    let body = lp.common.pl.player.as_mut().expect("fixture player body");
    body.position = at;
    body.velocity = Vec3::ZERO;
}

/// A `kind` cart standing on the spiked stone, given `fuse`.
fn admit_spiked_cart(game: &mut ServerGame<'_>, lp: &mut ServerTurn, kind: CartKind, fuse: i32) {
    let at = Vec3::new(8.5, 64.0, 8.5);
    let base = EntityBase::new(
        mod_api::EntityId::new(SPIKED_ID).unwrap(),
        cart_key(kind),
        [0, 0, 0, SPIKED_ID as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    let mut cart = Minecart::new(kind, at);
    cart.ground.on_ground = true;
    cart.fuse = fuse;
    game.server.next_entity = game.server.next_entity.max(SPIKED_ID);
    game.admit_new_cart(lp, base, ColdBase::new(), cart);
}

/// A level with spiked stone at (8, 63, 8), and a `kind` cart standing on it, given `fuse`, which `test` then runs on; `furnace_first` puts a furnace minecart ahead of it in row order.
fn with_cart_on_spikes(
    kind: CartKind,
    fuse: i32,
    new_minecarts: bool,
    furnace_first: bool,
    test: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn),
) {
    let root = crate::prepared_test_root::prepared_root(&[
        sunrise_core::prepared_test_support::SERVER_INPUTS,
        sunrise_core::prepared_test_support::WORLDGEN_INPUTS,
    ]);
    with_spiked_stone(|| {
        with_game_at(root, |game: &mut ServerGame<'_>| {
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(8, 63, 8, stone).unwrap();
                if new_minecarts {
                    with_new_minecarts(game);
                }
                if furnace_first {
                    furnace_cart(game, lp);
                }
                admit_spiked_cart(game, lp, kind, fuse);
                test(game, lp);
            });
        });
    });
}

/// A cart standing on spiked stone through one real tick: how many times the stone's `step_on` ran, and whether the cart is still there.
fn cart_on_spikes(new_minecarts: bool) -> (usize, bool) {
    let mut seen = (0, true);
    with_cart_on_spikes(CartKind::Rideable, -1, new_minecarts, false, |game, lp| {
        tick_carts(game, lp);
        seen = (STEPPED_ON.load(Ordering::SeqCst), cart_count(lp) != 0);
    });
    seen
}

/// Hosts LAN (mod commands need it) and puts a furnace minecart in the level.
fn furnace_cart(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    host_lan(game, lp);
    game.summon_with_nbt(lp, "minecraft:furnace_minecart", [2.5, 64.0, 2.5], "{}")
        .unwrap()
        .expect("summon the furnace minecart");
}

/// The spiked cart rolls toward a pig through one tick that breaks it.
fn cart_rolls_at_pig(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    let key = spiked_key(lp);
    game.put_body_velocity(lp, key, Vec3::new(0.3, 0.0, 0.0));
    let id = id_of(lp, key);
    let pig = game
        .summon_with_nbt(lp, "minecraft:pig", [9.7, 64.0, 8.5], "{NoAI:1b}")
        .unwrap()
        .expect("summon the pig");
    assert_ne!(pig, Target::Cart(id));
    assert_ne!(pig, Target::Mob(id), "its own id");
    tick_carts(game, lp);
    assert_eq!(cart_count(lp), 0, "the stone breaks the cart");
}

/// The vehicle the pig [`cart_rolls_at_pig`] summoned rides.
fn pig_mount(lp: &ServerTurn) -> Option<u32> {
    let pig = lp
        .common
        .lv
        .bodies
        .mobs
        .iter()
        .find(|(_, m)| &*m.kind.id == "minecraft:pig");
    let (pig, _) = pig.unwrap();
    let vehicle = lp
        .common
        .lv
        .store
        .riding()
        .vehicle_of(ServerOccupant::Entity(pig))?;
    Some(id_of(lp, vehicle.entity_key()?))
}

/// The pig picked the broken cart up in the rest of its tick, and got off when its row left: the mount hook heard both, after the stone's hurt.
fn pig_picked_broken_cart_up(lp: &ServerTurn) {
    assert_eq!(
        *NOTED.lock().unwrap(),
        ["step_on", "mount", "dismount"],
        "the broken cart still picks the pig up"
    );
    assert_eq!(cart_count(lp), 0, "the broken cart's row has left");
    assert_eq!(pig_mount(lp), None, "the pig got off with it");
}

/// The burn and extinguish sounds one `tick_carts` played, in order.
fn burn_and_extinguish_order(game: &mut ServerGame<'_>, lp: &mut ServerTurn) -> Vec<&'static str> {
    game.start_audio_capture();
    tick_carts(game, lp);
    let sounds = std::mem::take(&mut game.server.pending_sounds);
    game.stop_audio_capture();
    sounds
        .iter()
        .filter_map(|sound| match sound.event.as_str() {
            "minecraft:entity.generic.burn" => Some("burn"),
            "minecraft:entity.generic.extinguish_fire" => Some("extinguish"),
            _ => None,
        })
        .collect()
}

/// A command block minecart at the south end of a powered activator rail, its box reaching into a lava source past the end. It rides out its first ticks with the lava away, until its command has run once (`MinecartCommandBlock.activateMinecart` runs it at most every 4 ticks). Four ticks after that run, the lava is there and the cart has `damage`: each of its tick's two passes hurts it in the lava (`lavaHurt`, 40 each), which breaks it in the same tick, and the command still runs.
fn command_cart_into_lava(game: &mut ServerGame<'_>, lp: &mut ServerTurn, damage: f32) {
    console(game, lp, "setblock 4 63 4 minecraft:stone");
    console(game, lp, "setblock 5 64 4 minecraft:redstone_block");
    console(game, lp, "setblock 4 64 4 minecraft:activator_rail");
    let state =
        |game: &ServerGame<'_>, name: &str| game.pack.assets.registry.default_state(name).unwrap();
    let (gold, lava, air) = (
        state(game, "minecraft:gold_block"),
        state(game, "minecraft:lava"),
        state(game, "minecraft:air"),
    );
    let nbt = r#"{Command:"setblock 4 70 4 minecraft:gold_block"}"#;
    game.summon_with_nbt(
        lp,
        "minecraft:command_block_minecart",
        [4.5, 64.0, 4.6],
        nbt,
    )
    .unwrap()
    .expect("summon the command block minecart");
    let mut ticks = 0;
    while lp.common.lv.world.block(4, 70, 4) != gold {
        ticks += 1;
        assert!(ticks < 20, "the command runs on the powered rail");
        game.level_data.game_time += 1;
        tick_carts(game, lp);
    }
    lp.common.lv.world.set(4, 70, 4, air).unwrap();
    for _ in 0..3 {
        game.level_data.game_time += 1;
        tick_carts(game, lp);
    }
    assert_ne!(lp.common.lv.world.block(4, 70, 4), gold, "not due yet");
    lp.common.lv.world.set(4, 64, 5, lava).unwrap();
    cart_mut(lp, 0).damage = damage;
    game.level_data.game_time += 1;
    tick_carts(game, lp);
    assert_eq!(cart_count(lp), 0, "the lava breaks the cart");
    assert_eq!(
        lp.common.lv.world.block(4, 70, 4),
        gold,
        "the broken cart still runs its command"
    );
}

/// A command block minecart on a powered activator rail whose command takes away the lava source its box reaches. Once its command has run (with no lava there) and four ticks have passed, the lava is put back: the move's pass hurts the cart (40), `activateMinecart` runs the command, which takes the lava away, and the tick's own pass finds none, so the cart survives.
fn command_cart_takes_the_lava_away(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    console(game, lp, "setblock 4 63 4 minecraft:stone");
    console(game, lp, "setblock 5 64 4 minecraft:redstone_block");
    console(game, lp, "setblock 4 64 4 minecraft:activator_rail");
    let (lava, air) = {
        let registry = game.pack.assets.registry;
        (
            registry.default_state("minecraft:lava").unwrap(),
            registry.default_state("minecraft:air").unwrap(),
        )
    };
    let nbt = r#"{Command:"setblock 4 64 5 minecraft:air"}"#;
    game.summon_with_nbt(
        lp,
        "minecraft:command_block_minecart",
        [4.5, 64.0, 4.6],
        nbt,
    )
    .unwrap()
    .expect("summon the command block minecart");
    let ran = |game: &ServerGame<'_>, lp: &ServerTurn| {
        cart(lp, 0).command.last_execution == game.level_data.game_time
    };
    let mut ticks = 0;
    loop {
        ticks += 1;
        assert!(ticks < 20, "the command runs on the powered rail");
        game.level_data.game_time += 1;
        tick_carts(game, lp);
        if ran(game, lp) {
            break;
        }
    }
    for _ in 0..3 {
        game.level_data.game_time += 1;
        tick_carts(game, lp);
        assert!(!ran(game, lp), "not due yet");
    }
    lp.common.lv.world.set(4, 64, 5, lava).unwrap();
    game.level_data.game_time += 1;
    tick_carts(game, lp);
    assert!(ran(game, lp), "the command runs");
    assert_eq!(
        lp.common.lv.world.block(4, 64, 5),
        air,
        "the command took the lava away"
    );
    assert_eq!(cart_count(lp), 1, "the tick's own pass finds no lava");
    assert_eq!(cart(lp, 0).damage, 40.0, "only the move's pass hurt it");
}

/// An experimental cart near the top of an ascending rail, `damage` taken, rolling up it; lava past the top. Its first track step ends at the top, where its box reaches the lava, whose hurt breaks it; a step on from there would come off the rail and reach the pig the case put past it.
fn new_cart_up_into_lava(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    with_new_minecarts(game);
    console(game, lp, "setblock 5 63 4 minecraft:stone");
    console(
        game,
        lp,
        "setblock 5 64 4 minecraft:rail[shape=ascending_east]",
    );
    console(game, lp, "setblock 6 65 4 minecraft:lava");
    game.summon_with_nbt(
        lp,
        "minecraft:minecart",
        [5.8, 64.8, 4.5],
        "{Motion:[0.4d,0.0d,0.0d],HasTicked:1b}",
    )
    .unwrap()
    .expect("summon the cart");
    cart_mut(lp, 0).damage = 2.0;
    tick_carts(game, lp);
}

#[test]
#[ignore = "daily"]
fn a_minecart_takes_its_block_hurts_in_its_tick() {
    if run_fresh_cases(
        "game::cart_block_hurt_tests::a_minecart_takes_its_block_hurts_in_its_tick",
        CASE,
        &[
            "frozen_minecart_burns_before_it_thaws",
            "broken_cart_takes_no_later_pass",
            "broken_new_cart_takes_no_later_pass",
            "chest_minecart_broken_in_lava_drops_its_loot",
            "broken_spawner_minecart_still_spawns",
            "broken_minecart_still_pushes",
            "broken_minecart_keeps_the_mob_it_picks_up",
            "broken_primed_tnt_minecart_still_explodes",
            "broken_command_block_minecart_still_runs_its_command",
            "command_block_minecart_its_move_breaks_still_runs_its_command",
            "hurt_cart_after_a_hook_removes_an_earlier_cart",
            "broken_cart_row_outlives_a_nested_sweep",
            "new_minecart_picks_up_before_its_hurt_breaks_it",
            "broken_new_minecart_takes_no_later_track_step",
            "tripwire_senses_a_cart_before_lava_breaks_it",
            "command_cart_takes_the_lava_away_before_its_tick_pass",
            "hurt_cart_after_a_vehicle_damage_hook_removes_an_earlier_cart",
            "broken_burning_minecart_in_rain_is_put_out",
            "broken_cart_lava_check_still_ignites",
            "slow_new_minecart_pushes_past_no_never_team",
            "new_minecart_colliding_with_player_pushes_both",
        ],
    ) {
        return;
    }
    match std::env::var(CASE).unwrap_or_default().as_str() {
        // Frozen cart: `applyAndClear` burns, then thaws (extinguish); the second pass breaks it.
        "frozen_minecart_burns_before_it_thaws" => in_cauldron(|game, lp| {
            summon(game, lp, "minecraft:minecart", 64.25, "{TicksFrozen:100}");
            assert_eq!(
                burn_and_extinguish_order(game, lp),
                ["burn", "extinguish", "burn"]
            );
            assert_eq!(cart_count(lp), 0, "the lava breaks the cart");
        }),
        // `OldMinecartBehavior`: `move`'s pass breaks it; `isAffectedByBlocks` skips the tick's.
        "broken_cart_takes_no_later_pass" => {
            assert_eq!(cart_on_spikes(false), (1, false));
        }
        // `NewMinecartBehavior`: a step's first pass breaks the cart, the second finds it removed.
        "broken_new_cart_takes_no_later_pass" => {
            assert_eq!(cart_on_spikes(true), (1, false));
        }
        // Lava breaks a chest cart mid-tick; its removal drops the loot too (`unpackLootTable`).
        "chest_minecart_broken_in_lava_drops_its_loot" => in_cauldron(|game, lp| {
            game.load_server_loot();
            let nbt = r#"{LootTable:"minecraft:chests/simple_dungeon",LootTableSeed:7643L}"#;
            summon(game, lp, "minecraft:chest_minecart", 64.25, nbt);
            assert!(cart(lp, 0).loot.is_some());
            tick_carts(game, lp);
            assert_eq!(cart_count(lp), 0, "the lava breaks the cart");
            let dropped: Vec<String> = lp
                .common
                .lv
                .bodies
                .items
                .iter()
                .map(|(_, item)| {
                    let name: &str = item.stack.item.as_ref();
                    name.to_owned()
                })
                .collect();
            // The cart's own drop is its item (or a minecart and a chest).
            let cart_drop = [
                "minecraft:chest_minecart",
                "minecraft:minecart",
                "minecraft:chest",
            ];
            assert!(
                dropped
                    .iter()
                    .any(|item| !cart_drop.contains(&item.as_str())),
                "the loot table's items drop too: {dropped:?}"
            );
        }),
        // A broken spawner cart still spawns: `MinecartSpawner.tick` has no `isAlive` check.
        "broken_spawner_minecart_still_spawns" => in_cauldron(|game, lp| {
            let [x, y, z] = CAULDRON.map(f64::from);
            place_player(lp, Vec3::new(x + 0.5, y, z + 3.5));
            let nbt = r#"{SpawnData:{entity:{id:"minecraft:armor_stand"}},Delay:0s,SpawnCount:4s,SpawnRange:1s,RequiredPlayerRange:16s}"#;
            summon(game, lp, "minecraft:spawner_minecart", 64.25, nbt);
            assert_eq!(cart(lp, 0).spawner.as_ref().unwrap().spawn_delay, 0);
            assert_eq!(lp.common.lv.bodies.armor_stands.iter().len(), 0);
            tick_carts(game, lp);
            assert_eq!(cart_count(lp), 0, "the lava breaks the cart");
            assert_ne!(
                lp.common.lv.bodies.armor_stands.iter().len(),
                0,
                "the broken cart's spawner still spawns in its tick"
            );
        }),
        // `pushAndPickupEntities` has no `isAlive` check: the broken `burnt` still pushes `pushed`.
        "broken_minecart_still_pushes" => in_cauldron(|game, lp| {
            let [x, y, z] = CAULDRON.map(f64::from);
            game.summon_with_nbt(lp, "minecraft:minecart", [x + 1.5, y + 0.25, z + 0.5], "{}")
                .unwrap()
                .expect("summon the pushed cart");
            summon(game, lp, "minecraft:minecart", 64.25, "{Rotation:[90f,0f]}");
            let pushed = cart_keys(lp)[0];
            let pushed_id = id_of(lp, pushed);
            tick_carts(game, lp);
            assert_eq!(cart_count(lp), 1, "the lava breaks the cart");
            let left = cart_keys(lp)[0];
            assert_eq!(id_of(lp, left), pushed_id);
            let velocity = velocity_of(lp, left);
            assert!(
                velocity.x > 0.0,
                "the broken cart still pushes: {velocity:?}"
            );
        }),
        // The broken cart still takes the pig (`startRiding`); the pig is let out when its row leaves.
        "broken_minecart_keeps_the_mob_it_picks_up" => {
            NOTING.store(true, Ordering::SeqCst);
            with_cart_on_spikes(CartKind::Rideable, -1, false, false, |game, lp| {
                game.options.dedicated = Some(Vec::new());
                cart_rolls_at_pig(game, lp);
                pig_picked_broken_cart_up(lp);
            });
        }
        // A `vanilla_game_event` hook on the hurt's `ENTITY_DAMAGE` removes an earlier cart.
        "hurt_cart_after_a_hook_removes_an_earlier_cart" => {
            *KILL_ON.lock().unwrap() = Some("minecraft:entity_damage");
            with_cart_on_spikes(CartKind::Rideable, -1, false, true, |game, lp| {
                tick_carts(game, lp);
                assert!(KILL_ON.lock().unwrap().is_none(), "the hook ran");
                assert_eq!(cart_count(lp), 0, "the hook's kill and the stone's hurt");
            });
        }
        // A hook on the broken cart's `ENTITY_DIE` sweeps removals; the cart's row outlives it.
        "broken_cart_row_outlives_a_nested_sweep" => {
            *KILL_ON.lock().unwrap() = Some("minecraft:entity_die");
            NOTING.store(true, Ordering::SeqCst);
            with_cart_on_spikes(CartKind::Rideable, -1, false, true, |game, lp| {
                game.options.dedicated = Some(Vec::new());
                cart_rolls_at_pig(game, lp);
                assert!(KILL_ON.lock().unwrap().is_none(), "the hook ran");
                assert_eq!(cart_count(lp), 0, "the hook kills the furnace cart");
                pig_picked_broken_cart_up(lp);
            });
        }
        // `AbstractMinecart.move` picks the pig up before the pass's `stepOn` breaks the cart, which ejects it.
        "new_minecart_picks_up_before_its_hurt_breaks_it" => {
            NOTING.store(true, Ordering::SeqCst);
            with_cart_on_spikes(CartKind::Rideable, -1, true, false, |game, lp| {
                // Mount hooks are heard only in a served level.
                game.options.dedicated = Some(Vec::new());
                cart_rolls_at_pig(game, lp);
                assert_eq!(pig_mount(lp), None, "the broken cart lets the pig out");
            });
            assert_eq!(*NOTED.lock().unwrap(), ["mount", "step_on", "dismount"]);
        }
        // `NewMinecartBehavior.moveAlongTrack` stops at a dead cart: no later step picks the pig up.
        "broken_new_minecart_takes_no_later_track_step" => {
            NOTING.store(true, Ordering::SeqCst);
            with_spiked_stone(|| {
                in_cauldron(|game, lp| {
                    game.summon_with_nbt(lp, "minecraft:pig", [7.4, 65.0, 4.5], "{NoAI:1b}")
                        .unwrap()
                        .expect("summon the pig");
                    new_cart_up_into_lava(game, lp);
                    assert_eq!(cart_count(lp), 0, "the lava breaks the cart");
                    assert_eq!(pig_mount(lp), None, "the pig stays out");
                });
            });
            assert!(
                !NOTED.lock().unwrap().contains(&"mount"),
                "no later step picks the pig up"
            );
        }
        // `checkInsideBlocks` runs the tripwire's `entityInside` before `applyAndClear`'s lethal lava.
        "tripwire_senses_a_cart_before_lava_breaks_it" => in_cauldron(|game, lp| {
            let [x, y, z] = CAULDRON;
            let fill = format!(
                "fill {x} {} {z} {} {} {z} minecraft:stone",
                y - 1,
                x + 1,
                y - 1
            );
            console(game, lp, &fill);
            let wire = format!("setblock {} {y} {z} minecraft:tripwire", x + 1);
            console(game, lp, &wire);
            let at = [f64::from(x) + 1.0, f64::from(y) + 0.25, f64::from(z) + 0.5];
            game.summon_with_nbt(lp, "minecraft:minecart", at, "{}")
                .unwrap()
                .expect("summon the cart");
            // Taken damage: the lava of its move's own pass breaks it, so pass 2 never runs.
            cart_mut(lp, 0).damage = 10.0;
            tick_carts(game, lp);
            assert_eq!(cart_count(lp), 0, "the lava breaks the cart");
            let wire = lp.common.lv.world.block(x + 1, y, z);
            assert_eq!(
                game.prop(wire, "powered").as_deref(),
                Some("true"),
                "the tripwire sensed it"
            );
        }),
        // `activateMinecart` runs the command between the move's pass and the tick's.
        "command_cart_takes_the_lava_away_before_its_tick_pass" => {
            in_cauldron(command_cart_takes_the_lava_away);
        }
        // A `vehicle_damage` hook on the stone's hurt removes an earlier cart; the hurt finds its cart again.
        "hurt_cart_after_a_vehicle_damage_hook_removes_an_earlier_cart" => {
            KILL_ON_DAMAGE.store(true, Ordering::SeqCst);
            with_cart_on_spikes(CartKind::Rideable, -1, false, true, |game, lp| {
                tick_carts(game, lp);
                assert!(!KILL_ON_DAMAGE.load(Ordering::SeqCst), "the hook ran");
                assert_eq!(cart_count(lp), 0, "the hook's kill and the stone's hurt");
            });
        }
        // `applyEffectsFromBlocks` ends the pass `stepOn` broke the cart in: rain puts it out.
        "broken_burning_minecart_in_rain_is_put_out" => {
            with_cart_on_spikes(CartKind::Rideable, -1, false, false, |game, lp| {
                // Plains over the cart: an empty chunk's biome is badlands, which is dry.
                game.install_live_features();
                let plains = world_biomes!(game.common).id("minecraft:plains");
                let quarts = lp.common.lv.world.layout().height() / 4;
                let chunk = Arc::make_mut(lp.common.lv.world.chunks.get_mut(&(0, 0)).unwrap());
                for (qx, qy, qz) in (1..=3)
                    .flat_map(|x| (0..quarts).map(move |y| (x, y)))
                    .flat_map(|(x, y)| (1..=3).map(move |z| (x, y, z)))
                {
                    chunk.set_biome_cell(qx, qy, qz, plains);
                }
                lp.common.lv.world.weather.set_levels(1.0, 0.0);
                cart_mut(lp, 0).fire_ticks = 100;
                let at = position_of(lp, spiked_key(lp));
                assert!(game.in_rain(lp, at, at.y + 0.7), "it rains on the cart");
                game.start_audio_capture();
                tick_carts(game, lp);
                let sounds = std::mem::take(&mut game.server.pending_sounds);
                game.stop_audio_capture();
                assert_eq!(cart_count(lp), 0, "the stone breaks the cart");
                assert!(
                    sounds
                        .iter()
                        .any(|sound| sound.event == "minecraft:entity.generic.extinguish_fire"),
                    "the rain puts the broken cart out"
                );
            });
        }
        // `NewMinecartBehavior.pushEntities` asks `pushableBy` of a rideable cart at any speed: a `collisionRule never` team keeps two slow carts apart.
        "slow_new_minecart_pushes_past_no_never_team" => in_cauldron(|game, lp| {
            with_new_minecarts(game);
            for command in [
                "fill 1 63 1 6 63 6 minecraft:stone",
                "summon minecraft:minecart 3.5 64 3.5 {Tags:[\"calm\"]}",
                "summon minecraft:minecart 3.8 64 3.5",
                "team add calm",
                "team modify calm collisionRule never",
                "team join calm @e[type=minecraft:minecart,tag=calm]",
            ] {
                console(game, lp, command);
            }
            tick_carts(game, lp);
            let pushes: Vec<_> = cart_keys(lp)
                .into_iter()
                .map(|key| {
                    let velocity = velocity_of(lp, key);
                    (velocity.x, velocity.z)
                })
                .collect();
            assert_eq!(
                pushes,
                [(0.0, 0.0), (0.0, 0.0)],
                "neither cart pushes the other"
            );
        }),
        // `NewMinecartBehavior.pushEntities` pushes an intersecting player and rebounds an empty rideable cart, subject to team rules.
        "new_minecart_colliding_with_player_pushes_both" => in_cauldron(|game, lp| {
            with_new_minecarts(game);
            console(game, lp, "fill 1 63 1 8 63 6 minecraft:stone");
            place_player(lp, Vec3::new(4.6, 64.0, 3.5));
            console(
                game,
                lp,
                "summon minecraft:minecart 3.5 64 3.5 {Motion:[0.6d,0.0d,0.0d]}",
            );
            tick_carts(game, lp);
            let player_vx = lp.common.pl.player.as_ref().unwrap().velocity.x;
            let cart_vx = velocity_of(lp, cart_keys(lp)[0]).x;
            assert!(
                player_vx > 0.0,
                "moving cart pushes player forward: {player_vx}"
            );
            assert!(cart_vx < 0.0, "empty cart rebounds from player: {cart_vx}");

            for command in [
                "kill @e[type=minecraft:minecart]",
                "team add calm",
                "team modify calm collisionRule never",
                "summon minecraft:minecart 3.5 64 3.5 {Tags:[\"calm\"],Motion:[0.6d,0.0d,0.0d]}",
                "team join calm @e[type=minecraft:minecart,tag=calm]",
            ] {
                console(game, lp, command);
            }
            place_player(lp, Vec3::new(4.6, 64.0, 3.5));
            tick_carts(game, lp);
            assert_eq!(
                lp.common.pl.player.as_ref().unwrap().velocity.x,
                0.0,
                "collisionRule never keeps the player unpushed"
            );
        }),
        // `AbstractMinecart.tick`'s lava check on a broken cart: `lavaIgnite`, then half the fall.
        "broken_cart_lava_check_still_ignites" => {
            with_cart_on_spikes(CartKind::Rideable, -1, false, false, |game, lp| {
                let key = spiked_key(lp);
                let mut c = lp.common.lv.bodies.carts.get(key).unwrap().clone();
                (c.fire_ticks, c.ticks_frozen, c.fall_distance) = (0, 50, 8.0);
                let id = id_of(lp, key);
                game.server.broken_cart = Some(crate::game::entity_server::BrokenCart {
                    id,
                    silent: false,
                    kept: true,
                    left: None,
                });
                game.broken_cart_lava_hurt(lp, key, id, &mut c);
                assert_eq!(
                    (c.fire_ticks, c.ticks_frozen, c.fall_distance),
                    (300, 0, 4.0)
                );
            });
        }
        // A broken fuse-0 TNT cart still explodes: `MinecartTNT.tick` has no `isAlive` check.
        "broken_primed_tnt_minecart_still_explodes" => {
            with_cart_on_spikes(CartKind::Tnt, 0, false, false, |game, lp| {
                game.start_audio_capture();
                tick_carts(game, lp);
                let sounds = std::mem::take(&mut game.server.pending_sounds);
                game.stop_audio_capture();
                assert_eq!(cart_count(lp), 0, "the stone breaks the cart");
                assert!(
                    sounds
                        .iter()
                        .any(|sound| sound.event == "minecraft:entity.generic.explode"),
                    "the broken cart still explodes"
                );
            });
        }
        // Lava breaks the command cart at tick end, after `activateMinecart` has run its command.
        "broken_command_block_minecart_still_runs_its_command" => {
            in_cauldron(|game, lp| command_cart_into_lava(game, lp, 0.0));
        }
        // Hit for 10, it breaks in `moveAlongTrack`; `activateMinecart` has no `isAlive` check.
        "command_block_minecart_its_move_breaks_still_runs_its_command" => {
            in_cauldron(|game, lp| command_cart_into_lava(game, lp, 10.0));
        }
        case => panic!("unknown case {case:?}"),
    }
}
