//! `rider_position` on the server's tick: a mod vehicle type's part places a general passenger
//! where it answers (`Entity.positionRider`), none keeps the default passenger point, and an
//! answer that is not finite leaves that call at the default point. The expected positions are
//! written out by hand from the declared attachment `[0, 2, 0]` and the vehicle's position.
use mod_api::{EntityPart, GeneralEntityCategory, GeneralSavePolicy, Hooks, Registrar};
use std::sync::{Arc, Mutex};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::{ServerGame, native_entity_refs::tests::with_game};
use sunrise_gameplay_common::game::{
    Dim,
    chat_common::ChatCommonGameExt1 as _,
    general::{GeneralEntityRecord, GeneralTypeEnvelope, format},
    test_fixtures::fixture_resident_column,
};

/// What the fixture part answers, and which calls it heard (vehicle, passenger).
#[derive(Default)]
struct Lever {
    answer: Mutex<Option<[f64; 3]>>,
    asked: Mutex<Vec<(u32, u32)>>,
}

struct Places(Arc<Lever>);
#[mod_api::sunrise_part]
impl EntityPart for Places {
    fn rider_position(
        &self,
        host: &dyn mod_api::Host,
        event: &mut mod_api::RiderPositionEvent,
    ) -> Option<[f64; 3]> {
        assert!(
            event.passenger.kind(host).is_some(),
            "the passenger is readable through the host"
        );
        self.0
            .asked
            .lock()
            .unwrap()
            .push((event.vehicle.id(), event.passenger.id()));
        *self.0.answer.lock().unwrap()
    }
}

struct Declare(Arc<Lever>);
#[mod_api::__subscriptions]
impl Hooks for Declare {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        r.declare_general_entity(
            "cart",
            GeneralEntityCategory::Misc,
            0.8,
            2.0,
            Some([0.0, 2.0, 0.0]),
            GeneralSavePolicy::Save,
            true,
            false,
            false,
            None,
            8,
            3,
            1,
            &[],
        )
        .unwrap();
        r.entity_part("mymod:cart", Places(self.0.clone()));
    }
}

/// A game with `mymod:cart` and its part, scoped as `tick_tests::with_counter` scopes its own.
fn with_cart(test: impl FnOnce(&mut ServerGame<'_>, Arc<Lever>)) {
    let lever = Arc::new(Lever::default());
    let declare = Declare(lever.clone());
    mod_platform::__private::initialize().expect("test registration requires the mod API runtime");
    let _phase = mod_platform::__private::RegistrationGuard::open();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("mymod", Box::new(declare))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(Dim::Overworld);
            game.build_registries();
            game.reset_entity_residency();
            fixture_resident_column(&mut game.world, (0, 0));
            test(game, lever)
        })
    });
}

fn record_at(uuid: [i32; 4], riders: Vec<sunrise_core::nbt::Tag>) -> sunrise_core::nbt::Tag {
    let mut tag = GeneralEntityRecord {
        position: [0.5, 64.0, 0.5],
        velocity: [0.0; 3],
        rotation: [0.0, 90.0],
        owner: None,
        base: Default::default(),
        on_ground: false,
        fall_distance: 0.0,
        custom_name: None,
        custom_name_visible: false,
        uuid,
        envelope: GeneralTypeEnvelope {
            type_key: "mymod:cart".to_owned(),
            payload_version: 3,
            payload_bytes: Vec::new(),
        },
        passengers: Vec::new(),
    }
    .to_tag();
    if let (sunrise_core::nbt::Tag::Compound(map), false) = (&mut tag, riders.is_empty()) {
        map.insert(
            format::PASSENGERS.into(),
            sunrise_core::nbt::Tag::List(riders),
        );
    }
    tag
}

/// A cart with one cart on it: the vehicle's and the rider's row ids.
fn cart_with_rider(game: &mut ServerGame<'_>) -> (u32, u32) {
    let rider = record_at([9, 9, 9, 9], Vec::new());
    game.load_listed(
        "mymod:cart",
        None,
        None,
        record_at([1, 2, 3, 4], vec![rider]),
    )
    .unwrap();
    let ids: Vec<u32> = game
        .entities
        .general
        .rows
        .iter()
        .map(|row| row.core.id)
        .collect();
    (ids[0], ids[1])
}

fn tick(game: &mut ServerGame<'_>) {
    game.server.chunk_ticking.tickets.update(None);
    game.begin_ordered_ticks();
    game.tick_general().unwrap();
}

fn rider_at(game: &ServerGame<'_>, id: u32) -> Vec3 {
    game.general_row(id).unwrap().core.position
}

/// The part's answer is where the passenger goes on the server tick, asked once for the
/// vehicle and passenger; none, or an answer with a component that is not finite, leaves the
/// declared passenger point (the vehicle's position and its attachment `[0, 2, 0]`).
#[test]
#[ignore = "daily"]
fn a_vehicle_types_part_places_its_passenger_on_the_server_tick() {
    with_cart(|game, lever| {
        let (vehicle, rider) = cart_with_rider(game);
        let default = Vec3::new(0.5, 66.0, 0.5);

        *lever.answer.lock().unwrap() = Some([10.0, 80.0, -3.0]);
        tick(game);
        assert_eq!(rider_at(game, rider), Vec3::new(10.0, 80.0, -3.0));
        assert_eq!(*lever.asked.lock().unwrap(), [(vehicle, rider)]);

        *lever.answer.lock().unwrap() = None;
        tick(game);
        assert_eq!(rider_at(game, rider), default);

        *lever.answer.lock().unwrap() = Some([10.0, 80.0, -3.0]);
        tick(game);
        *lever.answer.lock().unwrap() = Some([f64::NAN, 80.0, -3.0]);
        tick(game);
        assert_eq!(rider_at(game, rider), default);
        *lever.answer.lock().unwrap() = Some([10.0, f64::INFINITY, -3.0]);
        tick(game);
        assert_eq!(rider_at(game, rider), default);
    });
}
