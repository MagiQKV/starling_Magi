//! `Enderman.hurtServer` teleports inside the hurt the game layer deals.
use mod_api::EntityId;
use std::sync::Arc;
use sunrise_core::{
    geometry::Vec3,
    position::ChunkPos,
    random::{EntityRandom, LegacyRandom, RandomSource},
};
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::{Mob, MobEvent, MobSyncedWork};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};
use {
    crate::game::load_resources, crate::settings::Settings,
    sunrise_gameplay::game::server_side::ServerTurn,
    sunrise_gameplay::game::server_side::explosion::BlockInteraction,
    sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
};

/// A game over 5x5 empty chunks around (0, 0) with a stone floor at y = 3:
/// every enderman teleport from (8.5, 4, 8.5) lands on it or fails.
fn floored_game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
    root: &std::path::Path,
) -> sunrise_gameplay::game::ServerGame<'a> {
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        Vec::new(),
        None,
        root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.to_path_buf();
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let resources = resources.insert(loaded.resources);
    let mut game = sunrise_gameplay::game::ServerGame::new(
        resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        for cx in -2..=2 {
            for cz in -2..=2 {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(ChunkPos::new(cx, cz))
                    .unwrap();
            }
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in -32..48 {
            for z in -32..48 {
                lp.common.lv.world.set(x, 3, z, stone).unwrap();
            }
        }
    });
    game
}

fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn mount_id(lp: &ServerTurn, id: u32) -> Option<u32> {
    use sunrise_sim::store::occupant::ServerOccupant;
    let store = &lp.common.lv.store;
    let vehicle = store
        .riding()
        .vehicle_of(ServerOccupant::Entity(entity_key(lp, id)?))?;
    store.base(vehicle.entity_key()?).map(|base| base.id.get())
}

fn rider_id(lp: &ServerTurn, id: u32) -> Option<u32> {
    use sunrise_sim::store::occupant::ServerOccupant;
    let store = &lp.common.lv.store;
    let rider = store
        .riding()
        .first_passenger(ServerOccupant::Entity(entity_key(lp, id)?))?;
    store.base(rider.entity_key()?).map(|base| base.id.get())
}

fn position_of(lp: &ServerTurn, id: u32) -> Vec3 {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.store.base(key).unwrap().position()
}

fn mob_positions(lp: &ServerTurn) -> Vec<Vec3> {
    lp.common
        .lv
        .bodies
        .mobs
        .iter()
        .filter_map(|(key, _)| lp.common.lv.store.base(key))
        .map(|base| base.position())
        .collect()
}

fn enderman(game: &sunrise_gameplay::game::ServerGame<'_>, seed: i64) -> Mob {
    let kind = game
        .res
        .mob_types()
        .get("minecraft:enderman")
        .unwrap()
        .clone();
    let mut mob = Mob::new(kind, 0.0);
    mob.random.set_seed(seed);
    mob.persistent = true;
    mob
}

/// Admits `mob` as entity `id` standing at `at`; `admit_new_mob` is `pub(in crate::game)`.
fn admit_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    at: Vec3,
    mob: Mob,
) -> EntityKey {
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob)
}

/// `ServerExplosion.hurtEntities` -> `Enderman.hurtServer`: an enderman the
/// blast hurts has teleported (or drawn not to) when the explosion returns.
#[test]
#[ignore = "daily"]
fn an_explosion_teleports_endermen_before_it_returns() {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = floored_game(&mut resources, &root);
    let center = Vec3::new(8.5, 4.0, 8.5);
    game.with_turn(|game, lp| {
        for k in 0..12 {
            let angle = f64::from(k) * std::f64::consts::TAU / 12.0;
            let at = Vec3::new(
                center.x + 2.5 * angle.cos(),
                center.y,
                center.z + 2.5 * angle.sin(),
            );
            let mob = enderman(game, 900 + i64::from(k));
            admit_mob(game, lp, 500 + k as u32, at, mob);
        }
        let before = mob_positions(lp);
        game.server_explode(
            lp,
            [center.x, center.y, center.z],
            4.0,
            BlockInteraction::Keep,
            false,
        )
        .unwrap();
        let pending: Vec<u32> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter(|(_, m)| m.extra.counter2 > 0)
            .filter_map(|(key, _)| lp.common.lv.store.base(key))
            .map(|base| base.id.get())
            .collect();
        assert!(
            pending.is_empty(),
            "teleports left for the AI step: {pending:?}"
        );
        let moved = mob_positions(lp)
            .iter()
            .zip(&before)
            .filter(|(p, b)| p.distance(**b) > 3.0)
            .count();
        assert!(moved > 0, "no enderman teleported");
    });
}

