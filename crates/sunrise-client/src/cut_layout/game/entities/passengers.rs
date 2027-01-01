#![cfg(test)]
use sunrise_core::geometry::Vec3;
use sunrise_core::random::LegacyRandom;
use sunrise_gameplay_common::game::boats_common::Boat;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::minecarts::Minecart;
use sunrise_gameplay_common::game::side_ops::mobs_rest::MobsRestSideGameExt as _;
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
use sunrise_sim::mobs::Mob;
use sunrise_sim::mobs::Species;
use sunrise_sim::mobs::riders;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;

type Turn = sunrise_gameplay::game::server_side::ServerTurn;
type Game<'a> = sunrise_gameplay::game::ServerGame<'a>;

fn seat(game: &mut Game<'_>, lp: &mut Turn, rider: u32, vehicle: u32) {
    assert!(game.try_mount_mob(lp, rider, vehicle));
}

fn move_to(game: &mut Game<'_>, lp: &mut Turn, id: u32, to: Vec3) {
    let key = entity_key(lp, id).unwrap();
    super::super::minecarts::set_position(game, lp, key, to);
}

fn entity_key(lp: &Turn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn entity_base(id: u32, kind: &str, at: Vec3) -> EntityBase {
    EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        sunrise_sim::lan::track::kind_by_name(kind)
            .or_else(|| mod_api::__private::resolved_entity_type_key(kind))
            .unwrap(),
        [160, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    )
}

fn mob_base(game: &mut Game<'_>, id: u32, mob: &Mob, at: Vec3) -> EntityBase {
    game.server.next_entity = game.server.next_entity.max(id);
    EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [160, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    )
}

fn admit_mob(game: &mut Game<'_>, lp: &mut Turn, id: u32, mob: Mob, at: Vec3) -> EntityKey {
    let base = mob_base(game, id, &mob, at);
    game.admit_new_mob(lp, base, ColdBase::new(), mob)
}

fn admit_mob_with_synced(
    game: &mut Game<'_>,
    lp: &mut Turn,
    id: u32,
    mob: Mob,
    synced: &sunrise_sim::mobs::MobSyncedWork,
    at: Vec3,
) -> EntityKey {
    let base = mob_base(game, id, &mob, at);
    game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, synced)
}

