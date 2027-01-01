use mod_api::EntityId;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_sim::projectiles::ProjectileKind;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

#[test]
#[ignore = "daily"]
fn conversion_transfers_tags_and_team() {
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_sim::{
        mobs::{Mob, conversion::Params},
        save::uuid_text,
    };

    super::super::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            let from = Mob::new(kind, 0.0);
            let base = EntityBase::new(
                EntityId::new(100).unwrap(),
                from.kind.type_key,
                [0, 0, 0, 100],
                Vec3::ZERO,
                DEFAULT_MAX_AIR,
            );
            let from_key = game.admit_new_mob(lp, base, ColdBase::new(), from.clone());
            game.server.next_entity = 100;
            game.set_entity_tags(lp, Target::Mob(100), &["tracked".into()]);
            let old = uuid_text(game.uuid_for(lp, 100));
            game.load_scoreboard();
            game.score.board.add_team("test");
            game.score.board.add_to_team(&old, "test");
            let id = game
                .convert_to(
                    lp,
                    from_key,
                    &from,
                    "minecraft:zombie_villager",
                    Params {
                        keep_equipment: false,
                        preserve_can_pick_up_loot: true,
                    },
                    false,
                    |_, _lp, _| {},
                )
                .unwrap();
            assert_eq!(game.tags_of(lp, Target::Mob(id)), ["tracked"]);
            let new = uuid_text(game.uuid_for(lp, id));
            assert_eq!(game.score.board.players_team(&new).unwrap().name, "test");
            assert!(game.score.board.players_team(&old).is_none());
        });
    });
}

#[test]
#[ignore = "daily"]
fn ender_pearl_clears_impulse_before_next_fall() {
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::motion::{MotionWorld, PlayerMotion};
    use sunrise_sim::{
        mobs::Who,
        projectiles::{Hit, Projectile},
    };
    use {
        crate::game::load_resources, crate::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };

    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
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
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp2| {
        let mut player = PlayerMotion::new(game.motion, Vec3::new(0.0, 64.0, 0.0));
        player
            .impulse
            .set_ignore_fall_damage(true, Some(player.position));
        player.fall_distance = 4.0;
        lp2.common.pl.player.set_live(player);
        let destination = Vec3::new(0.0, 80.0, 0.0);
        let mut pearl = Projectile::new(ProjectileKind::EnderPearl, destination, Some(Who::Player));
        pearl.previous = destination;
        let (pearl_key, _) = game
            .add_projectile(
                lp2,
                pearl.clone(),
                Vec3::ZERO,
                sunrise_sim::save::Constructed::from_random(
                    sunrise_core::random::EntityRandom::own(
                        sunrise_core::random::LegacyRandom::new(0),
                    ),
                ),
            )
            .unwrap();
        game.projectile_hit(
            lp2,
            pearl_key,
            &pearl,
            Hit::Block {
                pos: [0, 80, 0],
                at: destination,
                face: [0; 3],
            },
        )
        .unwrap();
        use sunrise_gameplay_common::game::{Side as _, side_ops::tables::SideOps as _};
        let (common, state) = (&mut game.common, &game.server);
        let acting = state.actor_uuid();
        let player = lp2.common.pl.player.as_mut().unwrap();
        assert_eq!(player.position, destination);
        assert_eq!(player.fall_distance, 0.0);
        let level = state.level_ref(lp2.common.lv.dim(), common.native_lifecycle.epoch());
        let side = sunrise_gameplay_common::game_side!(lp2;
            common,
            sunrise_gameplay_common::game::native_surface::SideMeta::without_actor(acting, level, state.session_lock_active()),
            state.side_level_features(common.level.enabled_features.as_arc()),
            state.side_game_tag_items(&common.res)
        );
        let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
        let damaged = MotionWorld {
            side: &side,
            entities: &[],
            player,
            scene: &mut lp2.common.lv.world,
            assets: &common.pack.assets,
            collision_binding: common.collision,
            resources: common.motion,
            game_time: common.level_data.game_time,
            health_rules: common.level_data.health_rules,
            health: &common.health_resources,
            tag_items: Some(common.res.items()),
            damage_tags: &damage_tags,
            loop_context: &common.loop_context,
            damage_hooks: &sunrise_sim::health::DamageHooks::NONE,
            block_registries: Some(&common.ui.registries),
        }
        .cause_mount_fall(10.0, 1.0)
        .unwrap();
        assert!(
            damaged,
            "a ten-block fall after the teleport must cause damage"
        );
    });
}