/// `LivingEntity.hurtServer` runs `InfestedMobEffect.onMobHurt` before
/// `Enderman.hurtServer` teleports: the silverfish come out where the enderman
/// was hurt, from its random's next draws.
#[test]
#[ignore = "daily"]
fn an_infested_endermans_silverfish_come_out_where_it_was_hurt() {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = floored_game(&mut resources, &root);
    let at = Vec3::new(8.5, 4.0, 8.5);
    // A hurt with nothing living behind it, from a seed whose draws after the
    // hurt sound pass the effect's 1-in-10 chance and then `nextInt(10) != 0`:
    // `Mob::damage` leaves the silverfish and one `teleport()`.
    game.with_turn(|game, lp| {
        let hurt = |seed| {
            let mut mob = enderman(game, seed);
            let mut synced = MobSyncedWork::for_mob(&mob, None);
            mob.add_effect(&mut synced, "minecraft:infested", 200, 0);
            let mut level = sunrise_sim::health::TestLevel::new(0);
            let mut base = EntityBase::new(
                EntityId::new(1).unwrap(),
                mob.kind.type_key,
                [0, 0, 0, 1],
                at,
                DEFAULT_MAX_AIR,
            );
            mob.damage(
                &mut base,
                &mut synced,
                &mut level.level(),
                1.0,
                sunrise_sim::mobs::Damage::of(sunrise_sim::mobs::DamageKind::Generic),
            );
            (mob, synced)
        };
        let (mob, synced) = (0..10_000)
            .map(hurt)
            .find(|(m, _)| {
                m.extra.counter2 == 1
                    && m.outbox
                        .iter()
                        .any(|e| matches!(e, MobEvent::Infested { .. }))
            })
            .expect("no seed spawns silverfish and teleports");
        let base = EntityBase::new(
            EntityId::new(600).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, 600],
            at,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced);
        game.settle_hurt_teleports(lp).unwrap();
        assert!(
            position_of(lp, 600).distance(at) > 3.0,
            "the enderman did not teleport"
        );
        let silverfish: Vec<Vec3> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter(|(_, m)| m.kind.id == "minecraft:silverfish")
            .filter_map(|(key, _)| lp.common.lv.store.base(key))
            .map(|base| base.position())
            .collect();
        assert!(!silverfish.is_empty(), "no silverfish");
        for p in silverfish {
            assert!(p.distance(at) < 3.0, "silverfish at {p:?}, hurt at {at:?}");
        }
    })
}

fn shulker(game: &sunrise_gameplay::game::ServerGame<'_>, seed: i64) -> Mob {
    let kind = game
        .res
        .mob_types()
        .get("minecraft:shulker")
        .unwrap()
        .clone();
    let mut mob = Mob::new(kind, 0.0);
    mob.random.set_seed(seed);
    mob.persistent = true;
    mob
}

