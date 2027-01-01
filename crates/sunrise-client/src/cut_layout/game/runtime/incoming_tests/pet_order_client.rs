use crate::game::core_tests::pet_order_tests::{CAT, WOLF};
use crate::game::load_resources;
use crate::settings::Settings;
use mod_api::EntityId;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::Options;
use sunrise_gameplay_common::game::resource_load::Progress;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::{Mob, MobSyncedWork};
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

pub(crate) fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::ServerGame<'a> {
    let root = crate::prepared_test_root::prepared_root(&[]);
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
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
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
        assert!(game.run_command(lp, "fill 0 63 0 15 63 15 stone"));
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
        lp.common.pl.selected = 0;
        game.set_mode_id(lp, 0);
        let kind = game.res.mob_types().get("minecraft:wolf").unwrap().clone();
        let mut wolf = Mob::new(kind, 0.0);
        let mut synced = MobSyncedWork::for_mob(&wolf, None);
        sunrise_sim::mobs::tame::set_tame(&mut wolf, &mut synced, true);
        wolf.extra.owner = Some(game.acting_player_uuid(lp));
        let mut base = EntityBase::new(
            EntityId::new(WOLF).unwrap(),
            wolf.kind.type_key,
            [0, 0, 0, WOLF as i32],
            Vec3::new(0.5, 64.0, 2.0),
            DEFAULT_MAX_AIR,
        );
        base.flags
            .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
        game.admit_new_mob_with_synced(lp, base, ColdBase::new(), wolf, &synced);
        let kind = game.res.mob_types().get("minecraft:cat").unwrap().clone();
        let mut cat = Mob::new(kind, 0.0);
        let mut synced = MobSyncedWork::for_mob(&cat, None);
        sunrise_sim::mobs::tame::set_tame(&mut cat, &mut synced, true);
        cat.extra.owner = Some(game.acting_player_uuid(lp));
        let mut base = EntityBase::new(
            EntityId::new(CAT).unwrap(),
            cat.kind.type_key,
            [0, 0, 0, CAT as i32],
            Vec3::new(2.0, 64.0, 2.0),
            DEFAULT_MAX_AIR,
        );
        base.flags
            .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
        game.admit_new_mob_with_synced(lp, base, ColdBase::new(), cat, &synced);
    });
    game
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