fn admit_boat(game: &mut Game<'_>, lp: &mut Turn, id: u32, boat: Boat, at: Vec3) -> EntityKey {
    game.server.next_entity = game.server.next_entity.max(id);
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        boat.kind(),
        [160, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_boat(lp, base, ColdBase::new(), boat)
}

fn admit_cart(game: &mut Game<'_>, lp: &mut Turn, id: u32, cart: Minecart, at: Vec3) -> EntityKey {
    game.server.next_entity = game.server.next_entity.max(id);
    let base = entity_base(id, cart.kind.id(), at);
    game.admit_new_cart(lp, base, ColdBase::new(), cart)
}

fn mob_body_mut(lp: &mut Turn, id: u32) -> &mut Mob {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.mobs.get_mut(key).unwrap()
}

fn mob_position(lp: &Turn, id: u32) -> Vec3 {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.store.base(key).unwrap().position()
}

#[cfg(test)]
pub(crate) mod nested_vehicle_discard_tests {
    use sunrise_gameplay::game::native_entity_refs::tests::{
        collect_all_entities, collect_entities_in,
    };
    use sunrise_gameplay_common::game::GameGameExt1;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5;

    type VehicleKeySlot = Arc<std::sync::Mutex<Option<mod_api::AttachmentKey<i32>>>>;

    struct VehicleValueMod(VehicleKeySlot);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for VehicleValueMod {
        fn register(
            &self,
            registrar: &mut dyn mod_api::Registrar,
            _: &mod_api::RegistrationContext,
        ) {
            let key = registrar
                .register_attachment_type(mod_api::AttachmentDescriptor::new(
                    "vehicle_boundary:value",
                    || 0i32,
                ))
                .unwrap();
            *self.0.lock().unwrap() = Some(key);
        }
    }

    fn set_vehicle_test_attachment(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        key: &mod_api::AttachmentKey<i32>,
    ) {
        // The real store path binds the resident owner's registration; rebinding would replace it.
        key.set(
            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
            mod_api::Holder::Entity(71),
            37,
        )
        .unwrap();
    }

    #[cfg(test)]
    struct CancelUntilAllowed {
        cancel: Arc<AtomicBool>,
        calls: Arc<AtomicUsize>,
    }

    #[cfg(test)]
    struct CancelPlayerDismount {
        cancel: Arc<AtomicBool>,
        calls: Arc<AtomicUsize>,
    }

    #[cfg(test)]
    struct RemovalBoundaryObserver {
        kind: &'static str,
        cancel: Arc<AtomicBool>,
        mounts: Arc<AtomicUsize>,
        leaves: Arc<AtomicUsize>,
        destroys: Arc<AtomicUsize>,
        key: VehicleKeySlot,
    }

    #[cfg(test)]
    #[derive(Default)]
    struct SpillJoins {
        vehicle: AtomicUsize,
        items: AtomicUsize,
    }

    #[cfg(test)]
    struct ObserveDestroyedVehicle {
        kind: &'static str,
        calls: Arc<AtomicUsize>,
        key: VehicleKeySlot,
    }

    #[cfg(test)]
    struct CancelLive {
        count: Arc<AtomicUsize>,
        cross_level: bool,
    }

    #[cfg(test)]
    struct DiscardVehicleOnDismount(Arc<AtomicUsize>);
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for DiscardVehicleOnDismount {
        fn entity_mount(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            if event.mounting {
                return mod_api::Flow::Continue;
            }
            assert_eq!(event.entity, 72);
            self.0.fetch_add(1, Ordering::Relaxed);
            // The nested notification sees the root already logically removed.
            if let Some(vehicle) = host.entity(event.vehicle) {
                assert!(vehicle.discard(host));
            }
            mod_api::Flow::Cancel
        }
    }
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for CancelUntilAllowed {
        fn entity_mount(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            if !event.mounting && event.entity == 72 {
                self.calls.fetch_add(1, Ordering::Relaxed);
                if self.cancel.load(Ordering::Relaxed) {
                    return mod_api::Flow::Cancel;
                }
            }
            mod_api::Flow::Continue
        }
    }
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for CancelPlayerDismount {
        fn entity_mount(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            if !event.mounting && event.vehicle == 71 {
                self.calls.fetch_add(1, Ordering::Relaxed);
                if self.cancel.load(Ordering::Relaxed) {
                    return mod_api::Flow::Cancel;
                }
            }
            mod_api::Flow::Continue
        }
    }
    #[cfg(test)]
    struct CancelPassengerTick(Arc<AtomicBool>);
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for CancelPassengerTick {
        fn entity_tick_pre(
            &self,
            _: mod_api::HostSide<'_>,
            event: &mut mod_api::EntityTickPreEvent<'_>,
        ) -> mod_api::Flow {
            if event.entity == 72 && self.0.load(Ordering::Relaxed) {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }
    }
    #[cfg(test)]
    struct RepositionCanceledPassenger(Arc<AtomicUsize>);
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for RepositionCanceledPassenger {
        fn entity_mount(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            if !event.mounting
                && event.entity == 72
                && event.vehicle == 71
                && self.0.fetch_add(1, Ordering::Relaxed) == 0
            {
                assert!(
                    host.commands()
                        .run_command("tp 000000a0-0000-0000-0000-000000000048 30.5 180 40.5")
                );
                return mod_api::Flow::Cancel;
            }
            mod_api::Flow::Continue
        }
    }
    pub fn assert_vehicle_queries_hidden(
        host: &mut dyn mod_api::ServerHost,
        kind: &str,
        key: &mod_api::AttachmentKey<i32>,
    ) {
        assert!(host.entity(71).is_none());
        assert!(
            host.entity(73).is_some(),
            "removal must not hide unrelated live handles"
        );
        let level = host.level("minecraft:overworld").unwrap();
        for entities in [
            collect_all_entities(host, level).expect("the level remains queryable"),
            collect_entities_in(host, level, [-1000.0; 3], [1000.0; 3])
                .expect("spatial queries remain available"),
        ] {
            assert!(!entities.iter().any(|entity| entity.id().get() == 71));
            assert!(entities.iter().any(|entity| entity.id().get() == 73));
        }
        assert!(
            !host
                .commands()
                .run_command(&format!("execute if entity @e[type=minecraft:{kind}]"))
        );
        assert!(
            !host
                .commands()
                .run_command("execute if entity 000000a0-0000-0000-0000-000000000047")
        );
        let batch = mod_api::AttachmentQueries::capture(host, key).unwrap();
        assert!(
            batch
                .query(key)
                .unwrap()
                .iter()
                .try_next()
                .unwrap()
                .is_none()
        );
    }
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for RemovalBoundaryObserver {
        fn register(
            &self,
            registrar: &mut dyn mod_api::Registrar,
            _: &mod_api::RegistrationContext,
        ) {
            let key = registrar
                .register_attachment_type(mod_api::AttachmentDescriptor::new(
                    "vehicle_boundary:value",
                    || 0i32,
                ))
                .unwrap();
            *self.key.lock().unwrap() = Some(key);
        }

        fn entity_mount(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            if !event.mounting && event.entity == 72 {
                self.mounts.fetch_add(1, Ordering::Relaxed);
                let key = self.key.lock().unwrap().clone().unwrap();
                assert_vehicle_queries_hidden(host, self.kind, &key);
                // A stale vehicle must not become a new parent during removal.
                let level = host.level("minecraft:overworld").unwrap();
                let removed = mod_api::EntityRef::new(
                    level.epoch(),
                    mod_api::EntityId::new(71).unwrap(),
                    mod_api::Incarnation::ENTITY,
                );
                assert!(removed.position(host).is_none());
                assert!(
                    host.entity(73)
                        .unwrap()
                        .start_riding(host, removed, true)
                        .is_err()
                );
                if self.cancel.load(Ordering::Relaxed) {
                    return mod_api::Flow::Cancel;
                }
            }
            mod_api::Flow::Continue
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
                self.leaves.fetch_add(1, Ordering::Relaxed);
                let key = self.key.lock().unwrap().clone().unwrap();
                assert_vehicle_queries_hidden(host, self.kind, &key);
            }
        }
        fn vehicle_destroy(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::VehicleDestroyEvent<'_>,
        ) {
            self.destroys.fetch_add(1, Ordering::Relaxed);
        }
    }
    #[cfg(test)]
    struct ObserveSpillItem(Arc<SpillJoins>);
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ObserveSpillItem {
        fn entity_join_level(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityJoinLevelEvent<'_>,
        ) -> mod_api::Flow {
            if event.subject.id().get() == 71 {
                assert_eq!(
                    self.0.vehicle.fetch_add(1, Ordering::Relaxed),
                    0,
                    "the vehicle must not join again during its sweep"
                );
            }
            if event.kind == "minecraft:item" {
                if self.0.items.fetch_add(1, Ordering::Relaxed) == 0 {
                    let vehicle = host.entity(71).expect("contents drop before removal");
                    assert!(!vehicle.discard(host), "the spill must not reenter removal");
                } else {
                    assert!(
                        host.entity(71).is_none(),
                        "the vehicle item drops after removal"
                    );
                }
            }
            mod_api::Flow::Continue
        }
    }
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ObserveDestroyedVehicle {
        fn register(
            &self,
            registrar: &mut dyn mod_api::Registrar,
            _: &mod_api::RegistrationContext,
        ) {
            let key = registrar
                .register_attachment_type(mod_api::AttachmentDescriptor::new(
                    "vehicle_boundary:value",
                    || 0i32,
                ))
                .unwrap();
            *self.key.lock().unwrap() = Some(key);
        }

        fn entity_mount(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            if !event.mounting && event.entity == 72 {
                self.calls.fetch_add(1, Ordering::Relaxed);
                assert!(host.entity(event.vehicle).is_none());
                assert!(!host.commands().run_command(&format!(
                    "execute if entity @e[type=minecraft:{}]",
                    self.kind
                )));
                let key = self.key.lock().unwrap().clone().unwrap();
                let batch = mod_api::AttachmentQueries::capture(host, &key).unwrap();
                assert!(
                    batch
                        .query(&key)
                        .unwrap()
                        .iter()
                        .try_next()
                        .unwrap()
                        .is_none()
                );
                return mod_api::Flow::Cancel;
            }
            mod_api::Flow::Continue
        }
    }
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for CancelLive {
        fn entity_mount(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            if event.mounting {
                return mod_api::Flow::Continue;
            }
            assert_eq!(event.entity, 72);
            let n = self.count.fetch_add(1, Ordering::Relaxed);
            if self.cross_level {
                assert!(host.commands().run_command(&format!(
                    "execute in minecraft:the_nether run worldborder set {}",
                    37 + n
                )));
                assert!(
                    host.entity(72).is_some(),
                    "the source level is restored inside the callback"
                );
            }
            mod_api::Flow::Cancel
        }
    }
    #[cfg(test)]
    struct ReparentLater(Arc<AtomicUsize>);
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ReparentLater {
        fn entity_mount(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            if !event.mounting && event.entity == 73 {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
            if !event.mounting && event.entity == 72 {
                let later = host.entity(73).unwrap();
                let replacement = host.entity(74).unwrap();
                assert!(later.start_riding(host, replacement, true).is_ok());
                return mod_api::Flow::Cancel;
            }
            mod_api::Flow::Continue
        }
    }
    #[cfg(test)]
    struct ReparentSelf(Arc<AtomicUsize>);
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ReparentSelf {
        fn entity_mount(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            if !event.mounting && event.entity == 72 && event.vehicle == 71 {
                self.0.fetch_add(1, Ordering::Relaxed);
                host.entity(71).unwrap().discard(host);
                let rider = host.entity(72).unwrap();
                let replacement = host.entity(74).unwrap();
                assert!(rider.start_riding(host, replacement, true).is_ok());
            }
            mod_api::Flow::Continue
        }
    }
    #[cfg(test)]
    struct ReviewKillOnMount(Arc<AtomicBool>);
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ReviewKillOnMount {
        fn entity_mount(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            if event.mounting && self.0.load(Ordering::Relaxed) {
                host.entity(event.vehicle).unwrap().discard(host);
            }
            mod_api::Flow::Continue
        }
    }

    use super::*;

    use sunrise_gameplay::game::server_side::minecarts_server::CartHit;
    use sunrise_gameplay_common::game::{
        minecarts::CartKind, test_fixtures::fixture_resident_column,
    };

    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    fn discard_during_dismount(cart: bool) {
        let count = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "discard_vehicle_on_dismount",
            Box::new(DiscardVehicleOnDismount(count.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    for column in [(0, 0), (0, 1)] {
                        fixture_resident_column(&mut lp.common.lv.world, column);
                    }
                    let at = Vec3::new(10.0, 200.0, 20.0);
                    if cart {
                        let cart = Minecart::new(CartKind::Rideable, at);
                        admit_cart(game, lp, 71, cart, at);
                    } else {
                        admit_boat(game, lp, 71, Boat::new("oak".into(), at, 0.0), at);
                    }
                    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                    let rider = Mob::new(kind.clone(), 0.0);
                    admit_mob(game, lp, 72, rider, Vec3::new(2.0, 190.0, 3.0));
                    seat(game, lp, 72, 71);
                    move_to(game, lp, 72, Vec3::new(2.0, 190.0, 3.0));
                    let rider = game.entity(lp, 72).unwrap();
                    game.entity_stop_riding(lp, rider);
                    assert_eq!(
                        count.load(Ordering::Relaxed),
                        1,
                        "nested removal must not dispatch the same in-flight dismount twice"
                    );
                    assert_eq!(game.side_entity_vehicle(lp, 72), Some(71));
                    assert_eq!(mob_position(lp, 72), Vec3::new(2.0, 190.0, 3.0));
                    game.native_removals_flush(lp);
                    assert_eq!(
                        count.load(Ordering::Relaxed),
                        1,
                        "deferred sweep must not notify again"
                    );
                    assert!(game.entity(lp, 71).is_none());
                    assert_eq!(
                        game.side_entity_vehicle(lp, 72),
                        None,
                        "removing a vehicle cuts every rider edge, a canceled dismount included"
                    );
                });
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn nested_vehicle_discard_notifies_a_boat_dismount_once() {
        discard_during_dismount(false);
    }
    #[test]
    #[ignore = "daily"]
    fn nested_vehicle_discard_notifies_a_cart_dismount_once() {
        discard_during_dismount(true);
    }
    fn with_vehicle_tree(
        cart: bool,
        test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
    ) {
        with_vehicle_tree_of(cart.then_some(CartKind::Rideable), false, test);
    }
    fn with_vehicle_tree_of(
        cart: Option<CartKind>,
        chest_boat: bool,
        test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
    ) {
        with_vehicle_tree_riding(cart, chest_boat, "minecraft:pig", test);
    }
    fn with_vehicle_tree_riding(
        cart: Option<CartKind>,
        chest_boat: bool,
        rider_kind: &str,
        test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
    ) {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.options.game_dir = Some(
                    std::env::var_os("SUNRISE_HOME")
                        .map(std::path::PathBuf::from)
                        .unwrap_or_else(std::env::temp_dir)
                        .join(format!("guard-{:?}", std::thread::current().id())),
                );
                {
                    let _fixture_root = game.options.game_dir.as_ref().unwrap().join("world");
                    game.server.session.install_fixture_root(_fixture_root);
                }
                for column in [(0, 0), (0, 1)] {
                    fixture_resident_column(&mut lp.common.lv.world, column);
                }
                let at = Vec3::new(10.0, 200.0, 20.0);
                if let Some(cart_kind) = cart {
                    admit_cart(game, lp, 71, Minecart::new(cart_kind, at), at);
                } else {
                    let boat = Boat::new("oak".into(), at, 0.0);
                    let boat = if chest_boat { boat.with_chest() } else { boat };
                    admit_boat(game, lp, 71, boat, at);
                }
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let kind = game.res.mob_types().get(rider_kind).unwrap().clone();
                let rider = Mob::new(kind, 0.0);
                admit_mob(game, lp, 72, rider, Vec3::new(2.0, 190.0, 3.0));
                let child = Mob::new(pig, 0.0);
                let mut child_base = mob_base(game, 73, &child, Vec3::ZERO);
                child_base.tick_count = 19;
                game.admit_new_mob(lp, child_base, ColdBase::new(), child);
                seat(game, lp, 72, 71);
                seat(game, lp, 73, 72);
                move_to(game, lp, 72, Vec3::new(2.0, 190.0, 3.0));
                move_to(game, lp, 73, Vec3::ZERO);
                // Destruction drops must not reuse the removed vehicle's ID.
                game.server.next_entity = game.server.next_entity.max(73);
            });
            test(game);
        });
    }
    #[test]
    #[ignore = "daily"]
    fn guest_vehicle_tick_retries_canceled_removed_vehicle_without_losing_edge() {
        for cart in [false, true] {
            let cancel = Arc::new(AtomicBool::new(true));
            let calls = Arc::new(AtomicUsize::new(0));
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "cancel_guest_dismount",
                Box::new(CancelPlayerDismount {
                    cancel: cancel.clone(),
                    calls: calls.clone(),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_vehicle_tree(cart, |game| {
                    game.with_turn(|game, lp| {
                        let vehicle_key = entity_key(lp, 71).unwrap();
                        lp.common.lv.bodies.mobs = Default::default();
                        sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                        let vehicle = if cart {
                            Target::Cart(71)
                        } else {
                            Target::Boat(71)
                        };
                        assert!(game.start_riding_target(lp, Target::Guest(1), vehicle, true));
                        if cart {
                            game.hurt_cart(lp, vehicle_key, 5.0, false, false, CartHit::default());
                        } else {
                            assert!(game.hurt_boat(lp, vehicle_key, 5.0, false));
                        }
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                        assert_eq!(game.side_guest_vehicle(lp, 1), None);
                        game.guest_vehicle_tick(lp, 1);
                        assert_eq!(
                            calls.load(Ordering::Relaxed),
                            1,
                            "a removed vehicle's dismount is never retried"
                        );
                        assert_eq!(game.side_guest_vehicle(lp, 1), None);
                    });
                });
            });
        }
    }
    #[test]
    #[ignore = "daily"]
    fn canceled_dismount_keeps_callback_reposition_for_later_removed_vehicle_dismount() {
        for cart in [false, true] {
            let calls = Arc::new(AtomicUsize::new(0));
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "reposition_passenger",
                Box::new(RepositionCanceledPassenger(calls.clone())),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_vehicle_tree(cart, |game| {
                    game.with_turn(|game, lp| {
                        let vehicle_key = entity_key(lp, 71).unwrap();
                        sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                        game.build_registries();
                        game.set_allow_commands(true);
                        if cart {
                            game.hurt_cart(lp, vehicle_key, 5.0, false, false, CartHit::default());
                        } else {
                            assert!(game.hurt_boat(lp, vehicle_key, 5.0, false));
                        }
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                        assert_eq!(game.side_entity_vehicle(lp, 72), None);
                        assert_eq!(mob_position(lp, 72), Vec3::new(30.5, 180.0, 40.5));
                        game.dismount_mob(lp, 72);
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                        assert_eq!(mob_position(lp, 72), Vec3::new(30.5, 180.0, 40.5));
                    });
                });
            });
        }
    }
    #[test]
    #[ignore = "daily"]
    fn destroyed_vehicle_is_already_invisible_inside_dismount_callback() {
        for cart in [false, true] {
            let calls = Arc::new(AtomicUsize::new(0));
            let kind = if cart { "minecart" } else { "oak_boat" };
            let key_slot = VehicleKeySlot::default();
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "vehicle_boundary",
                Box::new(ObserveDestroyedVehicle {
                    kind,
                    calls: calls.clone(),
                    key: key_slot.clone(),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_vehicle_tree(cart, |game| {
                    game.with_turn(|game, lp| {
                        let vehicle_key = entity_key(lp, 71).unwrap();
                        let key = key_slot
                            .lock()
                            .unwrap()
                            .clone()
                            .expect("ObserveDestroyedVehicle registered");
                        sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                        game.native_level_opened(lp, sunrise_gameplay_common::game::Dim::Overworld);
                        game.build_registries();
                        game.set_allow_commands(true);
                        set_vehicle_test_attachment(game, lp, &key);
                        let batch = mod_api::AttachmentQueries::capture(
                            &sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            &key,
                        )
                        .unwrap();
                        let query = batch.query(&key).unwrap();
                        let mut rows = query.iter();
                        assert!(rows.try_next().unwrap().is_some());
                        assert!(rows.try_next().unwrap().is_none());
                        if cart {
                            game.hurt_cart(lp, vehicle_key, 5.0, false, false, CartHit::default());
                        } else {
                            assert!(game.hurt_boat(lp, vehicle_key, 5.0, false));
                        }
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                        assert_eq!(game.side_entity_vehicle(lp, 72), None);
                    });
                });
            });
        }
    }
    #[test]
    #[ignore = "daily"]
    fn retained_vehicle_is_not_visible_to_selectors_or_attachment_queries() {
        for cart in [false, true] {
            let cancel = Arc::new(AtomicBool::new(true));
            let calls = Arc::new(AtomicUsize::new(0));
            let key_slot = VehicleKeySlot::default();
            let mods: mod_api::Mods = vec![
                mod_api::ModEntry::new(
                    "cancel_visibility",
                    Box::new(CancelUntilAllowed { cancel, calls }),
                ),
                mod_api::ModEntry::new(
                    "vehicle_boundary",
                    Box::new(VehicleValueMod(key_slot.clone())),
                ),
            ]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_vehicle_tree(cart, |game| {
                    game.with_turn(|game, lp| {
                        let vehicle_key = entity_key(lp, 71).unwrap();
                    let key = key_slot
                        .lock()
                        .unwrap()
                        .clone()
                        .expect("VehicleValueMod registered");
                    game.native_level_opened(lp, sunrise_gameplay_common::game::Dim::Overworld);
                    game.build_registries();
                    game.set_allow_commands(true);
                    super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                        game,
                        lp, sunrise_core::position::ChunkPos::new(0, 0),
                    );
                    let kind = if cart { "minecart" } else { "oak_boat" };
                    let command = format!("execute if entity @e[type=minecraft:{kind}]");
                    assert!(game.run_command(lp, &command));
                    set_vehicle_test_attachment(game, lp, &key);
                    let batch = mod_api::AttachmentQueries::capture(&sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, &key).unwrap();
                    assert!(
                        batch
                            .query(&key)
                            .unwrap()
                            .iter()
                            .try_next()
                            .unwrap()
                            .is_some()
                    );
                    let vehicle = game.entity(lp, 71).unwrap();
                    if cart {
                        game.hurt_cart(lp, vehicle_key, 5.0, false, false, CartHit::default());
                    } else {
                        assert!(game.hurt_boat(lp, vehicle_key, 5.0, false));
                    }
                    assert!(game.entity(lp, 71).is_none());
                    assert!(game.native_entity_target(lp, vehicle).is_none());
                    assert_eq!(
                        game.entity_visit_passengers(lp, vehicle, &mut |_| panic!(
                            "stale vehicle was visited"
                        )),
                        Err(mod_api::EntityReadError::Stale)
                    );
                    assert!(!game.run_command(lp, &command));
                    let batch = mod_api::AttachmentQueries::capture(&sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, &key).unwrap();
                    assert!(
                        batch
                            .query(&key)
                            .unwrap()
                            .iter()
                            .try_next()
                            .unwrap()
                            .is_none()
                    );
                });
                });
            });
        }
    }
    #[test]
    #[ignore = "daily"]
    fn resident_passenger_can_later_leave_removed_vehicle_via_native_handle() {
        for cart in [false, true] {
            let cancel = Arc::new(AtomicBool::new(true));
            let calls = Arc::new(AtomicUsize::new(0));
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "cancel_resident",
                Box::new(CancelUntilAllowed {
                    cancel: cancel.clone(),
                    calls: calls.clone(),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_vehicle_tree(cart, |game| {
                    game.with_turn(|game, lp| {
                        let vehicle_key = entity_key(lp, 71).unwrap();
                        let vehicle = game.entity(lp, 71).unwrap();
                        let rider = game.entity(lp, 72).unwrap();
                        if cart {
                            game.hurt_cart(lp, vehicle_key, 5.0, false, false, CartHit::default());
                        } else {
                            assert!(game.hurt_boat(lp, vehicle_key, 5.0, false));
                        }
                        assert!(game.native_entity_target(lp, vehicle).is_none());
                        assert_eq!(game.entity_is_passenger(lp, rider), Some(false));
                        assert_eq!(game.entity_vehicle(lp, rider), None);
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                        assert!(!game.entity_stop_riding(lp, rider));
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                        assert_eq!(mob_position(lp, 72), Vec3::new(2.0, 190.0, 3.0));
                    });
                });
            });
        }
    }
    #[test]
    #[ignore = "daily"]
    fn destruction_preserves_later_rider_reparenting_without_an_extra_notification() {
        for mode in 0..5 {
            let cart = mode >= 2;
            let count = Arc::new(AtomicUsize::new(0));
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "reparent_cleanup",
                Box::new(ReparentLater(count.clone())),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                let cart_kind = cart.then_some(if mode == 4 {
                    CartKind::Tnt
                } else {
                    CartKind::Rideable
                });
                with_vehicle_tree_of(cart_kind, false, |game| {
                    game.with_turn(|game, lp| {
                        let vehicle_key = entity_key(lp, 71).unwrap();
                        fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                        fixture_resident_column(&mut lp.common.lv.world, (0, 1));
                        let vehicle = if cart {
                            Target::Cart(71)
                        } else {
                            Target::Boat(71)
                        };
                        assert!(game.start_riding_target(lp, Target::Mob(73), vehicle, true));
                        let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                        admit_mob(game, lp, 74, Mob::new(kind, 0.0), Vec3::ZERO);
                        count.store(0, Ordering::Relaxed);
                        match mode {
                            0 => {
                                assert!(game.kill_target_in_level(
                                    lp,
                                    sunrise_gameplay_common::game::commands_common::Target::Boat(
                                        71
                                    ),
                                ));
                            }
                            1 => {
                                assert!(game.hurt_boat(lp, vehicle_key, 5.0, false));
                            }
                            2 => {
                                assert!(game.kill_target_in_level(
                                    lp,
                                    sunrise_gameplay_common::game::commands_common::Target::Cart(
                                        71
                                    ),
                                ));
                            }
                            3 => game.hurt_cart(
                                lp,
                                vehicle_key,
                                5.0,
                                false,
                                false,
                                CartHit::default(),
                            ),
                            _ => {
                                game.arrow_hits_cart(
                                    lp,
                                    vehicle_key,
                                    1.0,
                                    Vec3::ZERO,
                                    true,
                                    false,
                                    None,
                                    None,
                                );
                            }
                        }
                        assert_eq!(game.side_entity_vehicle(lp, 72), None);
                        assert_eq!(game.side_entity_vehicle(lp, 73), Some(74));
                        assert_eq!(
                            count.load(Ordering::Relaxed),
                            1,
                            "only deliberate reparenting dismounts the later rider"
                        );
                        game.native_removals_flush(lp);
                        assert_eq!(game.side_entity_vehicle(lp, 73), Some(74));
                        assert_eq!(count.load(Ordering::Relaxed), 1);
                        assert!(lp.common.lv.persist.mount_notifications.is_empty());
                    });
                });
            });
        }
    }
    #[test]
    #[ignore = "daily"]
    fn removed_vehicle_resident_retry_requires_an_eligible_uncanceled_entity_tick() {
        for cart in [false, true] {
            let cancel_mount = Arc::new(AtomicBool::new(true));
            let cancel_tick = Arc::new(AtomicBool::new(true));
            let calls = Arc::new(AtomicUsize::new(0));
            let mods: mod_api::Mods = vec![
                mod_api::ModEntry::new(
                    "cancel_mount",
                    Box::new(CancelUntilAllowed {
                        cancel: cancel_mount.clone(),
                        calls: calls.clone(),
                    }),
                ),
                mod_api::ModEntry::new(
                    "cancel_tick",
                    Box::new(CancelPassengerTick(cancel_tick.clone())),
                ),
            ]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_vehicle_tree(cart, |game| {
                    game.with_turn(|game, lp| {
                        let vehicle_key = entity_key(lp, 71).unwrap();
                        game.server.settings.simulation_distance = 4;
                        game.server.settings.render_distance = 12;
                        game.hold_console_body(
                            lp,
                            Box::new(sunrise_sim::motion::PlayerMotion::new(
                                game.motion,
                                Vec3::new(8.5, 200.0, 8.5),
                            )),
                        );
                        super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                            game,
                            lp,
                            sunrise_core::position::ChunkPos::new(0, 0),
                        );
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((8, 0), Arc::new(sunrise_level::chunk::Chunk::empty(8, 0)));
                        game.update_chunk_tickets(lp);
                        assert!(game.entity_ticking_area(lp)(2, 3));
                        assert!(!game.entity_ticking_area(lp)(136, 3));
                        hurt_vehicle(game, lp, vehicle_key, cart);
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                        assert_eq!(game.side_entity_vehicle(lp, 72), None);
                        cancel_mount.store(false, Ordering::Relaxed);
                        move_to(game, lp, 72, Vec3::new(136.0, 190.0, 3.0));
                        game.tick_entities_walk(lp, true).unwrap();
                        assert_eq!(
                            calls.load(Ordering::Relaxed),
                            1,
                            "non-ticking resident must not notify"
                        );
                        move_to(game, lp, 72, Vec3::new(2.0, 190.0, 3.0));
                        game.tick_entities_walk(lp, true).unwrap();
                        assert_eq!(
                            calls.load(Ordering::Relaxed),
                            1,
                            "canceled Pre must not notify"
                        );
                        cancel_tick.store(false, Ordering::Relaxed);
                        game.tick_entities_walk(lp, true).unwrap();
                        game.tick_entities_walk(lp, true).unwrap();
                        assert_eq!(
                            calls.load(Ordering::Relaxed),
                            1,
                            "an eligible tick must not replay the dismount"
                        );
                        assert_eq!(game.side_entity_vehicle(lp, 72), None);
                    });
                });
            });
        }
    }
    #[test]
    #[ignore = "daily"]
    fn removed_vehicle_is_owned_by_canceled_player_until_player_leaves() {
        for cart in [false, true] {
            let cancel = Arc::new(AtomicBool::new(true));
            let calls = Arc::new(AtomicUsize::new(0));
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "cancel_player_dismount",
                Box::new(CancelPlayerDismount {
                    cancel: cancel.clone(),
                    calls: calls.clone(),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_vehicle_tree(cart, |game| {
                    game.with_turn(|game, lp| {
                        let vehicle_key = entity_key(lp, 71).unwrap();
                        fixture_resident_column(&mut lp.common.lv.world, (0, 1));
                        lp.common.lv.bodies.mobs = Default::default();
                        game.hold_console_body(
                            lp,
                            Box::new(sunrise_sim::motion::PlayerMotion::new(
                                game.motion,
                                Vec3::new(2.0, 190.0, 3.0),
                            )),
                        );
                        sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                            game, lp, 70, 70,
                        );
                        let vehicle_target = if cart {
                            Target::Cart(71)
                        } else {
                            Target::Boat(71)
                        };
                        assert!(game.start_riding_target(lp, Target::Player, vehicle_target, true));
                        let vehicle = game.entity(lp, 71).unwrap();
                        hurt_vehicle(game, lp, vehicle_key, cart);
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                        assert_eq!(game.side_player_vehicle(lp), None);
                        assert!(game.native_entity_target(lp, vehicle).is_none());
                        assert_eq!(
                            game.entity_visit_passengers(lp, vehicle, &mut |_| panic!(
                                "stale vehicle was visited"
                            )),
                            Err(mod_api::EntityReadError::Stale)
                        );
                        game.stop_riding(lp);
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                        assert_eq!(game.side_player_vehicle(lp), None);
                    });
                });
            });
        }
    }
    fn hurt_vehicle(game: &mut Game<'_>, lp: &mut Turn, key: EntityKey, cart: bool) {
        if cart {
            game.hurt_cart(lp, key, 5.0, false, false, CartHit::default());
        } else {
            assert!(game.hurt_boat(lp, key, 5.0, false));
        }
    }
    #[test]
    #[ignore = "daily"]
    fn every_vehicle_removal_boundary_hides_queries_and_retires_once() {
        // Damage, burning TNT, command kill and deferred removal share one visibility contract.
        for mode in 0..9 {
            let cart = matches!(mode, 1 | 2 | 4 | 6 | 8);
            let kind = if mode == 2 {
                "tnt_minecart"
            } else if cart {
                "minecart"
            } else {
                "oak_boat"
            };
            let cancel = Arc::new(AtomicBool::new(true));
            let mounts = Arc::new(AtomicUsize::new(0));
            let leaves = Arc::new(AtomicUsize::new(0));
            let destroys = Arc::new(AtomicUsize::new(0));
            let key_slot = VehicleKeySlot::default();
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "vehicle_boundary",
                Box::new(RemovalBoundaryObserver {
                    kind,
                    cancel: cancel.clone(),
                    mounts: mounts.clone(),
                    leaves: leaves.clone(),
                    destroys: destroys.clone(),
                    key: key_slot.clone(),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                let cart_kind = cart.then_some(if mode == 2 {
                    CartKind::Tnt
                } else {
                    CartKind::Rideable
                });
                with_vehicle_tree_of(cart_kind, false, |game| {
                    game.with_turn(|game, lp| {
                        let vehicle_key = entity_key(lp, 71).unwrap();
                        fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                        fixture_resident_column(&mut lp.common.lv.world, (0, 1));
                        let key = key_slot
                            .lock()
                            .unwrap()
                            .clone()
                            .expect("RemovalBoundaryObserver registered");
                        sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                        game.native_level_opened(lp, sunrise_gameplay_common::game::Dim::Overworld);
                        game.build_registries();
                        game.set_allow_commands(true);
                        set_vehicle_test_attachment(game, lp, &key);
                        let vehicle = game.entity(lp, 71).unwrap();
                        let uuid = [160, 0, 0, 71];
                        let holder = sunrise_sim::save::uuid_text(uuid);
                        assert_eq!(game.uuid_for(lp, 71), uuid);
                        game.score.board.set(&holder, "boundary", 7);
                        assert!(game.native_joins_flush(lp, false, 0));
                        match mode {
                            0 => {
                                assert!(game.hurt_boat(lp, vehicle_key, 5.0, false));
                            }
                            1 => game.hurt_cart(
                                lp,
                                vehicle_key,
                                5.0,
                                false,
                                false,
                                CartHit::default(),
                            ),
                            2 => {
                                game.arrow_hits_cart(
                                    lp,
                                    vehicle_key,
                                    1.0,
                                    Vec3::ZERO,
                                    true,
                                    false,
                                    None,
                                    None,
                                );
                            }
                            3 | 4 => {
                                assert!(
                                    game.run_command(
                                        lp,
                                        &format!("kill @e[type=minecraft:{kind}]")
                                    )
                                );
                            }
                            5 | 6 => {
                                assert!(vehicle.discard(
                                    &mut sunrise_gameplay::game::server_side::ServerAt {
                                        g: game,
                                        lp
                                    }
                                ));
                            }
                            _ => {
                                assert!(game.entity_remove(
                                    lp,
                                    vehicle,
                                    mod_api::RemovalReason::Killed
                                ));
                            }
                        }
                        assert_vehicle_queries_hidden(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            kind,
                            &key,
                        );
                        assert!(game.entity_position(lp, vehicle).is_none());
                        assert_eq!(
                            game.entity_visit_passengers(lp, vehicle, &mut |_| panic!(
                                "stale vehicle was visited"
                            )),
                            Err(mod_api::EntityReadError::Stale)
                        );
                        assert!(game.vehicle_by_uuid(lp, uuid).is_none());
                        if !cart {
                            assert!(game.boat_by_uuid(lp, uuid).is_none());
                        }
                        assert!(!vehicle.discard(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        ));
                        assert!(game.score.board.score(&holder, "boundary").is_none());
                        game.score.board.set(&holder, "boundary", 11);
                        for _ in 0..3 {
                            game.native_removals_flush(lp);
                            game.native_leaves_flush(lp);
                            assert_vehicle_queries_hidden(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                                kind,
                                &key,
                            );
                            assert_eq!(mounts.load(Ordering::Relaxed), 1);
                            assert_eq!(leaves.load(Ordering::Relaxed), 1);
                            assert_eq!(destroys.load(Ordering::Relaxed), usize::from(mode < 2));
                            assert_eq!(game.side_entity_vehicle(lp, 72), None);
                            assert!(lp.common.lv.persist.mount_notifications.is_empty());
                            game.prune_entity_memory(lp);
                            assert_eq!(
                                game.score
                                    .board
                                    .score(&holder, "boundary")
                                    .map(|score| score.value),
                                Some(11)
                            );
                        }
                        assert_eq!(
                            game.score
                                .board
                                .score(&holder, "boundary")
                                .map(|score| score.value),
                            Some(11)
                        );
                        game.score_destroyed_entities(lp);
                        assert_eq!(
                            game.score
                                .board
                                .score(&holder, "boundary")
                                .map(|score| score.value),
                            Some(11)
                        );
                        assert_eq!(game.entity_uuid_in_level(lp, 71), None);
                        assert!(!game.entity_attachments.contains_key(&71));
                        game.native_removals_flush(lp);
                        game.dismount_mob(lp, 72);
                        assert_vehicle_queries_hidden(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            kind,
                            &key,
                        );
                        assert_eq!(mounts.load(Ordering::Relaxed), 1);
                        assert_eq!(leaves.load(Ordering::Relaxed), 1);
                        assert_eq!(destroys.load(Ordering::Relaxed), usize::from(mode < 2));
                        assert_eq!(
                            game.score
                                .board
                                .score(&holder, "boundary")
                                .map(|score| score.value),
                            Some(11)
                        );
                    });
                });
            });
        }
    }
    #[test]
    #[ignore = "daily"]
    fn retained_destroyed_vehicle_spills_contents_exactly_once() {
        for cart in [false, true] {
            for mode in 0..3 {
                let cancel = Arc::new(AtomicBool::new(true));
                let calls = Arc::new(AtomicUsize::new(0));
                let joins = Arc::new(SpillJoins::default());
                let mods: mod_api::Mods = vec![
                    mod_api::ModEntry::new(
                        "cancel_spilling_vehicle",
                        Box::new(CancelUntilAllowed {
                            cancel: cancel.clone(),
                            calls: calls.clone(),
                        }),
                    ),
                    mod_api::ModEntry::new(
                        "observe_spill",
                        Box::new(ObserveSpillItem(joins.clone())),
                    ),
                ]
                .into();
                mod_platform::testing::with_mods(mods, || {
                    with_vehicle_tree_of(cart.then_some(CartKind::Rideable), !cart, |game| {
                        game.with_turn(|game, lp| {
                            let vehicle_key = entity_key(lp, 71).unwrap();
                            fixture_resident_column(&mut lp.common.lv.world, (0, 1));
                            game.server.next_entity = game.server.next_entity.max(100);
                            let items = vec![Some(sunrise_items::items::ItemStack::new(
                                "minecraft:diamond",
                                5,
                            ))];
                            if cart {
                                lp.common
                                    .lv
                                    .bodies
                                    .carts
                                    .get_mut(vehicle_key)
                                    .unwrap()
                                    .items = items;
                            } else {
                                lp.common
                                    .lv
                                    .bodies
                                    .boats
                                    .get_mut(vehicle_key)
                                    .unwrap()
                                    .items = items;
                            }
                            game.native_joins_flush(lp, false, 0);
                            assert_eq!(joins.vehicle.load(Ordering::Relaxed), 1);
                            match mode {
                                0 => hurt_vehicle(game, lp, vehicle_key, cart),
                                1 => {
                                    assert!(game.kill_target_in_level(lp, if cart {
                                    sunrise_gameplay_common::game::commands_common::Target::Cart(71)
                                } else {
                                    sunrise_gameplay_common::game::commands_common::Target::Boat(71)
                                }));
                                }
                                _ => {
                                    assert!(game.entity(lp, 71).unwrap().discard(
                                        &mut sunrise_gameplay::game::server_side::ServerAt {
                                            g: game,
                                            lp
                                        }
                                    ));
                                }
                            }
                            game.native_removals_flush(lp);
                            let diamonds = |lp: &Turn| -> u32 {
                                lp.common
                                    .lv
                                    .bodies
                                    .items
                                    .iter()
                                    .filter(|(_, item)| {
                                        item.stack.item.as_ref() == "minecraft:diamond"
                                    })
                                    .map(|(_, item)| item.stack.count)
                                    .sum()
                            };
                            assert_eq!(diamonds(lp), 5);
                            assert!(joins.items.load(Ordering::Relaxed) > 0);
                            assert_eq!(calls.load(Ordering::Relaxed), 1);
                            for _ in 0..2 {
                                game.native_removals_flush(lp);
                                game.prune_entity_memory(lp);
                                assert_eq!(diamonds(lp), 5);
                            }
                            game.dismount_mob(lp, 72);
                            game.native_removals_flush(lp);
                            assert_eq!(diamonds(lp), 5);
                            assert_eq!(calls.load(Ordering::Relaxed), 1);
                        });
                    });
                });
            }
        }
    }
    #[test]
    #[ignore = "daily"]
    fn destroyed_vehicles_preserve_canceled_rejected_edges_until_explicit_dismount() {
        for mode in 0..3 {
            let cancel = Arc::new(AtomicBool::new(true));
            let calls = Arc::new(AtomicUsize::new(0));
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "cancel_destroyed_vehicle",
                Box::new(CancelUntilAllowed {
                    cancel: cancel.clone(),
                    calls: calls.clone(),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                let cart_kind = (mode != 0).then_some(if mode == 2 {
                    CartKind::Tnt
                } else {
                    CartKind::Rideable
                });
                with_vehicle_tree_of(cart_kind, false, |game| {
                    game.with_turn(|game, lp| {
                        let vehicle_key = entity_key(lp, 71).unwrap();
                        let uuid = [160, 0, 0, 71];
                        let holder = sunrise_sim::save::uuid_text(uuid);
                        assert_eq!(game.uuid_for(lp, 71), uuid);
                        game.score.board.set(&holder, "retained", 7);
                        if mode == 0 {
                            assert!(game.hurt_boat(lp, vehicle_key, 5.0, false));
                        } else if mode == 1 {
                            game.hurt_cart(lp, vehicle_key, 5.0, false, false, CartHit::default());
                        } else {
                            game.arrow_hits_cart(
                                lp,
                                vehicle_key,
                                1.0,
                                Vec3::ZERO,
                                true,
                                false,
                                None,
                                None,
                            );
                        }
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                        assert!(game.entity(lp, 71).is_none());
                        assert!(game.entity(lp, 73).is_some());
                        assert!(game.score.board.score(&holder, "retained").is_none());
                        game.score.board.set(&holder, "retained", 11);
                        game.score_destroyed_entities(lp);
                        assert_eq!(
                            game.score.board.score(&holder, "retained").map(|s| s.value),
                            Some(11)
                        );
                        assert_eq!(game.side_entity_vehicle(lp, 72), None);
                        assert_eq!(game.side_entity_vehicle(lp, 73), Some(72));
                        assert_eq!(mob_position(lp, 73), Vec3::ZERO);
                        game.dismount_mob(lp, 72);
                        assert_eq!(calls.load(Ordering::Relaxed), 1);
                        assert_eq!(game.side_entity_vehicle(lp, 72), None);
                    });
                });
            });
        }
    }
    #[test]
    #[ignore = "daily"]
    fn removed_vehicle_dismount_snaps_each_recursive_multiseat_passenger() {
        for cart in [false, true] {
            let cancel = Arc::new(AtomicBool::new(false));
            let calls = Arc::new(AtomicUsize::new(0));
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "allow_multiseat",
                Box::new(CancelUntilAllowed {
                    cancel: cancel.clone(),
                    calls,
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                let cart_kind = cart.then_some(CartKind::Rideable);
                with_vehicle_tree_riding(cart_kind, false, "minecraft:camel", |game| {
                    game.with_turn(|game, lp| {
                        let vehicle_key = entity_key(lp, 71).unwrap();
                        let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                        let second = Mob::new(pig.clone(), 0.0);
                        admit_mob(game, lp, 74, second, Vec3::ZERO);
                        seat(game, lp, 74, 72);
                        let grandchild = Mob::new(pig, 0.0);
                        admit_mob(game, lp, 75, grandchild, Vec3::ZERO);
                        seat(game, lp, 75, 73);
                        hurt_vehicle(game, lp, vehicle_key, cart);
                        assert_eq!(game.side_entity_vehicle(lp, 72), None);
                        let parent = mob_position(lp, 72);
                        let front = mob_position(lp, 73);
                        let back = mob_position(lp, 74);
                        let grandchild = mob_position(lp, 75);
                        // Camel.getPassengerAttachmentPoint: seats follow boarding order at z +0.7/-0.5.
                        assert!((front.z - parent.z - 0.7).abs() < 1e-6);
                        assert!((back.z - parent.z + 0.5).abs() < 1e-6);
                        assert_eq!(grandchild.x, front.x);
                        assert_eq!(grandchild.z, front.z);
                        assert!((grandchild.y - front.y - 0.86875).abs() < 1e-6);
                    });
                });
            });
        }
    }
    #[test]
    #[ignore = "daily"]
    fn kill_and_discard_notify_rejected_edges_once_without_changing_membership() {
        for cart in [false, true] {
            for discard in [false, true] {
                let count = Arc::new(AtomicUsize::new(0));
                let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                    "cancel_cleanup",
                    Box::new(CancelLive {
                        count: count.clone(),
                        cross_level: false,
                    }),
                )]
                .into();
                mod_platform::testing::with_mods(mods, || {
                    with_vehicle_tree(cart, |game| {
                        game.with_turn(|game, lp| {
                            if discard {
                                assert!(game.entity(lp, 71).unwrap().discard(
                                    &mut sunrise_gameplay::game::server_side::ServerAt {
                                        g: game,
                                        lp
                                    }
                                ));
                            } else {
                                game.kill_target_in_level(lp, if cart {
                                sunrise_gameplay_common::game::commands_common::Target::Cart(71)
                            } else {
                                sunrise_gameplay_common::game::commands_common::Target::Boat(71)
                            });
                            }
                            game.native_removals_flush(lp);
                            assert_eq!(count.load(Ordering::Relaxed), 1);
                            assert!(game.entity(lp, 71).is_none());
                            assert_eq!(game.side_entity_vehicle(lp, 72), None);
                            assert_eq!(mob_position(lp, 72), Vec3::new(2.0, 190.0, 3.0));
                            let child_key = entity_key(lp, 73).unwrap();
                            assert_eq!(game.side_entity_vehicle(lp, 73), Some(72));
                            assert_eq!(lp.common.lv.store.base(child_key).unwrap().tick_count, 19);
                            assert_eq!(mob_position(lp, 73), Vec3::ZERO);
                            assert!(game.entity(lp, 73).is_some());
                            assert!(lp.common.lv.persist.mount_notifications.is_empty());
                            game.native_removals_flush(lp);
                            assert_eq!(count.load(Ordering::Relaxed), 1);
                        });
                    });
                });
            }
        }
    }
    fn live_cancels(cross_level: bool) {
        let count = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "live_cancel",
            Box::new(CancelLive {
                count: count.clone(),
                cross_level,
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(false, |game| {
                game.with_turn(|game, lp| {
                    if cross_level {
                        // The console service requires an active server hub.
                        sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                        game.build_registries();
                        game.set_allow_commands(true);
                        assert!(game.run_command(lp, "worldborder set 1000"));
                    }
                    let rider = game.entity(lp, 72).unwrap();
                    for n in 1..=2 {
                        assert!(!game.entity_stop_riding(lp, rider));
                        assert_eq!(count.load(Ordering::Relaxed), n);
                        assert_eq!(game.side_entity_vehicle(lp, 72), Some(71));
                        assert_eq!(mob_position(lp, 72), Vec3::new(2.0, 190.0, 3.0));
                        assert!(lp.common.lv.persist.mount_notifications.is_empty());
                        assert_eq!(
                            lp.common.lv.dim(),
                            sunrise_gameplay_common::game::Dim::Overworld
                        );
                    }
                    if cross_level {
                        assert_eq!(lp.common.lv.border.size(), 1000.0);
                        assert_eq!(
                            game.server
                                .levels
                                .0
                                .home(sunrise_gameplay_common::game::Dim::Nether)
                                .map(|l| &l.common.border)
                                .unwrap()
                                .size(),
                            38.0
                        );
                        game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                            .unwrap();
                        assert!(lp.common.lv.persist.mount_notifications.is_empty());
                        game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                            .unwrap();
                        assert!(lp.common.lv.persist.mount_notifications.is_empty());
                    }
                })
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn independent_live_cancellations_both_notify_and_retain_the_relationship() {
        live_cancels(false);
    }
    #[test]
    #[ignore = "daily"]
    fn scoped_cross_level_callbacks_restore_context_and_clear_notification_keys() {
        live_cancels(true);
    }
    #[test]
    #[ignore = "daily"]
    fn review_cycle_through_a_mounted_rider_is_refused() {
        with_vehicle_tree(false, |game| {
            game.with_turn(|game, lp| {
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                admit_mob(game, lp, 74, Mob::new(kind, 0.0), Vec3::ZERO);
                seat(game, lp, 72, 74);
                assert!(
                    !game.start_riding_target(
                        lp,
                        sunrise_gameplay_common::game::commands_common::Target::Mob(74),
                        sunrise_gameplay_common::game::commands_common::Target::Mob(73),
                        true
                    ),
                    "cycle through a mounted rider must be rejected"
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn dismount_preserves_its_own_riders_callback_replacement() {
        let count = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "reparent_self",
            Box::new(ReparentSelf(count.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(false, |game| {
                game.with_turn(|game, lp| {
                    let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                    admit_mob(game, lp, 74, Mob::new(kind, 0.0), Vec3::ZERO);
                    game.dismount_mob(lp, 72);
                    assert_eq!(game.side_entity_vehicle(lp, 72), Some(74));
                    assert_eq!(game.mob_passenger_ids(lp, 74), vec![72]);
                    assert!(
                        !game
                            .seated_passengers(lp, 71)
                            .iter()
                            .any(|(_, id, _)| *id == 72)
                    );
                    assert_eq!(count.load(Ordering::Relaxed), 1);
                    assert!(lp.common.lv.persist.mount_notifications.is_empty());
                });
            })
        });
    }
    #[test]
    #[ignore = "daily"]
    fn review_mount_callback_must_not_link_removed_vehicle() {
        let armed = Arc::new(AtomicBool::new(false));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "review",
            Box::new(ReviewKillOnMount(armed.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_vehicle_tree(false, |game| {
                game.with_turn(|game, lp| {
                    let rider = game.entity(lp, 72).unwrap();
                    assert!(game.entity_stop_riding(lp, rider));
                    armed.store(true, Ordering::Relaxed);
                    let ok = game.start_riding_target(
                        lp,
                        sunrise_gameplay_common::game::commands_common::Target::Mob(72),
                        sunrise_gameplay_common::game::commands_common::Target::Boat(71),
                        true,
                    );
                    assert!(!ok, "mount must refuse when callback removes vehicle");
                    assert_eq!(game.side_entity_vehicle(lp, 72), None);
                });
            })
        });
    }
}

#[cfg(test)]
pub(crate) mod rider_walk_tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

    fn tick_area(game: &mut Game<'_>, lp: &mut Turn) {
        sunrise_gameplay::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
            game,
            lp,
            sunrise_core::position::ChunkPos::new(0, 0),
        );
        game.build_registries();
        assert!(game.as_console(lp, |g, turn| g.run_command(turn, "forceload add 0 0")));
        game.sync_tick_chunks(lp);
        assert!(game.entity_ticking_area(lp)(4, 4));
    }

    #[test]
    #[ignore = "daily"]
    fn dying_riding_edges_survive_the_entity_walk() {
        for dying_vehicle in [false, true] {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    tick_area(game, lp);
                    let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                    let vehicle = Mob::new(kind.clone(), 0.0);
                    let rider = Mob::new(kind, 0.0);
                    let mut vehicle_synced =
                        sunrise_sim::mobs::MobSyncedWork::for_mob(&vehicle, None);
                    let mut rider_synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&rider, None);
                    if dying_vehicle {
                        vehicle_synced.set_health(0.0);
                    } else {
                        rider_synced.set_health(0.0);
                    }
                    admit_mob_with_synced(
                        game,
                        lp,
                        161,
                        vehicle,
                        &vehicle_synced,
                        Vec3::new(4.5, 64.0, 4.5),
                    );
                    admit_mob_with_synced(
                        game,
                        lp,
                        162,
                        rider,
                        &rider_synced,
                        Vec3::new(4.5, 64.0, 4.5),
                    );
                    seat(game, lp, 162, 161);
                    game.tick_entities_walk(lp, true).unwrap();
                    assert_eq!(
                        game.side_entity_vehicle(lp, 162),
                        Some(161),
                        "dying_vehicle={dying_vehicle}"
                    );
                });
            });
        }
    }
}

#[cfg(test)]
pub(crate) mod content_seat_tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn content_seats_keep_independent_offsets() {
        super::super::native_entity_refs::tests::with_game(|game| {
            use std::sync::Arc;
            let mut kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            Arc::make_mut(&mut kind).passenger_attachments =
                vec![[1.0, 2.0, 3.0], [-1.0, 4.0, 5.0]];
            let vehicle = sunrise_sim::mobs::Mob::new(kind, 0.0);
            let vehicle_base = mob_base(game, 71, &vehicle, Vec3::ZERO);
            assert_eq!(
                riders::passenger_attachment_at(&vehicle, &vehicle_base, 0),
                [1.0, 2.0, 3.0]
            );
            assert_eq!(
                riders::passenger_attachment_at(&vehicle, &vehicle_base, 1),
                [-1.0, 4.0, 5.0]
            );
        });
    }
}

#[cfg(test)]
pub(crate) mod trap_scatter_tests {

    use super::*;
    use sunrise_core::random::RandomSource;
    use sunrise_gameplay::game::server_side::passengers::trap_horse_scatter;

    /// `SkeletonTrapGoal.tick`: springing a skeleton trap draws the three
    /// additional horses' horizontal velocity scatter from the original trap
    /// horse's own `random` after each rider is created.
    #[test]
    #[ignore = "daily"]
    fn spring_skeleton_trap_draws_scatter_from_trap_horse_after_each_rider() {
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;

        let mut resources = None;
        let mut fixture = super::super::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        // Mounting resolves epoch-scoped resident handles, just as in an open world.
        game.with_turn(|game, lp| {
            game.native_lifecycle
                .begin_open(Some(mod_api::Authority::IntegratedServer));
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let at = [8.5, 64.0, 8.5];
            let trap_id = game
                .spawn_mob_raw(lp, "minecraft:skeleton_horse", at, false)
                .unwrap();
            let mut expected_horse_rng = LegacyRandom::new(777);
            let horse = mob_body_mut(lp, trap_id);
            horse.extra.trap = true;
            horse.random = expected_horse_rng.clone();
            game.spring_skeleton_trap(lp, trap_id);

            let expected_pushes: Vec<(f64, f64)> = (0..3)
                .map(|_| trap_horse_scatter(&mut expected_horse_rng))
                .collect();
            let horse = mob_body_mut(lp, trap_id);
            assert!(!horse.extra.trap);
            assert_eq!(horse.random.next_long(), expected_horse_rng.next_long());

            let trap_key = entity_key(lp, trap_id);
            let extra_horses: Vec<(EntityKey, &Mob)> = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .filter(|(key, m)| m.species() == Species::SkeletonHorse && Some(*key) != trap_key)
                .collect();
            assert_eq!(extra_horses.len(), 3);
            for ((key, _), (dx, dz)) in extra_horses.iter().zip(expected_pushes) {
                let velocity = lp.common.lv.store.base(*key).unwrap().velocity;
                assert_eq!((velocity.x, velocity.z), (dx, dz));
                let id = lp.common.lv.store.base(*key).unwrap().id.get();
                assert!(game.side_first_passenger(lp, id).is_some());
            }
        })
    }
    /// `SkeletonTrapGoal.enchant` draws from `skeleton.getRandom()`, and an
    /// empty slot draws nothing.
    #[test]
    #[ignore = "daily"]
    fn enchant_item_on_an_empty_slot_draws_nothing() {
        let mut resources = None;
        let mut fixture = super::super::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            let id = game
                .spawn_mob_raw(lp, "minecraft:skeleton_horse", [8.5, 64.0, 8.5], false)
                .unwrap();
            let seeded = || LegacyRandom::new(5);
            mob_body_mut(lp, id).random = seeded();
            game.enchant_item(lp, id, sunrise_sim::mobs::finalize::MAINHAND, 0.5);
            assert_eq!(
                mob_body_mut(lp, id).random.next_long(),
                seeded().next_long()
            );
        });
    }
}