/// `ShulkerBullet.onHitEntity` -> `Shulker.hurtServer`: an open shulker a
/// bullet hurts runs `hitByShulkerBullet` (its teleport) inside the hurt, so
/// it has moved when the hit returns, and the levitation still lands on it.
#[test]
#[ignore = "daily"]
fn a_shulker_bullets_hit_teleports_an_open_shulker_before_it_returns() {
    use sunrise_sim::projectiles::{Hit, Projectile, ProjectileKind};
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = floored_game(&mut resources, &root);
    let at = Vec3::new(8.5, 4.0, 8.5);
    let mut moved = 0;
    // On a flat floor one try in 17 finds a block to cling to: some seeds teleport.
    game.with_turn(|game, lp| {
        for seed in 0..40 {
            let id = 700 + seed as u32;
            let mut mob = shulker(game, seed);
            // Open: hitByShulkerBullet is for an open shell only.
            mob.extra.counter = 100;
            admit_mob(game, lp, id, at, mob);
            let bullet = Projectile::new(
                ProjectileKind::ShulkerBullet {
                    target: None,
                    dir: None,
                    steps: 0,
                    delta: [0.0, 0.0, 0.0],
                },
                Vec3::new(at.x, at.y + 0.5, at.z - 1.0),
                None,
            );
            let (bullet_key, _) = game
                .add_projectile(
                    lp,
                    bullet,
                    Vec3::ZERO,
                    sunrise_sim::save::Constructed::from_random(EntityRandom::own(
                        LegacyRandom::new(0),
                    )),
                )
                .unwrap();
            let bullet = lp
                .common
                .lv
                .bodies
                .projectiles
                .get(bullet_key)
                .unwrap()
                .clone();
            game.projectile_hit(
                lp,
                bullet_key,
                &bullet,
                Hit::Entity {
                    who: sunrise_sim::mobs::Who::Mob(id),
                    at: Vec3::new(at.x, at.y + 0.5, at.z),
                },
            )
            .unwrap();
            let key = entity_key(lp, id).unwrap();
            let m = lp.common.lv.bodies.mobs.get(key).unwrap();
            assert!(
                !m.extra.flag && !m.extra.flag2,
                "seed {seed}: a teleport left for the AI step"
            );
            assert!(
                m.has_effect("minecraft:levitation"),
                "seed {seed}: no levitation"
            );
            if position_of(lp, id).distance(at) > 0.5 {
                moved += 1;
            }
            discard_mobs(game, lp);
        }
        assert!(moved > 0, "no shulker teleported");
    });
}

/// `Shulker.teleportSomewhere` -> `Entity.unRide`: a mob riding the shulker
/// gets off where the shulker stood (`ejectPassengers`) instead of being
/// carried to where it teleports.
#[test]
#[ignore = "daily"]
fn a_teleporting_shulker_leaves_its_rider_behind() {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = floored_game(&mut resources, &root);
    let at = Vec3::new(8.5, 4.0, 8.5);
    let mut teleported = 0;
    game.with_turn(|game, lp| {
        for seed in 0..40 {
            let (id, rider) = (800 + 2 * seed as u32, 801 + 2 * seed as u32);
            let mut mob = shulker(game, seed);
            // What `after_hurt` leaves after a low-health roll.
            mob.extra.flag = true;
            admit_mob(game, lp, id, at, mob);
            let mut zombie = enderman(game, 0);
            zombie.kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            admit_mob(game, lp, rider, at, zombie);
            assert!(
                game.try_mount_mob(lp, rider, id),
                "seed {seed}: not mounted"
            );
            game.settle_hurt_teleports(lp).unwrap();
            let (s_pos, z_pos) = (position_of(lp, id), position_of(lp, rider));
            if s_pos.distance(at) > 0.5 {
                teleported += 1;
                assert_eq!(mount_id(lp, rider), None, "seed {seed}: still riding");
                assert_eq!(rider_id(lp, id), None, "seed {seed}: still carrying");
                assert!(
                    z_pos.distance(at) < 2.0,
                    "seed {seed}: rider at {z_pos:?}, shulker left {at:?}"
                );
            } else {
                assert_eq!(
                    mount_id(lp, rider),
                    Some(id),
                    "seed {seed}: thrown off without a teleport"
                );
            }
            discard_mobs(game, lp);
        }
        assert!(teleported > 0, "no shulker teleported");
    });
}

