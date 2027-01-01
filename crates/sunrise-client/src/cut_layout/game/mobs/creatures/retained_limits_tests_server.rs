use crate::game::creatures::retained_limits_tests::OTHER_GUEST;
use crate::game::creatures::retained_limits_tests::ObserveMovement;
use crate::game::creatures::retained_limits_tests::PanicInMovement;
use crate::game::creatures::retained_limits_tests::TARGET_GUEST;
use crate::game::creatures::retained_limits_tests::ZOMBIE;
use mod_api::__private::{HookPanicReport, take_hook_panics};
use mod_api::EntityId;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use sunrise_core::geometry::Vec3;
use sunrise_level::chunk::Chunk;
use sunrise_sim::{
    mobs::{Mob, Who},
    motion::PlayerMotion,
    store::{
        base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    },
};
use {
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
    sunrise_gameplay::game::native_guest_turn_tests::with_guests,
};

#[test]
#[ignore = "daily"]
fn same_mob_guest_attack_survives_movement_panic() {
    if run_fresh_cases(
        "cut_layout::game::server_side::creatures_server::retained_limits_tests::same_mob_guest_attack_survives_movement_panic",
        "SUNRISE_SAME_MOB_GUEST_ATTACK_CASE",
        &["movement-panic"],
    ) {
        return;
    }

    crate::entry::install_client_hooks();
    let faulty_calls = Arc::new(AtomicUsize::new(0));
    let healthy_calls = Arc::new(AtomicUsize::new(0));
    mod_platform::testing::with_mods(
        vec![
            mod_api::ModEntry::new("same-mob", Box::new(PanicInMovement(faulty_calls.clone()))),
            mod_api::ModEntry::new(
                "same-mob-observer",
                Box::new(ObserveMovement(healthy_calls.clone())),
            ),
        ]
        .into(),
        || {
            with_guests(|game| {
                game.with_turn(|game, lp| {
                game.server.session.install_fixture_root(PathBuf::from(std::env::var_os("SUNRISE_HOME").unwrap())
                    .join("same-mob-guest-attack"));
                game.options.dedicated = Some(Vec::new());
                game.load_server_loot();
                game.level_data.health_rules.difficulty = sunrise_world::food::Difficulty::Normal;
                game.level_data.game_time = 1000;
                lp.common.lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                for x in 0..16 {
                    for z in 0..16 {
                        lp.common.lv.world.set(x, 79, z, stone).unwrap();
                    }
                }

                let far = Vec3::new(12.0, 80.0, 12.0);
                lp.common.pl.player.set_live(PlayerMotion::new(game.motion, far));
                let host = game.server.lan.as_mut().unwrap();
                for (conn, position) in [
                    (TARGET_GUEST, [1.5, 80.0, 0.5]),
                    (OTHER_GUEST, far.components()),
                ] {
                    let key = host
                        .hub
                        .update_guest(conn, |guest| {
                            guest.loaded = true;
                            guest.load_timeout = 0;
                            guest.player
                        })
                        .unwrap();
                    game.server
                        .players
                        .get_mut(key)
                        .unwrap()
                        .body_parts()
                        .body
                        .set_position(position);
                }
                let kind = game
                    .common
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mut mob = Mob::new(kind, 0.0);
                mob.ai.speed = 0.2;
                mob.ai.target = Some(Who::Player);
                let mut base = EntityBase::new(
                    EntityId::new(ZOMBIE).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, ZOMBIE as i32],
                    Vec3::new(1.0, 80.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                base.flags.set(BaseFlags::ON_GROUND, true);
                let zombie = game.admit_new_mob(lp, base, ColdBase::new(), mob);
                // Who::Player names the selected player, so bind it to the nearby guest.
                let selected = game.server.lan.as_ref().unwrap().hub.conn_incarnation(TARGET_GUEST);
                lp.common.lv.bodies.ensure_living_mut(zombie).selected = selected;

                let health = |game: &sunrise_gameplay::game::ServerGame<'_>, lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                    let hub = &game.server.lan.as_ref().unwrap().hub;
                    let guest_health = |conn| {
                        let key = hub.guest(conn).unwrap().player;
                        game.server.players.get(key).unwrap().body_view().body.health()
                    };
                    (
                        lp.common.pl.player.as_ref().unwrap().health.health(),
                        guest_health(TARGET_GUEST),
                        guest_health(OTHER_GUEST),
                    )
                };
                let (host_before, target_before, other_before) = health(game, lp);
                game.tick_creature_entities(lp).unwrap();
                let after = health(game, lp);
                assert!(
                    after.1 < target_before,
                    "the zombie must damage its guest in the same tick"
                );
                assert_eq!(after.0, host_before, "the host was not targeted");
                assert_eq!(after.2, other_before, "the other guest was not targeted");
                assert_eq!(faulty_calls.load(Ordering::SeqCst), 1);
                assert_eq!(
                    take_hook_panics(),
                    [HookPanicReport {
                        mod_id: "same-mob",
                        hook: "living_speed"
                    }],
                );
                let healthy_after_first = healthy_calls.load(Ordering::SeqCst);
                assert!(healthy_after_first > 0, "the other listener still runs");

                // Keep the zombie's grounded speed path active. Move the guest beyond
                // melee range without unloading the chunk and clear the hurt cooldown,
                // so unchanged health cannot be explained by invulnerability.
                let mut base = *lp.common.lv.store.base(zombie).unwrap();
                base.flags.set(BaseFlags::ON_GROUND, true);
                game.commit_base(lp, zombie, &base);
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(TARGET_GUEST)
                    .unwrap()
                    .player;
                let mut body = game.server.players.get_mut(key).unwrap().body_parts();
                body.body.set_position(far.components());
                body.body.motion_mut().unwrap().health.invulnerable_time = 0;
                game.tick_creature_entities(lp).unwrap();
                assert!(healthy_calls.load(Ordering::SeqCst) > healthy_after_first);
                assert_eq!(faulty_calls.load(Ordering::SeqCst), 1);
                assert!(take_hook_panics().is_empty());
                assert_eq!(health(game, lp), after, "the guest attack must not replay");
            });
            });
        },
    );
}