#[test]
#[ignore = "daily"]
fn wolf_owner_rejoining_receives_the_kill_statistic() {
    use std::sync::Arc;
    use sunrise_core::{geometry::Vec3, position::BlockPos};
    use sunrise_sim::advancements::{Advancement, Criterion, Rewards, Tree};
    use sunrise_sim::mobs::{Damage, Mob};

    for dedicated in [false, true] {
        super::super::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                if dedicated {
                    game.options.dedicated = Some(Vec::new());
                }
                let mut tree = Tree::default();
                tree.list.push(Advancement {
                    id: "test:catalyst".into(),
                    parent: None,
                    display: None,
                    criteria: vec![Criterion {
                        name: "kill".into(),
                        trigger: "minecraft:kill_mob_near_sculk_catalyst".into(),
                        conditions: serde_json::json!({}).into(),
                        player: None,
                    }],
                    requirements: vec![vec!["kill".into()]],
                    rewards: Rewards::default(),
                });
                tree.by_id.insert("test:catalyst".into(), 0);
                tree.by_trigger.insert(
                    "minecraft:kill_mob_near_sculk_catalyst".into(),
                    vec![(0, 0)],
                );
                game.adv.tree = Arc::new(tree);
                lp.common.pl.adv_loaded = true;
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                let catalyst = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sculk_catalyst")
                    .unwrap();
                game.with_level(lp, |b, level, ticks| {
                    b.set_block(level, ticks, BlockPos::new(1, 0, 0), catalyst, 2 | 16);
                });
                game.sculk_prepare(lp);
                game.sculk_sync_index(lp);
                assert!(lp.common.lv.world.block_entities.contains_key(&(1, 0, 0)));
                let wolf_type = game.res.mob_types().get("minecraft:wolf").unwrap().clone();
                let pig_type = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let mut wolf = Mob::new(wolf_type, 0.0);
                wolf.extra.tame = true;
                wolf.extra.owner = Some(sunrise_sim::lan::playerdata::uuid_ints(12));
                let wolf_base = EntityBase::new(
                    EntityId::new(100).unwrap(),
                    wolf.kind.type_key,
                    [0, 0, 0, 100],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                let wolf_key = game.admit_new_mob(lp, wolf_base, ColdBase::new(), wolf);
                let pig = Mob::new(pig_type, 0.0);
                let pig_base = EntityBase::new(
                    EntityId::new(101).unwrap(),
                    pig.kind.type_key,
                    [0, 0, 0, 101],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                let pig_key = game.admit_new_mob(lp, pig_base, ColdBase::new(), pig);
                {
                    let value = false;
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| guest.placed = value);
                }
                game.resolve_player_responsible(lp, 101, Damage::mob(100, [0.0; 3]));
                let credit = lp
                    .common
                    .lv
                    .bodies
                    .living(pig_key)
                    .and_then(|c| c.credit)
                    .unwrap();
                assert!(game.resolve_player_credit(lp, credit).is_none());
                {
                    let value = true;
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| guest.placed = value);
                }
                assert_eq!(game.resolve_player_credit(lp, credit), Some(Some(12)));
                let victim = lp.common.lv.bodies.mobs.get(pig_key).unwrap().clone();
                let victim_base = *lp.common.lv.store.base(pig_key).unwrap();
                let victim_synced = sunrise_sim::mobs::MobSyncedWork::lend(
                    &victim_base,
                    lp.common.lv.store.cold(pig_key).unwrap(),
                    lp.common.lv.store.body(pig_key).unwrap(),
                )
                .unwrap();
                game.mob_die(lp, &victim, &victim_base, victim_synced.read());
                let stats = &game
                    .server
                    .players
                    .by_conn(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap()
                    .common
                    .stats;
                assert_eq!(stats.get("custom", "minecraft:mob_kills"), 1);
                {
                    let host = game.server.lan.as_ref().unwrap();
                    let progress = &mut game
                        .server
                        .players
                        .by_conn_mut(host, 12)
                        .unwrap()
                        .common
                        .adv_progress;
                    assert!(progress.has("test:catalyst", "kill"));
                    *progress = Default::default();
                }
                let second = victim.clone();
                let mut second_base = victim_base;
                second_base.id = EntityId::new(102).unwrap();
                second_base.uuid = [0, 0, 0, 102];
                let second_key = game.admit_new_mob(
                    lp,
                    second_base,
                    sunrise_sim::store::cold::ColdBase::new(),
                    second.clone(),
                );
                let second_base = *lp.common.lv.store.base(second_key).unwrap();
                lp.common.lv.bodies.ensure_living_mut(second_key).credit = Some(
                    sunrise_gameplay_common::game::combat_common::PlayerCredit(12),
                );
                game.as_player(lp, 12, |game, lp| {
                    game.mob_die(lp, &second, &second_base, victim_synced.read())
                })
                .unwrap();
                let host = game.server.lan.as_ref().unwrap();
                assert_eq!(
                    game.server
                        .players
                        .by_conn(host, 12)
                        .unwrap()
                        .common
                        .stats
                        .get("custom", "minecraft:mob_kills"),
                    2
                );
                assert!(
                    game.server
                        .players
                        .by_conn(host, 12)
                        .unwrap()
                        .common
                        .adv_progress
                        .has("test:catalyst", "kill")
                );
                {
                    let value = "minecraft:the_nether".into();
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| guest.dimension = value);
                }
                let third = victim.clone();
                let mut third_base = victim_base;
                third_base.id = EntityId::new(103).unwrap();
                third_base.uuid = [0, 0, 0, 103];
                let third_key = game.admit_new_mob(
                    lp,
                    third_base,
                    sunrise_sim::store::cold::ColdBase::new(),
                    third.clone(),
                );
                let third_base = *lp.common.lv.store.base(third_key).unwrap();
                game.resolve_player_responsible(lp, 101, Damage::mob(100, [0.0; 3]));
                let credit = lp
                    .common
                    .lv
                    .bodies
                    .living_mut(pig_key)
                    .and_then(|c| c.credit.take())
                    .unwrap();
                lp.common.lv.bodies.ensure_living_mut(third_key).credit = Some(credit);
                game.mob_die(lp, &third, &third_base, victim_synced.read());
                let host = game.server.lan.as_ref().unwrap();
                assert_eq!(
                    game.server
                        .players
                        .by_conn(host, 12)
                        .unwrap()
                        .common
                        .stats
                        .get("custom", "minecraft:mob_kills"),
                    3
                );
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(wolf_key)
                    .unwrap()
                    .extra
                    .owner = None;
                game.resolve_player_responsible(lp, 101, Damage::mob(100, [0.0; 3]));
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .living(pig_key)
                        .and_then(|c| c.credit)
                        .is_none()
                );
            });
        });
    }
}