/// `Shulker.teleportSomewhere`: the teleport posts `GameEvent.TELEPORT` at
/// the block it left, between its sound and level event 2016, so a sculk
/// sensor where it stood hears the shulker arrive.
#[test]
#[ignore = "daily"]
fn a_teleporting_shulker_posts_teleport_where_it_stood() {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = floored_game(&mut resources, &root);
    game.with_turn(|game, lp| {game.build_registries();
    game.set_allow_commands(true);
    // A sensor just above the shulker hears the vibration where it stands.
    game.sculk_prepare(lp);
    assert!(game.run_command(lp, "setblock 8 5 8 sculk_sensor"));
    game.sculk_sync_index(lp);
    let at = Vec3::new(8.5, 4.0, 8.5);
    let old = [at.x, at.y, at.z];
    // `LevelAccessor.gameEvent(Holder, BlockPos, ..)` centers the block.
    let old_center = [at.x, at.y + 0.5, at.z];
    let mut teleported = false;
    for seed in 0..40 {
        let id = 900 + seed as u32;
        let mut mob = shulker(game, seed);
        // What `after_hurt` leaves for a low-health teleport.
        mob.extra.flag = true;
        let mut synced = MobSyncedWork::for_mob(&mob, None);
        let uuid = game.level.player_uuid;
        let rides = sunrise_gameplay::game::server_side::ServerAtRef {
            g: &*game,
            lp: &*lp,
        };
        let others: Vec<_> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, m)| {
                let base = lp.common.lv.store.base(key)?;
                let synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)?;
                Some(sunrise_gameplay_common::game::creatures::seen(
                    m,
                    base,
                    synced,
                    &rides,
                    uuid,
                    game.items(),
                ))
            })
            .collect();
        let mut level_random = lp.common.lv.world.random.get().clone();
        let mut events = Vec::new();
        let mut base = EntityBase::new(
            EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        {
            let world_at = sunrise_gameplay::game::server_side::ServerAtRef { g: &*game, lp: &*lp };
            let world = world_at.mob_world_base(&others);
            sunrise_sim::mobs::shulker::run_pending_teleports(
                &mut mob,
                &mut base,
                &mut synced,
                &world,
                &mut level_random,
                &mut events,
            );
        }
        if base.position().distance(at) <= 0.5 {
            continue;
        }
        teleported = true;
        let sound = events.iter().position(|e| {
            matches!(e, MobEvent::Sound(name, p, ..) if *name == "entity.shulker.teleport" && *p == old)
        });
        let teleport = events.iter().position(|e| {
            matches!(
                e,
                MobEvent::GameEvent { event, at: p, source, .. }
                    if *event == "minecraft:teleport" && *p == old_center && *source == id
            )
        });
        let level = events.iter().position(
            |e| matches!(e, MobEvent::LevelEvent { id: 2016, pos, .. } if *pos == [8, 4, 8]),
        );
        assert!(
            sound.is_some(),
            "seed {seed}: no teleport sound: {events:?}"
        );
        assert!(
            teleport.is_some(),
            "seed {seed}: no minecraft:teleport game event: {events:?}"
        );
        assert!(
            level.is_some(),
            "seed {seed}: no level event 2016: {events:?}"
        );
        assert!(
            sound < teleport && teleport < level,
            "seed {seed}: the game event is not between the sound and level event: {events:?}"
        );
        game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced);
        sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
            .with(|events| *events.borrow_mut() = Some(Vec::new()));
        game.handle_mob_events(lp, events).unwrap();
        let posted: Vec<_> = sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
            .with(|events| {
                events
                    .borrow_mut()
                    .take()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(event, _, _)| *event == "minecraft:teleport")
                    .map(|(_, pos, source)| (pos, source))
                    .collect()
            });
        assert_eq!(
            posted,
            [(old_center, Some(sunrise_sim::mobs::Who::Mob(id)))],
            "seed {seed}: the teleport event is posted from the shulker at its old position"
        );
        // The sensor above the old block holds that vibration.
        game.server.chat_capture = Some(Vec::new());
        assert!(game.run_command(lp, "data get block 8 5 8 listener.selector.event"));
        let said = game.server.chat_capture.take().unwrap_or_default();
        let said: String = said
            .iter()
            .map(sunrise_game_data::text::Text::plain)
            .collect();
        assert!(
            said.contains("minecraft:teleport") && said.contains("[8.5d, 4.5d, 8.5d]"),
            "seed {seed}: the sensor did not hear the teleport: {said}"
        );
        break;
    }
    assert!(teleported, "no shulker teleported");});
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

fn discard_mobs(game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut ServerTurn) {
    let ids: Vec<u32> = lp
        .common
        .lv
        .bodies
        .mobs
        .iter()
        .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
        .collect();
    for id in ids {
        let entity = game.entity(lp, id).unwrap();
        assert!(game.entity_discard(lp, entity));
    }
    game.native_removals_flush(lp);
}
