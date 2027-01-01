use std::sync::Mutex;
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::minecarts::{
    Arc, CartKind, InteractTarget, Keys, Minecart, Vec3, cart_key, player_cart_seat,
};
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
use sunrise_items::items::ItemStack;
use sunrise_mod_runtime::attachments::{
    AttachmentType, Attachments, HasAttachmentLifetime, Holder, index::AttachmentIndex,
};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn cart(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &Minecart {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.carts.get(key).unwrap()
}

fn cart_mut(lp: &mut sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &mut Minecart {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.carts.get_mut(key).unwrap()
}

fn cart_ids(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> Vec<u32> {
    lp.common
        .lv
        .bodies
        .carts
        .iter()
        .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
        .collect()
}

fn admit_cart(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    cart: Minecart,
    velocity: Vec3,
) -> EntityKey {
    let mut base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        cart_key(cart.kind),
        [0, 0, 0, id as i32],
        cart.previous,
        DEFAULT_MAX_AIR,
    );
    base.velocity = velocity;
    game.admit_new_cart(lp, base, ColdBase::new(), cart)
}

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn connecting_to_a_remote_level_clears_the_existing_cart_list() {
    use sunrise_protocol::connection::Pipe;
    sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let at = Vec3::new(0.5, 70.0, 0.5);
            let key = game.admit_object_replica(
                lp,
                71,
                cart_key(CartKind::Rideable),
                at,
                [0.0; 2],
                sunrise_core::geometry::Aabb::new(at, at),
            );
            lp.common
                .lv
                .bodies
                .carts
                .insert(key, Minecart::new(CartKind::Rideable, at));
            assert_eq!(lp.common.lv.bodies.carts.iter().len(), 1);
            let (client, _server) = Pipe::pair();
            game.connect_local(lp, client, "Cart reset").unwrap();
            assert!(lp.common.lv.bodies.carts.iter().next().is_none());
        });
    });
}

#[test]
#[ignore = "daily"]
fn exploding_a_cart_removes_only_its_owner_and_keeps_a_bound_survivor() {
    bound_cart_case(CartKind::Rideable, |game, lp| {
        let owner = admit_cart(
            game,
            lp,
            72,
            Minecart::new(CartKind::Tnt, Vec3::new(40.5, 70.0, 0.5)),
            Vec3::ZERO,
        );
        let mut doomed = lp.common.lv.bodies.carts.get(owner).unwrap().clone();
        let index = Arc::new(Mutex::new(AttachmentIndex::default()));
        let mut values = Attachments::default();
        VALUE.set(&mut values, Holder::Entity(72), 99).unwrap();
        cart_mut(lp, 72)
            .attachment_lifetime()
            .bind(&mut values, &index, 72u32);
        let key = ("test".into(), "cart_lifetime".into());
        let retained = index.lock().unwrap().snapshot(&key);
        assert_eq!(retained.len(), 1);
        game.explode_cart(lp, owner, &mut doomed, 0.0);
        assert_eq!(cart_ids(lp), [71]);
        assert!(index.lock().unwrap().snapshot(&key).is_empty());
        VALUE.set(&mut values, Holder::Entity(72), 100).unwrap();
        assert!(index.lock().unwrap().snapshot(&key).is_empty());
        assert_eq!(retained[0].entry.read(&VALUE), Ok(&99));
        // bound_cart_case also checks the survivor's registration and value.
    });
}

pub(crate) static VALUE: AttachmentType<i32> = AttachmentType {
    namespace: "test",
    name: "cart_lifetime",
    default: || 0,
    codec: None,
    copy_on_death: false,
    sync_codec: None,
};

pub(crate) struct TeleportPlayerOnCartDismount(pub(crate) Arc<std::sync::atomic::AtomicUsize>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for TeleportPlayerOnCartDismount {
    fn entity_mount(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if !event.mounting && event.vehicle == 71 {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let player = host.entity(70).unwrap();
            assert!(player.teleport_to(host, [30.5, 210.0, 40.5], None));
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn exploding_driven_cart_does_not_reseat_a_player_moved_by_its_dismount_hook() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "teleport_cart_rider",
        Box::new(TeleportPlayerOnCartDismount(calls.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.hold_console_body(
                    lp,
                    Box::new(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(0.5, 200.0, 0.5),
                    )),
                );
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 70, 70,
                );
                let mut cart = Minecart::new(CartKind::Tnt, Vec3::new(0.5, 200.0, 0.5));
                cart.no_gravity = true;
                cart.fuse = 0;
                admit_cart(game, lp, 71, cart, Vec3::ZERO);
                assert!(game.start_riding_target(lp, Target::Player, Target::Cart(71), true));
                assert!(game.tick_cart_riding(lp, Keys::default()));
                assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
                assert_eq!(game.side_player_vehicle(lp), None);
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().position,
                    Vec3::new(30.5, 210.0, 40.5)
                );
            });
        });
    });
}

