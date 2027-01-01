use crate::game::creatures::mob_pearl_hook_tests::PlayerPearlProbe;
use mod_api::ModEntry;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use sunrise_core::geometry::Vec3;
use sunrise_core::random::RandomSource;
use sunrise_sim::mobs::Who;
use sunrise_sim::projectiles::Hit;
use sunrise_sim::projectiles::Projectile;
use sunrise_sim::projectiles::ProjectileKind;

pub(crate) fn run_player_pearl_keeps_acting_context_cancellation_and_mutable_damage() {
    use sunrise_sim::motion::PlayerMotion;
    let mode = Arc::new(AtomicU8::new(0));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "player-pearl-proof",
        Box::new(PlayerPearlProbe(Arc::clone(&mode))),
    )]
    .into();
    mod_api::testing::engine_platform::with_mods(mods, || {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                let from = Vec3::new(0.0, 65.0, 0.0);
                sunrise_gameplay::game::native_guest_turn_tests::give_admitted_guest_body(
                    game,
                    lp,
                    12,
                    PlayerMotion::new(game.motion, from),
                    false,
                );
                game.as_player(lp, 12, |game, lp| {
                    lp.pl.permission = 4;
                    game.ui.difficulty = 0;
                    let pearl = Projectile::new(
                        ProjectileKind::EnderPearl,
                        Vec3::new(6.0, 75.0, 6.0),
                        Some(Who::Player),
                    );
                    let (pearl_key, _) = game
                        .add_projectile(
                            lp,
                            pearl.clone(),
                            Vec3::ZERO,
                            sunrise_sim::save::Constructed::from_random(
                                sunrise_core::random::EntityRandom::own(
                                    sunrise_core::random::LegacyRandom::new(0),
                                ),
                            ),
                        )
                        .unwrap();
                    let pearl_at = lp.common.lv.store.base(pearl_key).unwrap().position();
                    let hit = || Hit::Block {
                        pos: [6, 75, 6],
                        at: pearl_at,
                        face: [0, 1, 0],
                    };
                    let mut expected_random = lp.common.lv.world.random.get().clone();
                    let health = lp.common.pl.player.as_ref().unwrap().health.health();
                    game.projectile_hit(lp, pearl_key, &pearl, hit()).unwrap();
                    assert_eq!(lp.common.pl.player.as_ref().unwrap().position, from);
                    assert_eq!(
                        lp.common.pl.player.as_ref().unwrap().health.health(),
                        health
                    );
                    assert_eq!(
                        lp.common.lv.world.random.get_mut().next_long(),
                        expected_random.next_long()
                    );
                    mode.store(1, Ordering::SeqCst);
                    expected_random = lp.common.lv.world.random.get().clone();
                    expected_random.next_float();
                    game.projectile_hit(lp, pearl_key, &pearl, hit()).unwrap();
                    let player = lp.common.pl.player.as_ref().unwrap();
                    assert_eq!(player.position, Vec3::new(12.0, 80.0, -4.0));
                    assert_eq!(
                        player.health.health(),
                        health,
                        "listener suppressed player fall damage"
                    );
                    assert_eq!(player.fall_distance, 0.0);
                    assert_eq!(
                        lp.common.lv.world.random.get_mut().next_long(),
                        expected_random.next_long()
                    );
                    mode.store(2, Ordering::SeqCst);
                    expected_random = lp.common.lv.world.random.get().clone();
                    game.projectile_hit(lp, pearl_key, &pearl, hit()).unwrap();
                    let player = lp.common.pl.player.as_ref().unwrap();
                    assert_eq!(
                        player.position,
                        Vec3::new(3.0, 70.0, 3.0),
                        "a listener's direct move is not overwritten by the pearl target"
                    );
                    assert_eq!(player.health.health(), health);
                    assert_eq!(
                        lp.common.lv.world.random.get_mut().next_long(),
                        expected_random.next_long(),
                        "a stale player move makes no endermite draw"
                    );
                })
                .expect("guest 12 takes a turn");
            });
        })
    });
}
