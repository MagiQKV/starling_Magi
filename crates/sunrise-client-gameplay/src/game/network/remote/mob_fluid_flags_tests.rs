use super::previous_tests::{add_entity, move_to};
use crate::game::client_side::native_client_session::tests::logged_client;
use crate::game::client_side::native_entity_refs::tests::with_client_game;
use crate::game::{ClientGame, ClientTurn};
use sunrise_core::geometry::Vec3;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::{MobEvent, living::Fluids};
use sunrise_sim::store::{base::BaseFlags, key::EntityKey};

fn with_mobs(test: impl FnOnce(&mut ClientGame<'_>, &mut ClientTurn)) {
    mod_platform::testing::with_mods(Default::default(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                game.client
                    .streaming
                    .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                test(game, lp);
            })
        });
    });
}

fn wet() -> Fluids {
    Fluids {
        in_water: true,
        ..Fluids::default()
    }
}

fn has_flag(game: &ClientGame<'_>, key: EntityKey, flag: BaseFlags) -> bool {
    game.replica_base(key).unwrap().flags.contains(flag)
}

fn set_velocity(game: &mut ClientGame<'_>, key: EntityKey, velocity: Vec3) {
    let mut edit = game.client.replica_store.edit();
    if let Some((mut live, _)) = edit.turn_view(key) {
        live.set_velocity(velocity);
    }
    edit.commit();
}

fn is_splash(events: &[MobEvent]) -> bool {
    !events.is_empty()
        && events
            .iter()
            .all(|event| matches!(event, MobEvent::ParticleAt { .. }))
}

/// A displayed mob's water contact lands in its replica's `IN_WATER` flag, and the entry splash is drawn once and not on the mob's first tick.
#[test]
#[ignore = "daily"]
fn a_displayed_mob_entering_water_sets_its_replica_flag_and_splashes_once() {
    with_mobs(|game, lp| {
        let key = add_entity(game, lp, 601, "minecraft:zombie");
        let first = add_entity(game, lp, 602, "minecraft:zombie");
        for key in [key, first] {
            set_velocity(game, key, Vec3::new(0.0, -0.5, 0.0));
        }
        let mut fx = Vec::new();
        game.client_mob_fluid_step(lp, first, Some(wet()), None, None, &mut fx);
        assert!(
            has_flag(game, first, BaseFlags::IN_WATER),
            "the flag is written on the first tick"
        );
        assert!(fx.is_empty(), "the first tick draws no splash");
        game.client_mob_fluid_step(lp, key, Some(Fluids::default()), None, None, &mut fx);
        assert!(!has_flag(game, key, BaseFlags::IN_WATER));
        assert!(fx.is_empty());
        assert!(!lp.common.lv.bodies.mobs.get(key).unwrap().first_tick);
        game.client_mob_fluid_step(lp, key, Some(wet()), None, None, &mut fx);
        assert!(
            has_flag(game, key, BaseFlags::IN_WATER),
            "entering water sets the replica flag"
        );
        assert!(is_splash(&fx), "entering water splashes: {fx:?}");
        fx.clear();
        game.client_mob_fluid_step(lp, key, Some(wet()), None, None, &mut fx);
        assert!(has_flag(game, key, BaseFlags::IN_WATER));
        assert!(fx.is_empty(), "staying in water does not splash again");
        game.client_mob_fluid_step(lp, key, Some(Fluids::default()), None, None, &mut fx);
        assert!(
            !has_flag(game, key, BaseFlags::IN_WATER),
            "leaving water clears the flag"
        );
        let lava = Fluids {
            in_lava: true,
            ..Fluids::default()
        };
        game.client_mob_fluid_step(lp, key, Some(lava), None, None, &mut fx);
        assert!(
            has_flag(game, key, BaseFlags::IN_LAVA),
            "entering lava sets the replica flag"
        );
        assert!(!has_flag(game, key, BaseFlags::IN_WATER));
        game.client_mob_fluid_step(lp, key, Some(Fluids::default()), None, None, &mut fx);
        assert!(
            !has_flag(game, key, BaseFlags::IN_LAVA),
            "leaving lava clears the flag"
        );
    });
}

