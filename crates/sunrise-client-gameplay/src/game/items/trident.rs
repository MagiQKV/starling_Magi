#[cfg(test)]
pub(in crate::game) mod tests {
    use crate::game::client_side::replicas::LivePose;
    use crate::game::client_side::trident_client::{ReturnOwner, remote_tick};
    use sunrise_core::{
        geometry::{Aabb, Vec3},
        position::BlockPos,
    };
    use sunrise_sim::entities::arrows::{ArrowEvent, ArrowParticle, ArrowScene};
    use sunrise_sim::thrown_trident::ThrownTrident;
    use sunrise_sim::{mobs::Who, projectiles::ProjectileWorld};

    struct Air;
    impl ProjectileWorld for Air {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &[]
        }
    }

    #[test]
    #[ignore = "daily"]
    fn remote_trident_waits_for_a_non_self_move_to_leave_its_block() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let rain = |_: BlockPos| false;
                let scene = game.client_arrow_scene(lp, &rain);
                let mut trident = ThrownTrident::remote(Vec3::new(0.5, 100.0, 0.5), 0.0, 0.0);
                trident.in_ground = true;
                let (mut position, mut velocity) =
                    (Vec3::new(0.5, 100.0, 0.5), Vec3::new(1.0, -2.0, 3.0));
                let mut pose = LivePose::new(position, 0.0, 0.0);
                let mut events = Vec::new();
                let discarded = remote_tick(
                    &mut trident,
                    &mut pose,
                    (&mut position, &mut velocity),
                    &scene,
                    &Air,
                    None,
                    &mut events,
                );
                assert!(!discarded);
                assert!(trident.in_ground);
                assert_eq!(velocity, Vec3::new(1.0, -2.0, 3.0));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn remote_critical_trident_emits_crit_trail_while_flying_and_on_impact_tick() {
        struct Wall;
        impl ProjectileWorld for Wall {
            fn clip(&self, from: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
                Some((from, [0, 100, 0], [0, 1, 0]))
            }
            fn in_water(&self, _: Aabb) -> bool {
                false
            }
            fn targets(&self) -> &[(Who, Aabb)] {
                &[]
            }
        }

        fn crit_trail(original: Vec3, movement: Vec3) -> Vec<(Vec3, ArrowEvent)> {
            (0..4)
                .map(|i| {
                    let f = f64::from(i) / 4.0;
                    let at = Vec3::new(
                        original.x + movement.x * f,
                        original.y + movement.y * f,
                        original.z + movement.z * f,
                    );
                    let away = Vec3::new(-movement.x, -movement.y + 0.2, -movement.z);
                    let crit = ArrowEvent::Particle {
                        kind: ArrowParticle::Crit,
                        position: at,
                        velocity: away,
                    };
                    (original, crit)
                })
                .collect()
        }

        struct Flight {
            trident: ThrownTrident,
            pose: LivePose,
            position: Vec3,
            velocity: Vec3,
        }
        impl Flight {
            fn tick(
                &mut self,
                scene: &ArrowScene<'_, '_>,
                world: &impl ProjectileWorld,
                owner: Option<ReturnOwner>,
            ) -> Vec<(Vec3, ArrowEvent)> {
                let mut events = Vec::new();
                let discarded = remote_tick(
                    &mut self.trident,
                    &mut self.pose,
                    (&mut self.position, &mut self.velocity),
                    scene,
                    world,
                    owner,
                    &mut events,
                );
                assert!(!discarded);
                events
            }
        }

        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let rain = |_: BlockPos| false;
                let scene = game.client_arrow_scene(lp, &rain);
                let start = Vec3::new(1.0, 100.0, 2.0);
                let mut trident = ThrownTrident::remote(start, 0.0, 0.0);
                trident.critical = true;
                let mut flying = Flight {
                    trident,
                    pose: LivePose::new(start, 0.0, 0.0),
                    position: start,
                    velocity: Vec3::new(0.4, 0.2, -0.4),
                };
                assert_eq!(
                    flying.tick(&scene, &Air, None),
                    crit_trail(start, Vec3::new(0.4, 0.2, -0.4))
                );

                // Impact tick emits crit before clearing the flag; next in-ground tick emits nothing.
                let impact = flying.tick(&scene, &Wall, None);
                assert_eq!(impact.len(), 4);
                assert!(impact.iter().all(|(_, event)| matches!(
                    event,
                    ArrowEvent::Particle {
                        kind: ArrowParticle::Crit,
                        ..
                    }
                )));
                assert!(!flying.trident.critical);
                assert!(flying.trident.in_ground);
                assert!(flying.tick(&scene, &Air, None).is_empty());

                // Stuck in-ground with crit still set emits nothing; Loyalty return (no_physics) emits crit.
                flying.trident.critical = true;
                assert!(flying.tick(&scene, &Air, None).is_empty());
                flying.trident.loyalty = 1;
                flying.trident.dealt_damage = true;
                let owner = ReturnOwner {
                    eye: Vec3::new(10.0, 102.0, 2.0),
                    alive: true,
                    is_player: true,
                    width: 0.6,
                };
                assert_eq!(flying.tick(&scene, &Air, Some(owner)).len(), 4);
            });
        });
    }
}
