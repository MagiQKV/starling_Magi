use crate::game::server_side::vehicle_removal_tests::finish_death_on_next_tick;
use crate::game::server_side::vehicle_removal_tests::push_pig;
use crate::game::server_side::vehicle_removal_tests::with_removal_test_hooks;
use mod_api::{Flow, Hooks, ServerHost};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use sunrise_gameplay_common::game::commands_common::Target;

#[test]
#[ignore = "daily"]
fn wind_charged_mob_removal_cannot_reenter_through_its_own_burst() {
    #[derive(Default)]
    struct Events {
        bursts: AtomicUsize,
        leaves: AtomicUsize,
    }

    struct Reenter(Arc<Events>);
    #[mod_api::__subscriptions]
    impl Hooks for Reenter {
        fn explosion_start(
            &self,
            host: &mut dyn ServerHost,
            event: &mut mod_api::ExplosionStartEvent<'_>,
        ) -> Flow {
            if let Some(source) = event
                .explosion
                .source
                .filter(|source| source.id().get() == 71)
                && self.0.bursts.fetch_add(1, Ordering::Relaxed) == 0
            {
                // Only try once so an unguarded removal is a bounded failure.
                assert!(
                    !source.remove(host, mod_api::RemovalReason::Killed),
                    "the burst cannot remove its own source again"
                );
            }
            Flow::Continue
        }

        fn entity_leave_level(
            &self,
            host: mod_api::HostSide<'_>,
            event: &mut mod_api::EntityLeaveLevelEvent<'_>,
        ) {
            let mod_api::HostSide::Server(host) = host else {
                return;
            };
            if event.entity == 71 {
                assert!(host.entity(71).is_none());
                self.0.leaves.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    let events = Arc::new(Events::default());
    with_removal_test_hooks(Reenter(events.clone()), |game| {
        game.with_turn(|game, lp| {
            push_pig(game, lp, 71);
            push_pig(game, lp, 72);
            game.mob_object_mut(lp, 71).unwrap().extra.effects.push(
                sunrise_sim::mobs::StoredEffect::new("minecraft:wind_charged", 600, 0),
            );
            game.native_joins_flush(lp, false, 0);
            assert!(game.try_mount_mob(lp, 72, 71));

            game.start_audio_capture();
            finish_death_on_next_tick(game, lp, 71);
            game.native_leaves_flush(lp);

            assert!(game.entity(lp, 71).is_none());
            assert_eq!(game.native_vehicle_id(lp, Target::Mob(72)), None);
            assert_eq!(events.bursts.load(Ordering::Relaxed), 1);
            assert_eq!(events.leaves.load(Ordering::Relaxed), 1);
            assert_eq!(
                game.server
                    .pending_sounds
                    .iter()
                    .filter(|s| s.event == "minecraft:entity.breeze.wind_burst")
                    .count(),
                1
            );
            game.stop_audio_capture();
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt2 as _;
