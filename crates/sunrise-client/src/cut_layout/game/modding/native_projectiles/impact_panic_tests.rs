use mod_api::{Flow, Hooks, HostTransaction, ProjectileImpactEvent, ServerHost};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::transactions::TransactionsGameExt;
use sunrise_level::chunk::Chunk;
use sunrise_sim::projectiles::Projectile;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
    key::EntityKey,
};

struct PanicAfterAdmission {
    admitted: Arc<AtomicBool>,
    panicked: Arc<AtomicBool>,
}
#[mod_api::__subscriptions]
impl Hooks for PanicAfterAdmission {
    fn projectile_impact(
        &self,
        host: &mut dyn ServerHost,
        event: &mut ProjectileImpactEvent<'_>,
    ) -> Flow {
        assert!(host.entity(event.projectile).is_some());
        self.admitted.store(true, Ordering::SeqCst);
        Flow::Continue
    }
    fn vanilla_game_event(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::VanillaGameEventEvent<'_>,
    ) -> Flow {
        if event.event == "minecraft:projectile_shoot" {
            assert!(self.admitted.load(Ordering::SeqCst));
            // Hook dispatch now contains the panic. The callback's own transaction
            // still has to abort its tentative spawn before dispatch resumes.
            let _ = host.transaction::<(), ()>(|host, _| {
                let level = host.level(event.dimension).unwrap();
                let spawned = level.summon(
                    host,
                    "minecraft:snowball",
                    [9.5, 70.0, 0.5],
                    Default::default(),
                );
                assert!(
                    spawned.unwrap().is_some(),
                    "the tentative spawn must exist to roll back"
                );
                self.panicked.store(true, Ordering::SeqCst);
                panic!("listener panicked after impact admission");
            });
        }
        Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn shoot_listener_panic_after_admission_preserves_owned_rows() {
    const CASE: &str = "SUNRISE_PROJECTILE_IMPACT_PANIC_CASE";
    if sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases(
        "cut_layout::game::server_side::native_projectiles::impact_panic_tests::shoot_listener_panic_after_admission_preserves_owned_rows",
        CASE,
        &["overworld", "nether"],
    ) {
        return;
    }
    {
        let dimension = match std::env::var(CASE).as_deref() {
            Ok("nether") => sunrise_gameplay_common::game::Dim::Nether,
            _ => sunrise_gameplay_common::game::Dim::Overworld,
        };
        let admitted = Arc::new(AtomicBool::new(false));
        let panicked = Arc::new(AtomicBool::new(false));
        let mods = vec![mod_api::ModEntry::new(
            "panic-after-admission",
            Box::new(PanicAfterAdmission {
                admitted: admitted.clone(),
                panicked: panicked.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    game.set_root_dim(lp, dimension).unwrap();
                    game.options.dedicated = Some(Vec::new());
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                    let stone = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap();
                    lp.common.lv.world.set(2, 64, 0, stone).unwrap();
                    let identities = |lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                        lp.common
                            .lv
                            .bodies
                            .projectiles
                            .iter()
                            .map(|(key, _)| (lp.common.lv.store.base(key).unwrap().id, key))
                            .collect::<Vec<_>>()
                    };
                    for i in 0..3 {
                        let x = if i == 2 { 5.5 } else { 0.5 };
                        let kind = if i == 2 {
                            // The missing snowball survives and queues its first-shot event.
                            sunrise_sim::projectiles::ProjectileKind::Snowball
                        } else {
                            // Arrows stay alive after impact, so no row is terminal here.
                            sunrise_sim::projectiles::ProjectileKind::Arrow {
                                base_damage: 2.0,
                                critical: false,
                                effect: None,
                            }
                        };
                        admit_projectile(
                            game,
                            lp,
                            71 + i,
                            Projectile::new(kind, Vec3::new(x, 64.5, 0.5), None),
                            Vec3::new(3.0, 0.0, 0.0),
                        );
                    }
                    let before = identities(&*lp);
                    game.tick_projectiles(lp).unwrap();
                    assert_eq!(
                        mod_api::__private::poisoned_listeners(mod_api::HookId::VanillaGameEvent),
                        1
                    );
                    assert!(
                        lp.common
                            .lv
                            .bodies
                            .projectiles
                            .iter()
                            .take(2)
                            .all(|(_, p)| p.stuck)
                    );
                    assert!(admitted.load(Ordering::SeqCst));
                    assert!(
                        panicked.load(Ordering::SeqCst),
                        "did not reach the post-admission listener"
                    );
                    assert!(!game.has_open_transaction());
                    // The contained panic cannot retire a live owner or publish the aborted spawn.
                    assert_eq!(
                        identities(&*lp),
                        before,
                        "panic changed survivor identity or order"
                    );
                });
            });
        });
    }
}

fn admit_projectile(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    shot: Projectile,
    velocity: Vec3,
) -> EntityKey {
    let kind = mod_api::__private::resolved_entity_type_key(shot.entity_type()).unwrap();
    let position = shot.previous;
    let mut base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        position,
        DEFAULT_MAX_AIR,
    );
    base.velocity = velocity;
    let bounds = shot.bounds_at(position);
    sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        FamilyBody::for_kind(kind),
        &[],
        true,
        move |bodies, key| {
            bodies.projectiles.insert(key, shot);
        },
    )
    .unwrap()
}
