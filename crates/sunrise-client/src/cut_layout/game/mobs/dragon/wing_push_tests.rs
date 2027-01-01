//! Wing contacts exercise the real Game damage/equipment and velocity continuation.
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_items::items::ItemStack;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::entity_store::SyncBits;

#[test]
#[ignore = "daily"]
fn wing_contacts_restore_motion_and_sync_only_when_hurt_is_refused() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            lp.common.pl.creative = false;
            let initial = Vec3::new(0.25, -0.125, 0.75);
            let push = Vec3::new(0.5, f64::from(0.2_f32), -0.25);
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(g.motion, Vec3::new(30.0, 64.0, 0.5)));
            lp.common.pl.player.as_mut().unwrap().velocity = initial;
            lp.common.pl.armor[1] = Some(ItemStack::new("minecraft:leather_chestplate", 1));
            g.dragon_wing_knock_back(lp, push, false);
            let p = lp.common.pl.player.as_ref().unwrap();
            assert_eq!(p.health.health(), 15.0);
            assert_eq!(p.velocity, initial.add_vector(push));
            assert!(p.health.sync_velocity_pending());
            assert_eq!(lp.common.pl.armor[1].as_ref().unwrap().damage, 1);

            // A same-strength hit in the cooldown cannot push or wear armor again.
            lp.common
                .pl
                .player
                .as_mut()
                .unwrap()
                .health
                .ack_sync(SyncBits::VELOCITY);
            g.dragon_wing_knock_back(lp, push, false);
            let p = lp.common.pl.player.as_ref().unwrap();
            assert_eq!(p.health.health(), 15.0);
            assert_eq!(p.velocity, initial.add_vector(push));
            assert!(!p.health.sync_velocity_pending());
            assert_eq!(lp.common.pl.armor[1].as_ref().unwrap().damage, 1);

            // Sitting contacts must restore even a pre-existing sync marker.
            lp.common
                .pl
                .player
                .as_mut()
                .unwrap()
                .health
                .request_sync(SyncBits::VELOCITY);
            g.dragon_wing_knock_back(lp, push, true);
            let p = lp.common.pl.player.as_ref().unwrap();
            assert_eq!(p.health.health(), 15.0);
            assert_eq!(p.velocity, initial.add_vector(push));
            assert!(p.health.sync_velocity_pending());
            assert_eq!(lp.common.pl.armor[1].as_ref().unwrap().damage, 1);

            // Outside the cooldown an accepted contact carries another push.
            for _ in 0..10 {
                lp.common.pl.player.as_mut().unwrap().health.advance_clock();
                g.level_data.game_time += 1;
            }
            lp.common
                .pl
                .player
                .as_mut()
                .unwrap()
                .health
                .ack_sync(SyncBits::VELOCITY);
            g.dragon_wing_knock_back(lp, push, false);
            let p = lp.common.pl.player.as_ref().unwrap();
            assert_eq!(p.health.health(), 10.0);
            assert_eq!(p.velocity, initial.add_vector(push).add_vector(push));
            assert!(p.health.sync_velocity_pending());
            assert_eq!(lp.common.pl.armor[1].as_ref().unwrap().damage, 2);

            // Creative refusal must stand alone, not be masked by hit cooldown.
            for _ in 0..10 {
                lp.common.pl.player.as_mut().unwrap().health.advance_clock();
                g.level_data.game_time += 1;
            }
            lp.common.pl.creative = true;
            lp.common
                .pl
                .player
                .as_mut()
                .unwrap()
                .health
                .ack_sync(SyncBits::VELOCITY);
            g.dragon_wing_knock_back(lp, push, false);
            let p = lp.common.pl.player.as_ref().unwrap();
            assert_eq!(p.health.health(), 10.0);
            assert_eq!(p.velocity, initial.add_vector(push).add_vector(push));
            assert!(!p.health.sync_velocity_pending());
            assert_eq!(lp.common.pl.armor[1].as_ref().unwrap().damage, 2);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_shield_faces_the_dragons_origin_not_the_wing_push() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            lp.common.pl.creative = false;
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(g.motion, Vec3::ZERO));
            lp.common.pl.armor[1] = Some(ItemStack::new("minecraft:leather_chestplate", 1));
            lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:shield", 1));
            lp.common.pl.selected = 0;
            lp.common.pl.using = Some((0, 20));
            lp.common.pl.yaw = 0.0;
            let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                Vec3::new(0.0, 0.0, 4.0),
                0.0,
                sunrise_core::random::EntityRandom::own(sunrise_core::random::LegacyRandom::new(1)),
            );
            dragon.id = 900;
            g.replace_resident_dragon(lp, dragon);
            assert!(
                g.player_blocking(lp, Some([0.0, 0.0, 4.0]), "minecraft:mob_attack", false)
                    .is_some()
            );
            // The source is ahead, although the deliberately independent push points sideways.
            g.dragon_wing_knock_back(lp, Vec3::new(0.5, 0.2, 0.0), false);
            let p = lp.common.pl.player.as_ref().unwrap();
            assert_eq!(p.health.health(), 20.0);
            assert_eq!(p.velocity, Vec3::ZERO);
            assert!(!p.health.sync_velocity_pending());
            assert_eq!(lp.common.pl.armor[1].as_ref().unwrap().damage, 0);
            // Items.SHIELD uses ItemDamageFunction(3, 1, 1): floor(1 + 5).
            assert_eq!(lp.common.pl.inventory[0].as_ref().unwrap().damage, 6);
        });
    });
}