pub(crate) struct ToggleActivatorDismount {
    pub(crate) cancel: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) calls: Arc<std::sync::atomic::AtomicUsize>,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for ToggleActivatorDismount {
    fn entity_mount(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityMountEvent<'_>,
    ) -> mod_api::Flow {
        if !event.mounting && event.vehicle == 71 {
            self.calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if self.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return mod_api::Flow::Cancel;
            }
        }
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn activator_respects_canceled_player_dismount() {
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "cancel_activator_dismount",
        Box::new(ToggleActivatorDismount {
            cancel: cancel.clone(),
            calls: calls.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.hold_console_body(
                    lp,
                    Box::new(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::ZERO,
                    )),
                );
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 70, 70,
                );
                let mut cart = Minecart::new(CartKind::Rideable, Vec3::ZERO);
                let key = admit_cart(game, lp, 71, cart.clone(), Vec3::ZERO);
                assert!(game.start_riding_target(lp, Target::Player, Target::Cart(71), true));
                game.activate_cart(lp, key, &mut cart, true);
                assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
                assert_eq!(game.side_player_vehicle(lp), Some(71));
                cancel.store(false, std::sync::atomic::Ordering::Relaxed);
                game.activate_cart(lp, key, &mut cart, true);
                assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 2);
                assert_eq!(game.side_player_vehicle(lp), None);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_bound_cart_commits_the_normal_server_tick() {
    bound_cart_case(CartKind::Furnace, |game, lp| {
        cart_mut(lp, 71).fuel = 6;
        crate::game::minecarts::tick_all_carts(game, lp);
        assert_eq!(cart(lp, 71).fuel, 5);
        assert_eq!(cart(lp, 71).tick_count, 1);
    });
}

#[test]
#[ignore = "daily"]
fn a_bound_cart_commits_the_ridden_tick() {
    bound_cart_case(CartKind::Rideable, |game, lp| {
        cart_mut(lp, 71).in_water = true;
        game.hold_console_body(
            lp,
            Box::new(sunrise_sim::motion::PlayerMotion::new(
                game.motion,
                player_cart_seat(Vec3::new(0.5, 70.0, 0.5)),
            )),
        );
        sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(game, lp, 70, 70);
        assert!(game.start_riding_target(lp, Target::Player, Target::Cart(71), true));
        assert!(game.tick_cart_riding(lp, Keys::default()));
        assert!(!cart(lp, 71).in_water);
        assert_eq!(cart(lp, 71).tick_count, 1);
    });
}

#[test]
#[ignore = "daily"]
fn a_bound_ticked_cart_publishes_its_moved_position_before_pushing() {
    bound_cart_case(CartKind::Rideable, |game, lp| {
        let bound = entity_key(lp, 71).unwrap();
        crate::game::minecarts::set_velocity(game, lp, bound, Vec3::new(0.4, 0.0, 0.0));
        admit_cart(
            game,
            lp,
            72,
            Minecart::new(CartKind::Rideable, Vec3::new(1.75, 70.0, 0.5)),
            Vec3::ZERO,
        );
        game.hold_console_body(
            lp,
            Box::new(sunrise_sim::motion::PlayerMotion::new(
                game.motion,
                player_cart_seat(Vec3::new(1.75, 70.0, 0.5)),
            )),
        );
        sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(game, lp, 70, 70);
        // Keep the other cart's own tick from masking the first cart's push.
        assert!(game.start_riding_target(lp, Target::Player, Target::Cart(72), true));
        crate::game::minecarts::tick_all_carts(game, lp);
        let moved = lp
            .common
            .lv
            .store
            .base(entity_key(lp, 71).unwrap())
            .unwrap();
        assert!(moved.position().x > 0.5);
        let pushed = lp
            .common
            .lv
            .store
            .base(entity_key(lp, 72).unwrap())
            .unwrap();
        assert!(pushed.velocity.x > 0.0);
    });
}

#[test]
#[ignore = "daily"]
fn a_bound_tnt_cart_passes_interaction_without_priming() {
    bound_cart_case(CartKind::Tnt, |game, lp| {
        lp.common.pl.inventory[lp.common.pl.selected] =
            Some(ItemStack::new("minecraft:fire_charge", 1));
        // MinecartTNT inherits Entity.interact (PASS), even with a fire charge.
        assert!(!game.interact_cart(
            lp,
            Some(InteractTarget {
                id: 71,
                location: [0.5, 70.0, 0.5],
            })
        ));
        assert_eq!(cart(lp, 71).fuse, -1);
        assert_eq!(
            lp.common.pl.inventory[lp.common.pl.selected],
            Some(ItemStack::new("minecraft:fire_charge", 1))
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_bound_cart_commits_valid_nbt_and_refuses_an_invalid_load() {
    bound_cart_case(CartKind::Furnace, |game, lp| {
        let target = sunrise_gameplay_common::game::commands_common::Target::Cart(71);
        cart_mut(lp, 71).fuel = 6;
        let uuid = game.uuid_for(lp, 71);
        assert!(
            game.apply_entity_nbt(lp, target, Tag::Compound(Default::default()))
                .is_err()
        );
        assert_eq!(cart(lp, 71).fuel, 6);
        let (tag, _) = sunrise_core::nbt::parse_snbt(
            "{Pos:[0.5d,70.0d,0.5d],Fuel:13s,UUID:[I;9,8,7,6],DisplayState:{Name:\"test:missing\"}}",
        ).unwrap();
        game.apply_entity_nbt(lp, target, tag).unwrap();
        assert_eq!(cart(lp, 71).fuel, 13);
        assert_eq!(game.uuid_for(lp, 71), uuid);
        assert!(cart(lp, 71).custom_display.is_none());
    });
}

#[allow(unused_imports)]
pub(crate) use crate::game::server_side::minecarts_server::lifetime_tests::bound_cart_case;

// The retired vehicle's EntityId must be gone from the store.
pub(crate) fn assert_vehicle_residency_retired(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) {
    assert!(entity_key(lp, id).is_none());
}