/// A drowned's swim animation and a nautilus's bubbles follow the replica's `IN_WATER` flag, not a mob-side copy.
#[test]
#[ignore = "daily"]
fn a_displayed_drowned_and_nautilus_read_the_replica_flag() {
    use sunrise_sim::mobs::{nautilus, undead};
    with_mobs(|game, lp| {
        let drowned = add_entity(game, lp, 611, "minecraft:drowned");
        let nautilus = add_entity(game, lp, 612, "minecraft:nautilus");
        set_velocity(game, nautilus, Vec3::new(0.5, 0.0, 0.0));
        let swimming = lp.common.lv.bodies.mobs.get_mut(drowned).unwrap();
        swimming.extra.flag = true;
        let mut fx = Vec::new();
        for wet_now in [true, false] {
            let fluids = if wet_now { wet() } else { Fluids::default() };
            for key in [drowned, nautilus] {
                game.client_mob_fluid_step(lp, key, Some(fluids), None, None, &mut fx);
            }
            fx.clear();
            let base = game.replica_base(drowned).unwrap();
            let m = lp.common.lv.bodies.mobs.get_mut(drowned).unwrap();
            undead::drowned_client_tick(m, &base);
            assert_eq!(m.extra.swim.in_water, wet_now, "drowned, wet {wet_now}");
            let base = game.replica_base(nautilus).unwrap();
            let m = lp.common.lv.bodies.mobs.get_mut(nautilus).unwrap();
            nautilus::client_tick(m, &base, &mut fx);
            let bubbled = fx
                .iter()
                .any(|event| matches!(event, MobEvent::ParticleAt { kind: "bubble", .. }));
            assert_eq!(bubbled, wet_now, "nautilus, wet {wet_now}: {fx:?}");
        }
    });
}

/// A move packet's `on_ground` lands in a mob replica's `ON_GROUND` flag, for a stepped mob and for a snapping shulker, and a later packet clears it.
#[test]
#[ignore = "daily"]
fn a_move_packet_sets_and_clears_a_mob_replicas_ground_flag() {
    use sunrise_gameplay_common::game::remote::movement::MovePacket;
    with_mobs(|game, lp| {
        let stepped = add_entity(game, lp, 631, "minecraft:zombie");
        let shulker = add_entity(game, lp, 632, "minecraft:shulker");
        for (id, key) in [(631, stepped), (632, shulker)] {
            for on_ground in [true, false] {
                game.move_entity_with_old(lp, id, None, None, on_ground, MovePacket::Move, None);
                assert_eq!(
                    has_flag(game, key, BaseFlags::ON_GROUND),
                    on_ground,
                    "mob {id}: a packet with on_ground {on_ground}"
                );
            }
            game.move_entity_with_old(lp, id, None, None, true, MovePacket::Move, None);
            assert!(has_flag(game, key, BaseFlags::ON_GROUND), "mob {id}");
        }
    });
}

/// A driven strider's prediction publishes the lava it enters in the same replica edit as its pose, so `IN_LAVA` is set right after the writeback.
#[test]
#[ignore = "daily"]
fn a_predicted_strider_entering_lava_publishes_its_replica_flag() {
    with_mobs(|game, lp| {
        game.client.remote.as_mut().unwrap().tag_generation = Some(std::sync::Arc::new(
            sunrise_game_data::tags::TagGeneration::bind_with_rows(
                std::iter::empty(),
                &sunrise_game_data::tags::TagSources::default(),
            ),
        ));
        let lava = game
            .pack
            .assets
            .registry
            .default_state("minecraft:lava")
            .unwrap();
        for y in [64, 65] {
            lp.common.lv.world.set(2, y, 2, lava).unwrap();
        }
        let strider = add_entity(game, lp, 641, "minecraft:strider");
        assert!(!has_flag(game, strider, BaseFlags::IN_LAVA));
        game.drive_mount(lp, strider, sunrise_sim::sprint::Keys::default(), 0.0);
        assert!(
            has_flag(game, strider, BaseFlags::IN_LAVA),
            "the driven mount's lava contact reaches the replica base"
        );
    });
}

/// A skipped turn snaps a mob's old pose, but never the driven mount's: `drive_mount` still reads its prior sample.
#[test]
#[ignore = "daily"]
fn a_skipped_turn_keeps_the_driven_mounts_prior_sample() {
    with_mobs(|game, lp| {
        let mount = add_entity(game, lp, 621, "minecraft:horse");
        let other = add_entity(game, lp, 622, "minecraft:zombie");
        for key in [mount, other] {
            move_to(game, key, Vec3::new(9.0, 64.0, 2.5));
        }
        let kept = game.client.replicas.old_living(mount).unwrap();
        game.snap_skipped(lp, mount, Some(mount));
        assert_eq!(game.client.replicas.old_living(mount), Some(kept));
        game.snap_skipped(lp, other, Some(mount));
        let snapped = game.client.replicas.old_living(other).unwrap();
        assert_eq!(snapped.pos, Vec3::new(9.0, 64.0, 2.5));
        game.snap_skipped(lp, mount, None);
        assert_eq!(
            game.client.replicas.old_living(mount).unwrap().pos,
            Vec3::new(9.0, 64.0, 2.5)
        );
    });
}
