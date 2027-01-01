//! Milking a farm animal and shearing a sheep or mooshroom by hand: the milk
//! pitch is fixed at 1.0 (`AbstractCow.mobInteract`, `Goat.mobInteract`,
//! `MushroomCow.mobInteract`) and shearing posts `GameEvent.SHEAR` with the
//! player (`Sheep.mobInteract`, `MushroomCow.mobInteract`).
use std::sync::Arc;
use sunrise_core::{geometry::Vec3, position::ChunkPos};
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::{Mob, Who};
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};
use {
    crate::game::*,
    sunrise_gameplay_common::game::{
        InteractTarget, ItemStack, Options, Progress, Resources, execution_role,
    },
};

fn game<'a>(resources: &'a mut Option<Arc<Resources>>) -> sunrise_gameplay::game::ServerGame<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
    game_at(resources, root)
}

fn game_at<'a>(
    resources: &'a mut Option<Arc<Resources>>,
    root: std::path::PathBuf,
) -> sunrise_gameplay::game::ServerGame<'a> {
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = sunrise_gameplay::game::ServerGame::new(
        res,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
        lp.common.pl.selected = 0;
        game.set_mode_id(lp, 0);
    });
    game
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn spawn(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    kind: &str,
    id: u32,
    at: [f64; 3],
) {
    let live: Vec<u32> = lp
        .common
        .lv
        .bodies
        .mobs
        .iter()
        .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
        .collect();
    for live in live {
        let gone = game.entity(lp, live).unwrap();
        assert!(game.entity_remove(lp, gone, mod_api::RemovalReason::Discarded));
    }
    game.native_removals_flush(lp);
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    let mob = Mob::new(kind, 0.0);
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        Vec3::new(at[0], at[1], at[2]),
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob);
}

fn target(id: u32) -> Option<InteractTarget> {
    Some(InteractTarget {
        id: id as i32,
        location: [0.0, 0.0, 0.0],
    })
}

fn take_shear_events() -> Vec<(&'static str, [f64; 3], Option<Who>)> {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS.with(|events| {
        std::mem::take(events.borrow_mut().as_mut().unwrap())
            .into_iter()
            .filter(|event| event.0 == "minecraft:shear")
            .collect()
    })
}

#[test]
#[ignore = "daily"]
fn milk_sounds_carry_pitch_one_and_draw_no_level_random() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        for (kind, item, sound) in [
            (
                "minecraft:cow",
                "minecraft:bucket",
                "minecraft:entity.cow.milk",
            ),
            (
                "minecraft:goat",
                "minecraft:bucket",
                "minecraft:entity.goat.milk",
            ),
            (
                "minecraft:mooshroom",
                "minecraft:bowl",
                "minecraft:entity.mooshroom.milk",
            ),
        ] {
            spawn(game, lp, kind, 7, [2.5, 64.0, 2.5]);
            lp.common.pl.inventory[0] = Some(ItemStack::new(item, 1));
            game.start_audio_capture();
            let before = lp.common.lv.world.random.get().state();
            assert!(game.interact_mob(lp, target(7)).unwrap(), "{kind}");
            let sounds = std::mem::take(&mut game.server.pending_sounds);
            let heard: Vec<_> = sounds.iter().filter(|s| s.event == sound).collect();
            assert_eq!(heard.len(), 1, "{kind}: {sounds:?}");
            assert_eq!(heard[0].pitch, 1.0, "{kind} milk pitch");
            assert_eq!(
                lp.common.lv.world.random.get().state(),
                before,
                "{kind} milk drew the level random"
            );
        }
    })
}

#[test]
#[ignore = "daily"]
fn a_brown_mooshroom_milks_the_effects_of_a_mod_block_item() {
    use sunrise_gameplay_common::game::api_values::TryIntoEngine;
    use sunrise_mod_package::{content::Content, enabled::EnabledMods};
    use sunrise_sim::mod_content::{ContentMod, resource_root};

    let base = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let scratch =
        std::env::temp_dir().join(format!("sunrise-mooshroom-stew-{}", std::process::id()));
    let mut block = mod_api::Block::new("stewtest:herb", "minecraft:stone");
    block.suspicious_stew_effects = Some(vec![
        ("minecraft:luck".into(), 81),
        ("minecraft:speed".into(), 24),
    ]);
    let mut content = Content::declared("stewtest");
    content
        .declare(&[block.try_into_engine(&()).unwrap()], &[])
        .unwrap();
    let root = resource_root(
        &base,
        &scratch.join("jars"),
        &[ContentMod {
            id: "stewtest".into(),
            content,
            jars: Vec::new(),
        }],
        &scratch,
        &EnabledMods::new([("stewtest".into(), mod_api::Side::Both)]),
    )
    .unwrap();

    let mut resources = None;
    let mut game = game_at(&mut resources, root);
    game.with_turn(|game, lp| {
        spawn(game, lp, "minecraft:mooshroom", 7, [2.5, 64.0, 2.5]);
        let key = entity_key(lp, 7).unwrap();
        lp.common.lv.bodies.mobs.get_mut(key).unwrap().extra.variant = 1;
        lp.common.pl.inventory[0] = Some(ItemStack::new("stewtest:herb", 1));
        assert!(game.interact_mob(lp, target(7)).unwrap());
        assert!(lp.common.pl.inventory[0].is_none());

        lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:bowl", 1));
        assert!(game.interact_mob(lp, target(7)).unwrap());
        let stew = lp.common.pl.inventory[0].as_ref().unwrap();
        assert_eq!((&*stew.item, stew.count), ("minecraft:suspicious_stew", 1));
        assert_eq!(
            stew.data().unwrap().stew_effects,
            [
                (Arc::from("minecraft:luck"), 81),
                (Arc::from("minecraft:speed"), 24)
            ]
        );
        let key = entity_key(lp, 7).unwrap();
        assert!(
            lp.common
                .lv
                .bodies
                .mobs
                .get(key)
                .unwrap()
                .extra
                .stew_effects
                .is_none()
        );
        let _ = game;
        std::fs::remove_dir_all(scratch).unwrap();
    });
}

#[test]
#[ignore = "daily"]
fn shearing_by_hand_posts_the_shear_game_event() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:shears", 1));
        sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
            .with(|events| *events.borrow_mut() = Some(Vec::new()));
        for (kind, id, at) in [
            ("minecraft:sheep", 11, [1.5, 64.0, 2.5]),
            ("minecraft:mooshroom", 12, [2.5, 64.0, 2.5]),
            ("minecraft:snow_golem", 13, [3.5, 64.0, 2.5]),
        ] {
            spawn(game, lp, kind, id, at);
            assert!(game.interact_mob(lp, target(id)).unwrap(), "{kind}");
            assert_eq!(
                take_shear_events(),
                vec![("minecraft:shear", at, Some(Who::Player))],
                "{kind}"
            );
        }
        sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
            .with(|events| *events.borrow_mut() = None);
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
