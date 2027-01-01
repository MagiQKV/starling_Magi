use mod_api::{EnderPearlTeleportEvent, EntityTeleportEvent, Flow, Hooks, ModEntry, ServerHost};
use std::sync::{
    Mutex,
    atomic::{AtomicU8, Ordering},
};
use sunrise_core::random::RandomSource;
use sunrise_gameplay::game::native_entity_refs::tests::with_resident_game;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::creatures::{
    Arc, Hit, Mob, Projectile, ProjectileKind, Species, Vec3, Who,
};
use sunrise_sim::mobs::MobSyncedWork;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;

fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

pub(crate) struct PearlProbe {
    pub mode: Arc<AtomicU8>,
    pub(crate) owners: Arc<Mutex<Vec<u32>>>,
    pub(crate) command_teleports: Arc<Mutex<Vec<u32>>>,
}
#[mod_api::__subscriptions]
impl Hooks for PearlProbe {
    fn entity_teleport(&self, _: &mut dyn ServerHost, event: &mut EntityTeleportEvent<'_>) {
        self.command_teleports.lock().unwrap().push(event.entity);
    }

    fn ender_pearl_teleport(
        &self,
        host: &mut dyn ServerHost,
        event: &mut EnderPearlTeleportEvent<'_>,
    ) -> Flow {
        self.owners.lock().unwrap().push(event.owner.id().get());
        assert_eq!(event.owner.position(host), Some(event.from));
        assert_eq!(
            event.damage, 0.0,
            "non-player owners take no vanilla fall damage"
        );
        match self.mode.load(Ordering::SeqCst) {
            0 => Flow::Cancel,
            1 => {
                *event.target = [12.0, 80.0, -4.0];
                Flow::Continue
            }
            2 => {
                assert!(event.owner.teleport_to(host, [3.0, 70.0, 3.0], None));
                *event.target = [12.0, 80.0, -4.0];
                Flow::Continue
            }
            3 => {
                assert!(event.owner.discard(host));
                Flow::Continue
            }
            _ => unreachable!(),
        }
    }
}

