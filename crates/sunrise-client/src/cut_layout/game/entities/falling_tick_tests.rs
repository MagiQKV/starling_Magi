//! A falling block's parts hear each tick it ends in the air (`falling_tick`), and not the
//! tick it lands.
use mod_api::{
    BlockPart, EntityId, FallingTickEvent, Hooks, ModEntry, Registrar, RegistrationContext,
    ServerHost,
};
use mod_platform::__private::part_tests::{falling_tick_game_thread, falling_ticks_heard};
use std::sync::{Arc, Mutex};
use sunrise_core::{geometry::Vec3, position::BlockPos};
use sunrise_level::chunk::Chunk;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};
use {
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
    sunrise_gameplay_common::game::{FallingBlock, commands_common::Target},
};

#[test]
#[ignore = "daily"]
fn a_falling_part_hears_each_airborne_tick_and_not_the_landing() {
    falling_tick_game_thread();
    with_game(|game| {
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            lp.common.lv.world.set(0, 60, 0, stone).unwrap();
            sand_at(game, lp, 71);
            let key = entity_key(lp, 71).unwrap();
            let mut ticks = 0;
            while lp.common.lv.bodies.falling.iter().len() != 0 {
                assert!(ticks < 200, "the sand never landed");
                game.tick_falling_body(lp, key).unwrap();
                ticks += 1;
            }
            // Every tick but the landing one.
            assert!(ticks > 1);
            assert_eq!(falling_ticks_heard(), ticks - 1);
        });
    });
}

/// What the part heard: the falling block's id and its position as the part reads it.
type Heard = Arc<Mutex<Vec<(u32, Option<[f64; 3]>)>>>;

/// A sand part that records each falling tick and gives the block an upward velocity.
#[derive(Clone)]
struct Recorder(Heard);

#[mod_api::__subscriptions]
impl Hooks for Recorder {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let sand = r.block_key("minecraft:sand");
        r.block_part(sand, self.clone());
    }
}
#[mod_api::sunrise_part]
impl BlockPart for Recorder {
    fn falling_tick(&self, host: &mut dyn ServerHost, event: &mut FallingTickEvent) {
        self.0
            .lock()
            .unwrap()
            .push((event.entity.id().get(), event.entity.position(host)));
        assert!(
            event
                .entity
                .set_delta_movement(host, [0.0, 0.5, 0.0])
                .is_ok()
        );
    }
}

fn sand_at(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) {
    let sand = game
        .pack
        .assets
        .registry
        .default_state("minecraft:sand")
        .unwrap();
    let at = Vec3::new(0.5, 70.0, 0.5);
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        mod_api::__private::entity_types::FALLING_BLOCK,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_falling(
        lp,
        base,
        ColdBase::new(),
        FallingBlock {
            size_answer: None,
            ground: Default::default(),
            fire_ticks: 0,
            attachment_lifetime: Default::default(),
            rotation: [0.0; 2],
            state: sand,
            blocks_building: true,
            start_pos: BlockPos::new(0, 70, 0),
            previous: at,
            age: 0,
            no_gravity: false,
            portal: Default::default(),
            drop_item: false,
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            damage: Default::default(),
            sync_delta: Default::default(),
            saved: None,
        },
    );
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn with_recorder(check: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &Heard)) {
    let heard = Heard::default();
    let mods: mod_api::Mods =
        vec![ModEntry::new("recorder", Box::new(Recorder(heard.clone())))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        with_game(|game| {
            game.with_turn(|_, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            });
            check(game, &heard);
        });
    });
}

/// The listener names the falling block and reads where the tick left it, and what it writes
/// to the block's velocity is what the stored falling block carries afterwards.
#[test]
#[ignore = "daily"]
fn a_falling_listener_reads_its_block_and_its_velocity_write_lands() {
    with_recorder(|game, heard| {
        game.with_turn(|game, lp| {
            sand_at(game, lp, 71);
            let key = entity_key(lp, 71).unwrap();
            game.tick_falling_body(lp, key).unwrap();
            let heard = heard.lock().unwrap();
            let [(id, Some([x, y, z]))] = &heard[..] else {
                panic!("one tick heard with a position: {heard:?}");
            };
            assert_eq!((*id, *x, *z), (71, 0.5, 0.5));
            assert!(*y < 70.0, "the sand has fallen: {y}");
            let block = lp.common.lv.store.base(key).unwrap();
            assert_eq!(block.velocity, Vec3::new(0.0, 0.5, 0.0));
        });
    });
}

/// A falling block gone before its tick is skipped, and a second tick of it hears nothing either.
#[test]
#[ignore = "daily"]
fn a_falling_block_gone_before_its_tick_is_skipped() {
    with_recorder(|game, heard| {
        game.with_turn(|game, lp| {
            sand_at(game, lp, 71);
            let key = entity_key(lp, 71).unwrap();
            assert!(game.kill_target(lp, Target::Falling(71)));
            game.tick_falling_body(lp, key).unwrap();
            assert!(heard.lock().unwrap().is_empty());
            game.tick_falling_body(lp, key).unwrap();
            assert!(heard.lock().unwrap().is_empty());
        });
    });
}
