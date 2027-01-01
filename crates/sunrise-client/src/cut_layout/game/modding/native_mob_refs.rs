#![cfg(test)]
use mod_api::EntityRef;
use mod_api::LivingRef;
use mod_api::MobRef;
use sunrise_gameplay_common::game::block_props::BlockPropsGameExt2 as _;
use sunrise_sim::mobs::Who;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6 as _;

#[cfg(test)]
pub(crate) mod tests {
    use super::super::native_entity_refs::tests::with_resident_game;
    use super::*;
    use mod_api::{EntityId, Incarnation, WorldEpoch};
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::commands::Target;
    use sunrise_sim::mobs;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };
    use sunrise_sim::{entities::ArmorStand, mobs::Mob};

    pub(crate) fn add_mob(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        name: &str,
    ) -> MobRef {
        let kind = game.res.mob_types().get(name).unwrap().clone();
        let mob = Mob::new(kind, 0.0);
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
        game.mob(lp, game.entity(lp, id).unwrap()).unwrap()
    }

    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn fox_enderman_and_zombified_piglin_take_targets_with_their_side_effects() {
        use sunrise_core::random::{LegacyRandom, RandomSource};
        let mut client_events = Vec::new();
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                for (id, name) in [
                    (12, "minecraft:fox"),
                    (13, "minecraft:enderman"),
                    (14, "minecraft:zombified_piglin"),
                    (15, "minecraft:zombie"),
                ] {
                    let kind = game.res.mob_types().get(name).unwrap().clone();
                    let mob = Mob::new(kind, 0.0);
                    let base = EntityBase::new(
                        EntityId::new(id).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, id as i32],
                        Vec3::ZERO,
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), mob);
                }
                let handle = |game: &sunrise_gameplay::game::ServerGame<'_>,
                              lp: &sunrise_gameplay::game::server_side::ServerTurn,
                              id| {
                    game.mob(lp, game.entity(lp, id).unwrap()).unwrap()
                };
                let (fox, enderman, piglin) = (
                    handle(game, lp, 12),
                    handle(game, lp, 13),
                    handle(game, lp, 14),
                );
                let other = game.living(lp, game.entity(lp, 15).unwrap()).unwrap();
                let state = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                             lp: &sunrise_gameplay::game::server_side::ServerTurn,
                             id| {
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, id).unwrap())
                        .unwrap()
                        .clone()
                };

                // Fox.setTarget: a target leaves defending as it is; clearing ends it.
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(entity_key(lp, 12).unwrap())
                    .unwrap()
                    .extra
                    .ints[0] |= mobs::fox::DEFENDING;
                game.with_mob_synced(lp, entity_key(lp, 12).unwrap(), |w| {
                    mobs::fox::add_trusted_entity(w, [1, 2, 3, 4])
                })
                .unwrap();
                assert!(fox.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(other)
                ));
                assert_eq!(
                    fox.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(other)
                );
                assert!(mobs::fox::flag(&state(game, lp, 12), mobs::fox::DEFENDING));
                assert!(fox.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                assert_eq!(
                    fox.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!mobs::fox::flag(&state(game, lp, 12), mobs::fox::DEFENDING));
                assert!(mobs::fox::trusts(
                    mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, 12).unwrap()).unwrap(),
                    [1, 2, 3, 4]
                ));

                // Enderman target changes also update the synced flags and attack speed.
                let enderman_state = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(entity_key(lp, 13).unwrap())
                    .unwrap();
                enderman_state.extra.flag2 = true;
                game.with_mob_turn(lp, entity_key(lp, 13).unwrap(), |t| {
                    t.base.tick_count = 1234
                })
                .unwrap();
                game.start_audio_capture();
                assert!(enderman.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(other)
                ));
                client_events = std::mem::take(
                    &mut lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(entity_key(lp, 13).unwrap())
                        .unwrap()
                        .outbox,
                );
                game.handle_mob_events(lp, client_events.clone()).unwrap();
                assert!(
                    game.server.pending_sounds.is_empty(),
                    "stare stays client-local"
                );
                let m = state(game, lp, 13);
                assert!(m.extra.flag, "DATA_CREEPY");
                assert_eq!(m.extra.counter, 1234, "targetChangeTime");
                assert!(mobs::enderman::attacking_speed(&m) > 0.0);
                assert!(m.extra.flag2, "retargeting preserves DATA_STARED_AT");
                assert!(
                    m.movement_speed(
                        mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, 13).unwrap())
                            .unwrap()
                    ) > f64::from(0.3f32)
                );
                assert!(enderman.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                let m = state(game, lp, 13);
                assert!(!m.extra.flag);
                assert_eq!(m.extra.counter, 0);
                assert!(!m.extra.flag2, "clearing resets DATA_STARED_AT");
                assert_eq!(mobs::enderman::attacking_speed(&m), 0.0);

                // A zombified piglin samples both delays only when acquiring its first target.
                let mut expected = LegacyRandom::new(2026);
                let sound_delay = expected.next_int_bound(21).unwrap();
                let alert_delay = 80 + expected.next_int_bound(41).unwrap();
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(entity_key(lp, 14).unwrap())
                    .unwrap()
                    .random = LegacyRandom::new(2026);
                assert!(piglin.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(other)
                ));
                assert_eq!(
                    piglin.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(other)
                );
                let first = state(game, lp, 14);
                assert_eq!(first.extra.counter, sound_delay);
                assert_eq!(first.extra.counter2, alert_delay);
                assert!(piglin.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(other)
                ));
                let changed = state(game, lp, 14);
                assert_eq!(changed.extra.counter, first.extra.counter);
                assert_eq!(changed.extra.counter2, first.extra.counter2);
                assert!(piglin.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                assert_eq!(
                    piglin.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
            });
        });
        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                game.client.audio.0.capture = Some(Vec::new());
                game.handle_client_mob_events(lp, &mut client_events);
                assert_eq!(
                    game.client
                        .audio
                        .0
                        .heard
                        .get("minecraft:entity.enderman.stare"),
                    Some(&1)
                );
                assert!(game.client.audio.0.capture.as_ref().unwrap().is_empty());
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn redirected_fake_target_is_refused_with_the_original_target_intact() {
        use std::sync::{Arc, Mutex};
        struct Redirect(Arc<Mutex<Option<LivingRef>>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Redirect {
            fn living_change_target(
                &self,
                host: &dyn mod_api::Host,
                event: &mut mod_api::LivingChangeTargetEvent<'_>,
            ) -> mod_api::Flow {
                assert!(event.mob.living().health(host).is_some());
                *event.new_target = *self.0.lock().unwrap();
                mod_api::Flow::Continue
            }
        }
        let redirect = Arc::new(Mutex::new(None));
        let mods = vec![mod_api::ModEntry::new(
            "target-test",
            Box::new(Redirect(redirect.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan(
                        game, lp,
                    );
                    let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                    let fake = game.fake_player(lp, level, 1234, "fake").unwrap();
                    let fake_entity = fake
                        .body(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp,
                        })
                        .unwrap()
                        .entity();
                    *redirect.lock().unwrap() = Some(LivingRef::new(fake_entity));
                    let mob = add_mob(game, lp, 12, "minecraft:zombie");
                    let existing = add_mob(game, lp, 13, "minecraft:sheep");
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .ai
                        .target = Some(Who::Mob(13));
                    assert!(!mob.set_target(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        None
                    ));
                    assert_eq!(
                        lp.common
                            .lv
                            .bodies
                            .mobs
                            .get(entity_key(lp, 12).unwrap())
                            .unwrap()
                            .ai
                            .target,
                        Some(Who::Mob(existing.entity().id().get()))
                    );
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn sitting_pose_reads_and_writes_a_tamable_animal_only() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let wolf = add_mob(game, lp, 12, "minecraft:wolf");
                let horse = add_mob(game, lp, 13, "minecraft:horse");
                assert_eq!(
                    wolf.is_in_sitting_pose(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(false)
                );
                assert!(wolf.set_in_sitting_pose(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .extra
                        .sitting_pose
                );
                assert!(
                    lp.common
                        .lv
                        .store
                        .sync(entity_key(lp, 12).unwrap())
                        .is_some_and(|bits| {
                            bits.contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
                        })
                );
                assert_eq!(
                    wolf.is_in_sitting_pose(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(true)
                );
                assert!(wolf.set_in_sitting_pose(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    false
                ));
                assert!(
                    !lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .extra
                        .sitting_pose
                );
                assert_eq!(
                    wolf.is_in_sitting_pose(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(false)
                );
                // A horse is tamed another way and has no TamableAnimal pose.
                assert_eq!(
                    horse.is_in_sitting_pose(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!horse.set_in_sitting_pose(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert!(
                    !lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 13).unwrap())
                        .unwrap()
                        .extra
                        .sitting_pose
                );
                // A cat is tamable too.
                let cat = add_mob(game, lp, 14, "minecraft:cat");
                assert_eq!(
                    cat.is_in_sitting_pose(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(false)
                );
                assert!(cat.set_in_sitting_pose(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 14).unwrap())
                        .unwrap()
                        .extra
                        .sitting_pose
                );
                // A removed handle is stale: it reads nothing and writes nothing.
                game.remove_mob_now(lp, 12, false);
                assert_eq!(
                    wolf.is_in_sitting_pose(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!wolf.set_in_sitting_pose(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
            });
        })
    }

    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn leash_holder_reads_live_state() {
        use mod_api::LeashHolder;
        use std::sync::{
            Arc,
            atomic::{AtomicI32, AtomicUsize},
        };
        use sunrise_protocol::packets::configuration::ClientInformation;
        use sunrise_sim::lan::{
            Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig, playerdata::uuid_ints,
        };
        use sunrise_sim::mobs::leash::{Holder, Pending};
        use {
            sunrise_gameplay::game::server_side::lan::LanSettings,
            sunrise_gameplay_common::game::boats_common::Boat,
        };

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let settings = LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                };
                let net = NetConfig {
                    listen: false,
                    announce: false,
                    lod_distance: 0,
                    ..NetConfig::lan(0, String::new(), 2)
                };
                let config = HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 2,
                    simulation_distance: 2,
                    allow_flight: true,
                    seed: 0,
                    max_players: 2,
                    integrated: true,
                    levels: game.server.level_shapes.clone(),
                    level_seeds: game.server.levels.0.runtime.seeds(),
                };
                game.lan_host(lp, settings, net, config).unwrap();
                let (tx, _rx) = std::sync::mpsc::channel();
                let key = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: 20,
                        uuid: 20,
                        entity_id: 20,
                        fake: false,
                        name: "holder".into(),
                    },
                )
                .unwrap();
                let mut guest = Guest::new(
                    key,
                    Joined {
                        conn: 20,
                        uuid: 20,
                        name: "holder".into(),
                        properties: Vec::new(),
                        info: ClientInformation::new(8),
                        brand: String::new(),
                        sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                        latency: Arc::new(AtomicI32::new(0)),
                        address: "127.0.0.1:1".parse().unwrap(),
                        expected: false,
                    },
                    20,
                    [0.0, 0.0, 0.0],
                    10,
                );
                guest.placed = true;
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(guest, &mut game.server.players);
                let cow = add_mob(game, lp, 12, "minecraft:cow");
                let other = add_mob(game, lp, 13, "minecraft:cow");
                let boat = Boat::new("oak".into(), Vec3::ZERO, 0.0);
                let boat_base = EntityBase::new(
                    EntityId::new(14).unwrap(),
                    boat.kind(),
                    [0, 0, 0, 14],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_boat(lp, boat_base, ColdBase::new(), boat);
                let boat = game.entity(lp, 14).unwrap();
                assert_eq!(
                    cow.entity()
                        .leash_holder(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                    Some(LeashHolder::Unleashed)
                );
                let motion = sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::ZERO);
                game.server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .body_parts()
                    .body
                    .install(|_| Box::new(motion));
                game.as_player(lp, 20, |game, lp| {
                    let cow_key = entity_key(lp, 12).unwrap();
                    assert!(game.interact_leash(lp, cow_key, "minecraft:lead"));
                    assert_eq!(
                        cow.entity().leash_holder(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        Some(LeashHolder::Entity(game.entity(lp, 20).unwrap()))
                    );
                })
                .unwrap();
                for (holder, expected) in [
                    (Holder::Mob(13), LeashHolder::Entity(other.entity())),
                    (Holder::Boat(14), LeashHolder::Entity(boat)),
                    (Holder::Knot([1, 2, 3]), LeashHolder::Knot([1, 2, 3])),
                ] {
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .extra
                        .leash = Some(Holder::Player);
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .extra
                        .leash_player = Some(uuid_ints(20));
                    game.as_player(lp, 20, |game, lp| {
                        assert!(game.tie_player_leads(lp, glam::DVec3::ZERO, holder, None));
                        assert_eq!(
                            cow.entity().leash_holder(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                }
                            ),
                            Some(expected)
                        );
                    })
                    .unwrap();
                }
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(entity_key(lp, 12).unwrap())
                    .unwrap()
                    .extra
                    .leash = None;
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(entity_key(lp, 12).unwrap())
                    .unwrap()
                    .extra
                    .leash_pending = Some(Pending::Uuid([0, 0, 0, 99]));
                assert_eq!(
                    cow.entity()
                        .leash_holder(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                    None
                );
                let stale = EntityRef::new(
                    WorldEpoch::new(999),
                    EntityId::new(12).unwrap(),
                    Incarnation::ENTITY,
                );
                assert_eq!(
                    stale.leash_holder(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                    .unwrap();
                assert_eq!(
                    cow.entity()
                        .leash_holder(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                    None
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mob_portal_eligibility_matches_gameplay() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let cow = add_mob(game, lp, 12, "minecraft:cow");
                let wither = add_mob(game, lp, 13, "minecraft:wither");
                let check = |game: &sunrise_gameplay::game::ServerGame<'_>,
                             lp: &sunrise_gameplay::game::server_side::ServerTurn,
                             handle: MobRef,
                             expected| {
                    let key = entity_key(lp, handle.entity().id().get()).unwrap();
                    let read = mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
                        .unwrap();
                    assert_eq!(game.mob_portal_eligible(lp, read), expected);
                    let host: &dyn mod_api::Host =
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp };
                    assert_eq!(handle.can_use_portal(host), Some(expected));
                };
                check(game, lp, cow, true);
                check(game, lp, wither, false);
                add_mob(game, lp, 99, "minecraft:cow");
                assert!(game.start_riding_target(lp, Target::Mob(12), Target::Mob(99), true));
                check(game, lp, cow, false);
                game.dismount_mob(lp, 12);
                assert!(game.start_riding_target(lp, Target::Player, Target::Mob(12), true));
                check(game, lp, cow, false);
                game.stop_riding(lp);
                check(game, lp, cow, true);
                let stale = MobRef::new(mod_api::EntityRef::new(
                    WorldEpoch::new(999),
                    EntityId::new(12).unwrap(),
                    Incarnation::ENTITY,
                ));
                let host: &dyn mod_api::Host =
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                assert_eq!(stale.can_use_portal(host), None);
                (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| {
                    game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                        .is_ok()
                })
                .expect("entered Nether");
                let host: &dyn mod_api::Host =
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                assert_eq!(cow.can_use_portal(host), None);
                (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Overworld
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| {
                    game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                        .is_ok()
                })
                .expect("entered Overworld");
                check(game, lp, cow, true);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mob_flags_custom_persistence_is_independent_of_stored_flags() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let mob = add_mob(game, lp, 12, "minecraft:cow");
                for no_ai in [false, true] {
                    assert!(mob.set_no_ai(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        no_ai
                    ));
                    for (persistent, leash, expected) in [
                        (false, None, false),
                        (false, Some(mobs::leash::Holder::Knot([5, 64, 5])), true),
                        (true, None, false),
                        (true, Some(mobs::leash::Holder::Knot([5, 64, 5])), true),
                    ] {
                        lp.common
                            .lv
                            .bodies
                            .mobs
                            .get_mut(entity_key(lp, 12).unwrap())
                            .unwrap()
                            .persistent = persistent;
                        lp.common
                            .lv
                            .bodies
                            .mobs
                            .get_mut(entity_key(lp, 12).unwrap())
                            .unwrap()
                            .extra
                            .leash = leash;
                        assert_eq!(
                            mob.requires_custom_persistence(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                }
                            ),
                            Some(expected)
                        );
                        assert_eq!(
                            mob.persistence_required(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                }
                            ),
                            Some(persistent)
                        );
                        assert_eq!(
                            mob.no_ai(&sunrise_gameplay::game::server_side::ServerAtRef {
                                g: game,
                                lp: &*lp
                            }),
                            Some(no_ai)
                        );
                    }
                }
                let enderman = add_mob(game, lp, 13, "minecraft:enderman");
                assert_eq!(
                    enderman.requires_custom_persistence(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(false)
                );
                let carried_state = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                game.with_mob_synced(lp, entity_key(lp, 13).unwrap(), |w| {
                    w.species_mut().unwrap().set_carried(Some(
                        sunrise_sim::store::synced::types::SlotBlockState(carried_state.0 as i32),
                    ))
                })
                .unwrap();
                assert_eq!(
                    enderman.requires_custom_persistence(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(true)
                );
                assert_eq!(
                    enderman.persistence_required(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(false)
                );
                game.with_mob_synced(lp, entity_key(lp, 13).unwrap(), |w| {
                    w.species_mut().unwrap().set_carried(None)
                })
                .unwrap();
                assert!(enderman.set_persistence_required(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                ));
                assert_eq!(
                    enderman.requires_custom_persistence(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(false)
                );
                assert_eq!(
                    enderman.persistence_required(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(true)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mob_flags_baby_setter_uses_species_age_and_attribute_boundaries() {
        use sunrise_sim::mobs::finalize::{Attr, base_value};

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let mut id = 12;
                for (no_ai, persistent) in
                    [(false, false), (false, true), (true, false), (true, true)]
                {
                    for (name, baby_age, damage) in [
                        ("minecraft:sniffer", -48000, None),
                        ("minecraft:goat", -24000, Some((1.0, 2.0))),
                        ("minecraft:hoglin", -24000, Some((0.5, 6.0))),
                        // Non-ageable babies keep a sentinel age instead of growing up.
                        ("minecraft:zombie", -1073741824, None),
                        ("minecraft:piglin", -1073741824, None),
                    ] {
                        let mob = add_mob(game, lp, id, name);
                        id += 1;
                        assert!(mob.set_no_ai(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            no_ai
                        ));
                        if persistent {
                            assert!(mob.set_persistence_required(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                            ));
                        }
                        for baby in [true, false, true, false] {
                            assert!(
                                mob.set_baby(
                                    &mut sunrise_gameplay::game::server_side::ServerAt {
                                        g: game,
                                        lp
                                    },
                                    baby
                                ),
                                "{name}"
                            );
                            let state = lp
                                .common
                                .lv
                                .bodies
                                .mobs
                                .get(entity_key(lp, mob.entity().id().get()).unwrap())
                                .unwrap();
                            assert_eq!(state.extra.age, if baby { baby_age } else { 0 }, "{name}");
                            assert_eq!(
                                mob.living().baby(
                                    &sunrise_gameplay::game::server_side::ServerAtRef {
                                        g: game,
                                        lp: &*lp
                                    }
                                ),
                                Some(baby),
                                "{name}"
                            );
                            if let Some((baby_damage, adult_damage)) = damage {
                                assert_eq!(
                                    base_value(state, Attr::AttackDamage),
                                    if baby { baby_damage } else { adult_damage },
                                    "{name}"
                                );
                            }
                            assert_eq!(
                                mob.no_ai(&sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                }),
                                Some(no_ai),
                                "{name}"
                            );
                            assert_eq!(
                                mob.persistence_required(
                                    &sunrise_gameplay::game::server_side::ServerAtRef {
                                        g: game,
                                        lp: &*lp
                                    }
                                ),
                                Some(persistent),
                                "{name}"
                            );
                        }
                    }
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mob_flags_baby_setter_runs_ghastling_setup_in_both_directions() {
        use sunrise_sim::mobs::{control::MoveKind, nav::NavKind};

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let ghast = add_mob(game, lp, 12, "minecraft:happy_ghast");
                assert!(ghast.set_no_ai(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert!(ghast.set_persistence_required(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                ));
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .ai
                        .goals
                        .has("HappyGhastFloatGoal")
                );
                for baby in [true, false, true, false] {
                    assert!(ghast.set_baby(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        baby
                    ));
                    let state = lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap();
                    assert_eq!(
                        ghast
                            .living()
                            .baby(&sunrise_gameplay::game::server_side::ServerAtRef {
                                g: game,
                                lp: &*lp
                            }),
                        Some(baby)
                    );
                    assert_eq!(state.ai.goals.has("HappyGhastFloatGoal"), !baby);
                    assert_eq!(state.ai.goals.has("RandomFloatAroundGoal"), !baby);
                    if baby {
                        assert!(matches!(state.ai.nav.kind, NavKind::Flying));
                        assert!(matches!(state.ai.mov.kind, MoveKind::Flying { .. }));
                    } else {
                        assert!(matches!(state.ai.nav.kind, NavKind::Ground));
                        assert!(matches!(state.ai.mov.kind, MoveKind::Custom));
                    }
                    assert_eq!(
                        ghast.no_ai(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(true)
                    );
                    assert_eq!(
                        ghast.persistence_required(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        Some(true)
                    );
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mob_flags_baby_setter_refuses_no_baby_species_and_unavailable_mobs() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                for (id, name) in [(12, "minecraft:skeleton"), (13, "minecraft:parrot")] {
                    let mob = add_mob(game, lp, id, name);
                    assert!(mob.set_no_ai(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        true
                    ));
                    assert!(mob.set_persistence_required(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    ));
                    for baby in [true, false] {
                        assert!(
                            !mob.set_baby(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                                baby
                            ),
                            "{name}"
                        );
                        assert_eq!(
                            lp.common
                                .lv
                                .bodies
                                .mobs
                                .get(entity_key(lp, id).unwrap())
                                .unwrap()
                                .extra
                                .age,
                            0,
                            "{name}"
                        );
                        assert_eq!(
                            mob.living()
                                .baby(&sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                }),
                            Some(false),
                            "{name}"
                        );
                        assert_eq!(
                            mob.no_ai(&sunrise_gameplay::game::server_side::ServerAtRef {
                                g: game,
                                lp: &*lp
                            }),
                            Some(true),
                            "{name}"
                        );
                        assert_eq!(
                            mob.persistence_required(
                                &sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp
                                }
                            ),
                            Some(true),
                            "{name}"
                        );
                    }
                }
                let mob = add_mob(game, lp, 14, "minecraft:sniffer");
                let stale = MobRef::new(EntityRef::new(
                    WorldEpoch::new(mob.entity().epoch().get() + 1),
                    EntityId::new(14).unwrap(),
                    Incarnation::ENTITY,
                ));
                assert_eq!(
                    stale.requires_custom_persistence(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    None
                );
                assert!(!stale.set_baby(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                game.server.held_out.push(14);
                assert_eq!(
                    mob.requires_custom_persistence(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    None
                );
                assert!(!mob.set_baby(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                game.server.held_out.pop();
                let taken = std::mem::take(&mut lp.common.lv.bodies.mobs);
                assert_eq!(
                    mob.requires_custom_persistence(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    None
                );
                assert!(!mob.set_baby(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                lp.common.lv.bodies.mobs = taken;
                assert!(mob.set_baby(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                let sniffer_key = entity_key(lp, 14).unwrap();
                let age_before = lp.common.lv.bodies.mobs.get(sniffer_key).unwrap().extra.age;
                game.remove_mob_now(lp, 14, false);
                assert_eq!(
                    mob.requires_custom_persistence(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    None
                );
                assert!(!mob.set_baby(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                if let Some(row) = lp.common.lv.bodies.mobs.get(sniffer_key) {
                    assert_eq!(row.extra.age, age_before);
                }

                let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                    Vec3::ZERO,
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 15;
                game.admit_dragon(lp, dragon, None);
                let dragon = game.mob(lp, game.entity(lp, 15).unwrap()).unwrap();
                assert_eq!(
                    dragon.requires_custom_persistence(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    None
                );
                assert!(!dragon.set_baby(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn player_target_round_trips_through_the_mob_binding() {
        use std::sync::{Arc, atomic::AtomicI32, mpsc};
        use sunrise_protocol::packets::configuration::ClientInformation;
        use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let settings = sunrise_gameplay::game::server_side::lan::LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                };
                let net = NetConfig {
                    announce: false,
                    ..NetConfig::lan(0, "MobRefTest".into(), 2)
                };
                let config = HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 10,
                    simulation_distance: 10,
                    allow_flight: false,
                    seed: 0,
                    max_players: 2,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                };
                game.lan_host(lp, settings, net, config).unwrap();
                let (tx, _rx) = mpsc::channel();
                let key = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn: 1,
                        uuid: 123,
                        entity_id: 20,
                        fake: false,
                        name: "guest".into(),
                    },
                )
                .unwrap();
                let mut guest = Guest::new(
                    key,
                    Joined {
                        conn: 1,
                        uuid: 123,
                        name: "guest".into(),
                        properties: Vec::new(),
                        info: ClientInformation::new(8),
                        brand: String::new(),
                        sender: PlayerSender::new(tx, Arc::default()),
                        latency: Arc::new(AtomicI32::new(0)),
                        address: "127.0.0.1:1".parse().unwrap(),
                        expected: false,
                    },
                    20,
                    [0.0; 3],
                    8,
                );
                guest.placed = true;
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(guest, &mut game.server.players);
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mob_state = Mob::new(zombie, 0.0);
                let mob_base = EntityBase::new(
                    EntityId::new(12).unwrap(),
                    mob_state.kind.type_key,
                    [0, 0, 0, 12],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, mob_base, ColdBase::new(), mob_state);
                let mob = game.mob(lp, game.entity(lp, 12).unwrap()).unwrap();
                let player = game.living(lp, game.entity(lp, 20).unwrap()).unwrap();
                assert!(mob.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(player)
                ));
                assert_eq!(
                    mob.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(player)
                );
                let selected = lp
                    .common
                    .lv
                    .bodies
                    .living(entity_key(lp, 12).unwrap())
                    .and_then(|cold| cold.selected);
                assert_eq!(
                    selected
                        .and_then(|inc| game
                            .server
                            .lan
                            .as_ref()
                            .unwrap()
                            .hub
                            .guests
                            .by_incarnation(inc))
                        .map(|guest| guest.conn),
                    Some(1)
                );
                // `ZombifiedPiglin.setTarget` does not impersonate a player hit:
                // existing kill credit and its remaining lifetime are unchanged.
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombified_piglin")
                    .unwrap()
                    .clone();
                let mut piglin_state = Mob::new(kind, 0.0);
                piglin_state.ai.last_hurt_by_player = 42;
                let piglin_base = EntityBase::new(
                    EntityId::new(13).unwrap(),
                    piglin_state.kind.type_key,
                    [0, 0, 0, 13],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, piglin_base, ColdBase::new(), piglin_state);
                let piglin = game.mob(lp, game.entity(lp, 13).unwrap()).unwrap();
                assert!(piglin.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(player)
                ));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 13).unwrap())
                        .unwrap()
                        .ai
                        .last_hurt_by_player,
                    42
                );
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .living(entity_key(lp, 13).unwrap())
                        .and_then(|cold| cold.credit)
                        .is_none()
                );
                assert!(piglin.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 13).unwrap())
                        .unwrap()
                        .ai
                        .last_hurt_by_player,
                    42
                );
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let fake = game.fake_player(lp, level, 9999, "fake").unwrap();
                let fake_entity = fake
                    .body(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                    .unwrap()
                    .entity();
                let fake_living = LivingRef::new(fake_entity);
                assert!(!piglin.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(fake_living)
                ));
                assert_eq!(
                    piglin.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 13).unwrap())
                        .unwrap()
                        .ai
                        .last_hurt_by_player,
                    42
                );
                // The alert recipient is allied with the host, not with the
                // unteamed guest targeted by the source piglin.
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombified_piglin")
                    .unwrap()
                    .clone();
                let recipient_state = Mob::new(kind, 0.0);
                let recipient_base = EntityBase::new(
                    EntityId::new(14).unwrap(),
                    recipient_state.kind.type_key,
                    [0, 0, 0, 14],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, recipient_base, ColdBase::new(), recipient_state);
                let host_name = game.acting_player_name(lp).to_owned();
                game.score.board.add_team("red");
                game.score.board.add_to_team(&host_name, "red");
                game.score
                    .board
                    .add_to_team("00000000-0000-0000-0000-00000000000e", "red");
                let recipient = game.mob(lp, game.entity(lp, 14).unwrap()).unwrap();
                assert!(piglin.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(player)
                ));
                let alert = || {
                    mobs::MobEvent::PiglinAlertTarget(mobs::undead::PiglinAlert {
                        mob: 14,
                        source: 13,
                        target: Who::Player,
                    })
                };
                game.handle_mob_events(lp, vec![alert()]).unwrap();
                assert_eq!(
                    recipient.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(player)
                );
                assert!(recipient.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                game.score.board.add_to_team("guest", "red");
                game.handle_mob_events(lp, vec![alert()]).unwrap();
                assert_eq!(
                    recipient.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                {
                    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                    game.server
                        .players
                        .get_mut(key)
                        .unwrap()
                        .mode_parts()
                        .set_mode(sunrise_core::game_mode::GameMode::Creative);
                }
                assert!(!mob.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(player)
                ));
                assert_eq!(
                    mob.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .ai
                        .target,
                    Some(Who::Player)
                );
                {
                    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                    game.server
                        .players
                        .get_mut(key)
                        .unwrap()
                        .mode_parts()
                        .set_mode(sunrise_core::game_mode::GameMode::Survival);
                }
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
                assert!(!mob.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(player)
                ));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .ai
                        .target,
                    Some(Who::Player)
                );
                for (_, cold) in lp.common.lv.bodies.living.iter_mut() {
                    cold.selected = None;
                }
                assert_eq!(
                    mob.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .ai
                        .target,
                    Some(Who::Player)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn brain_species_take_a_written_attack_target_memory() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                for (id, name) in [
                    (12, "minecraft:warden"),
                    (13, "minecraft:breeze"),
                    (14, "minecraft:axolotl"),
                    (15, "minecraft:piglin"),
                    (16, "minecraft:hoglin"),
                    (17, "minecraft:creaking"),
                    (18, "minecraft:zoglin"),
                    (19, "minecraft:frog"),
                    (20, "minecraft:zombie"),
                    (21, "minecraft:iron_golem"),
                ] {
                    add_mob(game, lp, id, name);
                }
                let handle = |game: &sunrise_gameplay::game::ServerGame<'_>,
                              lp: &sunrise_gameplay::game::server_side::ServerTurn,
                              id| {
                    game.mob(lp, game.entity(lp, id).unwrap()).unwrap()
                };
                let golem = game.living(lp, game.entity(lp, 21).unwrap()).unwrap();
                // Each brain keeps the memory where its behaviours read it, and the
                // read handle answers it back; clearing erases it.
                for id in [12, 13, 14, 15, 16, 17, 18] {
                    let mob = handle(game, lp, id);
                    assert!(
                        mob.set_brain_target(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            Some(golem)
                        ),
                        "mob {id}"
                    );
                    assert_eq!(
                        mob.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(golem),
                        "mob {id}"
                    );
                    let brain_key = entity_key(lp, id).unwrap();
                    assert_eq!(
                        mobs::ai::brain_target(
                            lp.common.lv.bodies.mobs.get(brain_key).unwrap(),
                            lp.common.lv.store.base(brain_key).unwrap()
                        ),
                        Some(Some(Who::Mob(21))),
                        "mob {id}"
                    );
                    assert!(
                        mob.set_brain_target(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            None
                        ),
                        "mob {id}"
                    );
                    assert_eq!(
                        mob.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        None,
                        "mob {id}"
                    );
                }
                // A plain memory write: the warden's own setAttackTarget effects
                // (the sonic-boom cooldown among them) do not run.
                let warden = handle(game, lp, 12);
                assert!(warden.set_brain_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(golem)
                ));
                let st = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get(entity_key(lp, 12).unwrap())
                    .unwrap();
                assert!(
                    !st.extra
                        .warden
                        .as_ref()
                        .unwrap()
                        .brain
                        .mem
                        .sonic_boom_cooldown
                        .present()
                );
                // The brains act on it: a tick keeps a hoglin's and a breeze's
                // written target (their target-validity behaviours accept an iron
                // golem), as a memory their own sensing set would be kept.
                for id in [13, 16] {
                    assert!(handle(game, lp, id).set_brain_target(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Some(golem)
                    ));
                }
                game.tick_mobs(lp).unwrap();
                for id in [13, 16] {
                    assert_eq!(
                        handle(game, lp, id).target(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        Some(golem),
                        "mob {id} after a tick"
                    );
                }
                // The frog's target belongs to its tongue attack; a mob without
                // an attack-target brain takes `set_target` instead.
                assert!(!handle(game, lp, 19).set_brain_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(golem)
                ));
                assert!(!handle(game, lp, 20).set_brain_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(golem)
                ));
                assert!(handle(game, lp, 20).set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(golem)
                ));
                // The ordinary setter still refuses the brain species.
                assert!(!handle(game, lp, 13).set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(golem)
                ));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mob_handles_read_write_and_refuse_unavailable_entities() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                for id in [12, 13] {
                    let mob = Mob::new(zombie.clone(), 0.0);
                    let base = EntityBase::new(
                        EntityId::new(id).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, id as i32],
                        Vec3::ZERO,
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), mob);
                }
                let stand_base = EntityBase::new(
                    EntityId::new(14).unwrap(),
                    mod_api::__private::resolved_entity_type_key("minecraft:armor_stand").unwrap(),
                    [0, 0, 0, 14],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_armor_stand(
                    lp,
                    stand_base,
                    ColdBase::new(),
                    ArmorStand::new(Vec3::ZERO, 0.0),
                );
                let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                    Vec3::ZERO,
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                // Reserve the dragon's eight consecutive part IDs away from the mobs.
                dragon.id = 40;
                game.admit_dragon(lp, dragon, None);
                assert!(
                    game.mob(lp, game.entity(lp, 40).unwrap()).is_some(),
                    "the dragon is a Mob"
                );
                let entity = game.entity(lp, 12).unwrap();
                let mob = game.mob(lp, entity).unwrap();
                let other = game.living(lp, game.entity(lp, 13).unwrap()).unwrap();
                let stand = game.living(lp, game.entity(lp, 14).unwrap()).unwrap();
                for (id, name) in [
                    (16, "minecraft:creaking"),
                    (17, "minecraft:creeper"),
                    (18, "minecraft:goat"),
                    (19, "minecraft:warden"),
                    (21, "minecraft:ghast"),
                ] {
                    add_mob(game, lp, id, name);
                }
                let brain = game.mob(lp, game.entity(lp, 16).unwrap()).unwrap();
                let brain_key = entity_key(lp, 16).unwrap();
                mobs::monster_brain::set_attack_target(
                    lp.common.lv.bodies.mobs.get_mut(brain_key).unwrap(),
                    lp.common.lv.store.base(brain_key).unwrap(),
                    Some(Who::Mob(13)),
                );
                assert_eq!(
                    brain.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(other)
                );
                assert!(!brain.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                assert_eq!(
                    brain.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(other)
                );
                let warden = game.mob(lp, game.entity(lp, 19).unwrap()).unwrap();
                let ghast = game.living(lp, game.entity(lp, 21).unwrap()).unwrap();
                assert!(warden.set_brain_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(ghast)
                ));
                assert_eq!(
                    warden.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(ghast),
                    "warden can target a ghast, unlike Mob.canAttack"
                );
                assert!(!warden.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                let creeper = game.mob(lp, game.entity(lp, 17).unwrap()).unwrap();
                let goat = game.living(lp, game.entity(lp, 18).unwrap()).unwrap();
                assert!(creeper.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(other)
                ));
                assert!(!creeper.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(goat)
                ));
                assert_eq!(
                    creeper.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(other)
                );
                assert!(game.mob(lp, stand.entity()).is_none());
                assert_eq!(mob.living().entity(), entity);
                assert_eq!(game.mob_is_aggressive(lp, mob), Some(false));
                assert!(game.mob_set_aggressive(lp, mob, true));
                assert_eq!(game.mob_is_aggressive(lp, mob), Some(true));
                assert_eq!(game.mob_persistence_required(lp, mob), Some(false));
                assert!(game.mob_set_persistence_required(lp, mob));
                assert_eq!(game.mob_persistence_required(lp, mob), Some(true));
                assert!(mob.set_target(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some(other)
                ));
                assert_eq!(
                    mob.target(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(other)
                );
                assert!(!game.mob_set_target(lp, mob, Some(stand)));
                assert_eq!(game.mob_target(lp, mob), Some(other));
                let stale = MobRef::new(EntityRef::new(
                    WorldEpoch::new(entity.epoch().get() + 1),
                    EntityId::new(12).unwrap(),
                    Incarnation::ENTITY,
                ));
                assert!(game.mob(lp, stale.entity()).is_none());
                assert!(!game.mob_set_target(lp, stale, None));
                assert_eq!(game.mob_is_aggressive(lp, stale), None);
                let taken = std::mem::take(&mut lp.common.lv.bodies.mobs);
                assert_eq!(game.mob_target(lp, mob), None);
                assert!(!game.mob_set_target(lp, mob, None));
                assert_eq!(
                    taken.get(entity_key(lp, 12).unwrap()).unwrap().ai.target,
                    Some(Who::Mob(13))
                );
                lp.common.lv.bodies.mobs = taken;
                assert!(game.mob_set_target(lp, mob, None));
                assert_eq!(game.mob_target(lp, mob), None);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn look_and_jump_go_through_the_mobs_own_controls() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let zombie_state = Mob::new(zombie, 0.0);
                let zombie_base = EntityBase::new(
                    EntityId::new(12).unwrap(),
                    zombie_state.kind.type_key,
                    [0, 0, 0, 12],
                    Vec3::new(3.5, 65.0, 3.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, zombie_base, ColdBase::new(), zombie_state);
                let creaking = game
                    .res
                    .mob_types()
                    .get("minecraft:creaking")
                    .unwrap()
                    .clone();
                let creaking_state = Mob::new(creaking, 0.0);
                let creaking_base = EntityBase::new(
                    EntityId::new(16).unwrap(),
                    creaking_state.kind.type_key,
                    [0, 0, 0, 16],
                    Vec3::new(9.5, 65.0, 9.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, creaking_base, ColdBase::new(), creaking_state);
                let mob = game.mob(lp, game.entity(lp, 12).unwrap()).unwrap();
                assert!(game.mob_look_at(lp, mob, [10.5, 66.0, -2.5]));
                let (wanted, cooldown, speed) = {
                    let control = &lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .ai
                        .look;
                    (control.wanted, control.cooldown, control.y_max_rot_speed)
                };
                assert_eq!(wanted, [10.5, 66.0, -2.5]);
                assert_eq!(cooldown, 2);
                assert_eq!(
                    speed,
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .kind
                        .head_rot_speed
                );
                assert!(!game.mob_look_at(lp, mob, [f64::NAN, 66.0, 0.0]));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .ai
                        .look
                        .wanted,
                    [10.5, 66.0, -2.5]
                );
                // A brain species writes through the same look control, so its
                // handle takes the wish too.
                let brain = game.mob(lp, game.entity(lp, 16).unwrap()).unwrap();
                assert!(game.mob_look_at(lp, brain, [0.0, 66.0, 0.0]));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 16).unwrap())
                        .unwrap()
                        .ai
                        .look
                        .wanted,
                    [0.0, 66.0, 0.0]
                );
                assert!(game.mob_jump(lp, brain));
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 16).unwrap())
                        .unwrap()
                        .ai
                        .jump
                );
                assert!(game.mob_jump(lp, mob));
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .ai
                        .jump
                );
                // JumpControl.tick consumes the wish as the next tick's jump.
                let jump_key = entity_key(lp, 12).unwrap();
                let jump_base = *lp.common.lv.store.base(jump_key).unwrap();
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(jump_key)
                    .unwrap()
                    .jump_control_tick(
                        &jump_base,
                        mobs::mob_synced_ref(&lp.common.lv.store, jump_key).unwrap(),
                    );
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .ai
                        .jumping
                );
                assert!(
                    !lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .ai
                        .jump
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_slime_hops_toward_the_direction_a_mod_sets() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let slime = add_mob(game, lp, 12, "minecraft:slime");
                let zombie = add_mob(game, lp, 13, "minecraft:zombie");
                // A size as a spawned slime has (`Slime.finalizeSpawn`): an
                // unsized one has no health.
                game.with_mob_turn(lp, entity_key(lp, 12).unwrap(), |t| {
                    mobs::cube::set_size(t.mob, t.synced, 2)
                })
                .unwrap();
                let slime_key = entity_key(lp, 12).unwrap();
                let mut base = *lp.common.lv.store.base(slime_key).unwrap();
                base.flags
                    .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
                game.commit_base(lp, slime_key, &base);
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(entity_key(lp, 12).unwrap())
                    .unwrap()
                    .extra
                    .counter = 0;
                assert!(slime.set_slime_direction(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    90.0,
                    true,
                    1.5
                ));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .extra
                        .vector[0],
                    90.0
                );
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .extra
                        .flag
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .ai
                        .mov
                        .speed_modifier,
                    1.5
                );
                assert!(!game.mob_set_slime_direction(lp, zombie, 90.0, true, 1.5));
                assert!(!game.mob_set_slime_direction(lp, slime, f32::NAN, false, 1.0));
                assert!(!game.mob_set_slime_direction(lp, slime, 0.0, false, f64::INFINITY));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .extra
                        .vector[0],
                    90.0
                );
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .extra
                        .flag
                );
                // SlimeMoveControl.tick turns the slime to the yaw and starts the hop.
                let slime_key = entity_key(lp, 12).unwrap();
                let mut slime_base = *lp.common.lv.store.base(slime_key).unwrap();
                let mut slime_synced = sunrise_sim::mobs::MobSyncedWork::lend(
                    lp.common.lv.store.base(slime_key).unwrap(),
                    lp.common.lv.store.cold(slime_key).unwrap(),
                    lp.common.lv.store.body(slime_key).unwrap(),
                )
                .unwrap();
                let mut taken = std::mem::take(&mut lp.common.lv.bodies.mobs);
                let view = sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let w = view.mob_world_base(&[]);
                let mut events = Vec::new();
                let ticked = taken.get_mut(slime_key).unwrap();
                ticked.move_control_tick(&mut slime_base, &mut slime_synced, &w, &mut events);
                assert_eq!(slime_base.yaw, 90.0);
                assert!(ticked.ai.jump);
                lp.common.lv.bodies.mobs = taken;
                let stale = MobRef::new(EntityRef::new(
                    WorldEpoch::new(slime.entity().epoch().get() + 1),
                    EntityId::new(12).unwrap(),
                    Incarnation::ENTITY,
                ));
                assert!(!game.mob_set_slime_direction(lp, stale, 0.0, false, 1.0));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_restriction_round_trips_through_the_handle_and_saves() {
        use sunrise_core::nbt::Tag;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let zombie_state = Mob::new(zombie, 0.0);
                let zombie_base = EntityBase::new(
                    EntityId::new(12).unwrap(),
                    zombie_state.kind.type_key,
                    [0, 0, 0, 12],
                    Vec3::new(3.5, 65.0, 3.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, zombie_base, ColdBase::new(), zombie_state);
                let mob = game.mob(lp, game.entity(lp, 12).unwrap()).unwrap();
                assert_eq!(game.mob_restrict_center(lp, mob), Some([0, 0, 0]));
                assert_eq!(game.mob_restrict_radius(lp, mob), Some(-1));
                assert_eq!(game.mob_has_restriction(lp, mob), Some(false));
                assert_eq!(
                    game.mob_is_within_restriction(lp, mob, [900, 90, 900]),
                    Some(true),
                    "an unrestricted mob is within everywhere"
                );
                assert!(game.mob_restrict_to(lp, mob, [10, 64, -5], 6));
                assert_eq!(game.mob_has_restriction(lp, mob), Some(true));
                assert_eq!(game.mob_restrict_center(lp, mob), Some([10, 64, -5]));
                assert_eq!(game.mob_restrict_radius(lp, mob), Some(6));
                assert_eq!(
                    game.mob_is_within_restriction(lp, mob, [12, 64, -2]),
                    Some(true)
                );
                assert_eq!(
                    game.mob_is_within_restriction(lp, mob, [20, 64, 0]),
                    Some(false)
                );
                // The home area is saved with the mob.
                let saved = sunrise_sim::entity_nbt::mob_to_nbt(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap(),
                    lp.common
                        .lv
                        .store
                        .base(entity_key(lp, 12).unwrap())
                        .unwrap(),
                    mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, 12).unwrap()).unwrap(),
                    None,
                    None,
                    |_| None,
                    &Default::default(),
                );
                assert_eq!(
                    saved.get("home_pos"),
                    Some(&Tag::IntArray(vec![10, 64, -5]))
                );
                assert_eq!(saved.get("home_radius"), Some(&Tag::Int(6)));
                // clearRestriction keeps the center; every position is within
                // again.
                assert!(game.mob_clear_restriction(lp, mob));
                assert_eq!(game.mob_has_restriction(lp, mob), Some(false));
                assert_eq!(game.mob_restrict_center(lp, mob), Some([10, 64, -5]));
                assert_eq!(game.mob_restrict_radius(lp, mob), Some(-1));
                assert_eq!(
                    game.mob_is_within_restriction(lp, mob, [20, 64, 0]),
                    Some(true)
                );
                let saved = sunrise_sim::entity_nbt::mob_to_nbt(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap(),
                    lp.common
                        .lv
                        .store
                        .base(entity_key(lp, 12).unwrap())
                        .unwrap(),
                    mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, 12).unwrap()).unwrap(),
                    None,
                    None,
                    |_| None,
                    &Default::default(),
                );
                assert!(saved.get("home_pos").is_none());
                assert!(saved.get("home_radius").is_none());
                // restrictTo with radius -1 clears while keeping the new center.
                assert!(game.mob_restrict_to(lp, mob, [1, 2, 3], -1));
                assert_eq!(game.mob_has_restriction(lp, mob), Some(false));
                assert_eq!(game.mob_restrict_center(lp, mob), Some([1, 2, 3]));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn an_extreme_restriction_answers_as_vanilla() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let zombie_state = Mob::new(zombie, 0.0);
                let zombie_base = EntityBase::new(
                    EntityId::new(12).unwrap(),
                    zombie_state.kind.type_key,
                    [0, 0, 0, 12],
                    Vec3::new(3.5, 65.0, 3.5),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, zombie_base, ColdBase::new(), zombie_state);
                let mob = game.mob(lp, game.entity(lp, 12).unwrap()).unwrap();
                // `Vec3i.distSqr` in doubles: the far corner of the int range is
                // outside, with no overflow on the way.
                assert!(game.mob_restrict_to(lp, mob, [i32::MIN, 0, 0], 6));
                assert_eq!(
                    game.mob_is_within_restriction(lp, mob, [i32::MAX, 0, 0]),
                    Some(false)
                );
                assert!(game.mob_restrict_to(lp, mob, [i32::MIN, i32::MIN, i32::MIN], 6));
                assert_eq!(
                    game.mob_is_within_restriction(lp, mob, [i32::MAX, i32::MAX, i32::MAX]),
                    Some(false)
                );
                // The radius squares as a Java `int`: 65 536² wraps to 0, so not
                // even the center is within.
                assert!(game.mob_restrict_to(lp, mob, [0, 0, 0], 65_536));
                assert_eq!(
                    game.mob_is_within_restriction(lp, mob, [0, 0, 0]),
                    Some(false)
                );
                // The largest radius that squares without wrapping still holds.
                assert!(game.mob_restrict_to(lp, mob, [0, 0, 0], 46_340));
                assert_eq!(
                    game.mob_is_within_restriction(lp, mob, [46_339, 0, 0]),
                    Some(true)
                );
                assert_eq!(
                    game.mob_is_within_restriction(lp, mob, [46_340, 0, 0]),
                    Some(false)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn hand_and_loot_flags_live_on_the_mob_handle() {
        use sunrise_core::nbt::Tag;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let zombie_state = Mob::new(zombie, 0.0);
                let zombie_base = EntityBase::new(
                    EntityId::new(12).unwrap(),
                    zombie_state.kind.type_key,
                    [0, 0, 0, 12],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, zombie_base, ColdBase::new(), zombie_state);
                let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                    Vec3::ZERO,
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 15;
                game.admit_dragon(lp, dragon, None);
                let entity = game.entity(lp, 12).unwrap();
                let mob = game.mob(lp, entity).unwrap();
                assert_eq!(game.mob_left_handed(lp, mob), Some(false));
                assert!(game.mob_set_left_handed(lp, mob, true));
                assert!(
                    mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, 12).unwrap())
                        .unwrap()
                        .left_handed()
                        && mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, 12).unwrap())
                            .unwrap()
                            .main_arm_left()
                );
                assert_eq!(game.mob_left_handed(lp, mob), Some(true));
                assert!(game.mob_set_can_pick_up_loot(lp, mob, true));
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .extra
                        .pick_up_loot
                );
                assert_eq!(game.mob_can_pick_up_loot(lp, mob), Some(true));
                // Saved as LeftHanded / CanPickUpLoot.
                let saved = sunrise_sim::entity_nbt::mob_to_nbt(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap(),
                    lp.common
                        .lv
                        .store
                        .base(entity_key(lp, 12).unwrap())
                        .unwrap(),
                    mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, 12).unwrap()).unwrap(),
                    None,
                    None,
                    |_| None,
                    &Default::default(),
                );
                assert_eq!(saved.get("LeftHanded"), Some(&Tag::Byte(1)));
                assert_eq!(saved.get("CanPickUpLoot"), Some(&Tag::Byte(1)));
                assert!(game.mob_set_left_handed(lp, mob, false));
                assert!(game.mob_set_can_pick_up_loot(lp, mob, false));
                assert_eq!(game.mob_left_handed(lp, mob), Some(false));
                assert_eq!(game.mob_can_pick_up_loot(lp, mob), Some(false));
                // The dragon is not a Mob for these.
                let dragon = game.mob(lp, game.entity(lp, 15).unwrap()).unwrap();
                assert_eq!(game.mob_left_handed(lp, dragon), None);
                assert!(!game.mob_set_left_handed(lp, dragon, true));
                assert_eq!(game.mob_can_pick_up_loot(lp, dragon), None);
                assert!(!game.mob_set_can_pick_up_loot(lp, dragon, true));
                assert!(!game.mob_look_at(lp, dragon, [0.0; 3]));
                assert!(!game.mob_jump(lp, dragon));
                assert!(!game.mob_restrict_to(lp, dragon, [0, 0, 0], 5));
                assert_eq!(game.mob_has_restriction(lp, dragon), None);
                // A stale handle changes no other entity.
                let stale = MobRef::new(EntityRef::new(
                    WorldEpoch::new(entity.epoch().get() + 1),
                    EntityId::new(12).unwrap(),
                    Incarnation::ENTITY,
                ));
                assert_eq!(game.mob_left_handed(lp, stale), None);
                assert!(!game.mob_set_left_handed(lp, stale, true));
                assert_eq!(game.mob_can_pick_up_loot(lp, stale), None);
                assert!(!game.mob_set_can_pick_up_loot(lp, stale, true));
                assert!(!game.mob_look_at(lp, stale, [0.0; 3]));
                assert!(!game.mob_jump(lp, stale));
                assert!(!game.mob_restrict_to(lp, stale, [0, 0, 0], 5));
                assert!(!game.mob_clear_restriction(lp, stale));
                assert_eq!(game.mob_restrict_center(lp, stale), None);
                assert_eq!(game.mob_restrict_radius(lp, stale), None);
                assert_eq!(game.mob_has_restriction(lp, stale), None);
                assert_eq!(game.mob_is_within_restriction(lp, stale, [0, 0, 0]), None);
                assert!(
                    !mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, 12).unwrap())
                        .unwrap()
                        .left_handed()
                );
                assert!(
                    !lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 12).unwrap())
                        .unwrap()
                        .extra
                        .pick_up_loot
                );
            });
        });
    }
}