pub(crate) struct PlayerPearlProbe(pub(crate) Arc<AtomicU8>);
#[mod_api::__subscriptions]
impl Hooks for PlayerPearlProbe {
    fn ender_pearl_teleport(
        &self,
        host: &mut dyn ServerHost,
        event: &mut EnderPearlTeleportEvent<'_>,
    ) -> Flow {
        assert_eq!(
            host.players()
                .acting_player()
                .unwrap()
                .body(&*host)
                .unwrap()
                .entity(),
            event.owner
        );
        assert_eq!(event.damage, 5.0);
        // What the pearl hit: the block and its face, no entity.
        assert_eq!(event.hit_entity, None);
        assert_eq!(
            (event.hit_block, event.hit_face, event.hit_at),
            ([6, 75, 6], [0, 1, 0], [6.0, 75.0, 6.0])
        );
        match self.0.load(Ordering::SeqCst) {
            0 => return Flow::Cancel,
            2 => assert!(event.owner.teleport_to(host, [3.0, 70.0, 3.0], None)),
            _ => {}
        }
        *event.target = [12.0, 80.0, -4.0];
        event.damage = 0.0;
        Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn player_pearl_keeps_acting_context_cancellation_and_mutable_damage() {
    run_player_pearl_keeps_acting_context_cancellation_and_mutable_damage();
}

pub(crate) use crate::game::server_side::creatures_server::mob_pearl_hook_tests::run_player_pearl_keeps_acting_context_cancellation_and_mutable_damage;

#[test]
#[ignore = "daily"]
fn mob_pearls_use_the_hook_and_recheck_listener_writes_without_player_side_effects() {
    run_mob_pearls_use_the_hook_and_recheck_listener_writes_without_player_side_effects();
}

pub(crate) fn run_mob_pearls_use_the_hook_and_recheck_listener_writes_without_player_side_effects()
{
    let mode = Arc::new(AtomicU8::new(0));
    let owners = Arc::new(Mutex::new(Vec::new()));
    let command_teleports = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "mob-pearl-proof",
        Box::new(PearlProbe {
            mode: Arc::clone(&mode),
            owners: Arc::clone(&owners),
            command_teleports: Arc::clone(&command_teleports),
        }),
    )]
    .into();
    mod_api::testing::engine_platform::with_mods(mods, || {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                for action in 0..4 {
                    mode.store(action, Ordering::SeqCst);
                    let id = 40 + u32::from(action);
                    let from = Vec3::new(0.0, 65.0, 0.0);
                    let ty = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                    let mut mob = Mob::new(ty, 37.0);
                    let mut old = mob.server_old();
                    old.yaw = -10.0;
                    old.pitch = 20.0;
                    mob.set_server_old(old);
                    let mut base = EntityBase::new(
                        mod_api::EntityId::new(id).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, id as i32],
                        from,
                        DEFAULT_MAX_AIR,
                    );
                    base.yaw = 37.0;
                    base.pitch = -12.0;
                    base.fall_distance = 9.0;
                    base.velocity = Vec3::new(0.5, -0.25, 0.75);
                    let synced = MobSyncedWork::for_mob(&mob, None);
                    let health = synced.health();
                    game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced);
                    let pearl = Projectile::new(
                        ProjectileKind::EnderPearl,
                        Vec3::new(6.0, 75.0, 6.0),
                        Some(Who::Mob(id)),
                    );
                    let (pearl_key, _) = game
                        .add_projectile(
                            lp,
                            pearl.clone(),
                            Vec3::ZERO,
                            sunrise_sim::save::Constructed::from_random(
                                sunrise_core::random::EntityRandom::own(
                                    sunrise_core::random::LegacyRandom::new(i64::from(action)),
                                ),
                            ),
                        )
                        .unwrap();
                    let pearl_at = lp.common.lv.store.base(pearl_key).unwrap().position();
                    let mut expected_random = lp.common.lv.world.random.get().clone();
                    game.projectile_hit(
                        lp,
                        pearl_key,
                        &pearl,
                        Hit::Block {
                            pos: [6, 75, 6],
                            at: pearl_at,
                            face: [0; 3],
                        },
                    )
                    .unwrap();
                    assert_eq!(
                        lp.common.lv.world.random.get_mut().next_long(),
                        expected_random.next_long(),
                        "mob pearl handling makes no player endermite draw"
                    );
                    let mob_key = entity_key(lp, id).filter(|&key| {
                        lp.common.lv.bodies.mobs.get(key).is_some()
                            && lp
                                .common
                                .lv
                                .store
                                .base(key)
                                .is_some_and(|b| !b.is_removed())
                    });
                    let mob = mob_key.and_then(|key| {
                        Some((
                            lp.common.lv.store.base(key)?,
                            lp.common.lv.bodies.mobs.get(key)?,
                        ))
                    });
                    match action {
                        0 => {
                            let (base, _) = mob.unwrap();
                            assert_eq!(base.position(), from);
                            assert_eq!(base.fall_distance, 9.0);
                        }
                        1 => {
                            let (base, m) = mob.unwrap();
                            assert_eq!(base.position(), Vec3::new(12.0, 80.0, -4.0));
                            assert_eq!(base.velocity, Vec3::ZERO);
                            assert_eq!(base.fall_distance, 0.0);
                            assert_eq!((base.yaw, base.pitch), (37.0, -12.0));
                            let old = m.server_old();
                            assert_eq!((old.yaw, old.pitch), (37.0, -12.0));
                            assert_eq!(
                                sunrise_sim::mobs::mob_synced_ref(
                                    &lp.common.lv.store,
                                    mob_key.unwrap()
                                )
                                .unwrap()
                                .health(),
                                health
                            );
                        }
                        2 => assert_eq!(mob.unwrap().0.position(), Vec3::new(3.0, 70.0, 3.0)),
                        3 => assert!(mob.is_none()),
                        _ => unreachable!(),
                    }
                    assert!(
                        !lp.common
                            .lv
                            .bodies
                            .mobs
                            .iter()
                            .any(|(_, m)| m.species() == Species::Endermite)
                    );
                    assert_eq!(
                        *command_teleports.lock().unwrap(),
                        if action < 2 { vec![] } else { vec![42] },
                        "only the listener's explicit teleport emits the command notification"
                    );
                }
                assert_eq!(*owners.lock().unwrap(), [40, 41, 42, 43]);
            });
        })
    });
}
