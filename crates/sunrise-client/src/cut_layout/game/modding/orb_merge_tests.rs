//! The experience orb's saved form (docs: `entity_nbt::orb_to_nbt`) and live
//! `ExperienceOrbRef` reads and writes.
use mod_api::ExperienceOrbWriteError;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_core::nbt::Tag;
use sunrise_gameplay::game::native_entity_refs::tests::{fixture_resident_column, with_game};
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_sim::entities::ExperienceOrb;
use sunrise_sim::entity_nbt::{orb_from_nbt, orb_to_nbt};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
    key::EntityKey,
};

fn orb(id: u32, value: i32, count: u32) -> (EntityBase, ExperienceOrb) {
    let at = Vec3::new(0.5, 70.0, 0.5);
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mod_api::__private::entity_types::EXPERIENCE_ORB,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    let body = ExperienceOrb {
        size_answer: None,
        attachment_lifetime: Default::default(),
        previous: at,
        value,
        age: 0,
        ground: sunrise_world::ground_support::GroundState::from_ground_flag(true),
        count,
        health: 5,
        air: 300,
        no_gravity: true,
        following: None,
        first_tick: true,
        stuck: Vec3::ZERO,
    };
    (base, body)
}

fn admit(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    (base, body): (EntityBase, ExperienceOrb),
) -> EntityKey {
    let at = base.position();
    let bounds = Aabb::new(at, Vec3::new(at.x + 1.0, at.y + 1.0, at.z + 1.0));
    let family = FamilyBody::for_kind(base.kind);
    sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        family,
        &[],
        true,
        move |bodies, key| {
            bodies.orbs.insert(key, body);
        },
    )
    .expect("the orb's id is free in its pinned level")
}

/// Values within `i16::MIN..=i16::MAX` and valid counts survive save and reload unchanged:
/// `Value` is saved as a short and `Count` as an int.
#[test]
fn every_accepted_orb_value_and_count_survives_save_and_reload() {
    for (value, count) in [(11, 1), (32767, i32::MAX as u32), (-32768, 1)] {
        let (base, body) = orb(1, value, count);
        let back = orb_from_nbt(&orb_to_nbt(&body, &base), base.position());
        assert_eq!((back.value, back.count), (value, count));
    }
}

/// Live `ExperienceOrbRef` writes accept full `i32` `value` and `age` (truncating to `(short)`
/// only at NBT serialization, as vanilla's `ExperienceOrb.addAdditionalSaveData` does), while
/// invalid counts (`0` or above `i32::MAX`) return `Err(ExperienceOrbWriteError::InvalidCount)`
/// without mutating the orb.
#[test]
#[ignore = "daily"]
fn experience_orb_ref_writes_live_ints_and_refuses_invalid_count() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            fixture_resident_column(&mut lp.common.lv.world, (0, 0));
            game.options.dedicated = Some(Vec::new());
            let key = admit(game, lp, orb(7, 3, 2));
            let entity = game.entity(lp, 7).expect("live orb entity");
            let orb_ref = game
                .experience_orb(lp, entity)
                .expect("server orb lookup")
                .expect("experience orb handle");

            assert_eq!(
                orb_ref.set_value(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    40_000
                ),
                Ok(())
            );
            assert_eq!(
                orb_ref.set_age(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    100_000
                ),
                Ok(())
            );
            assert_eq!(
                orb_ref.value(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp
                }),
                Ok(40_000)
            );
            assert_eq!(
                orb_ref.age(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp
                }),
                Ok(100_000)
            );
            assert_eq!(
                (
                    lp.common.lv.bodies.orbs.get(key).unwrap().value,
                    lp.common.lv.bodies.orbs.get(key).unwrap().age
                ),
                (40_000, 100_000)
            );

            // Serialization (`ExperienceOrb.addAdditionalSaveData`) truncates Value and Age to (short).
            let saved = orb_to_nbt(
                lp.common.lv.bodies.orbs.get(key).unwrap(),
                lp.common.lv.store.base(key).unwrap(),
            );
            assert_eq!(saved.get("Value"), Some(&Tag::Short(40_000_i32 as i16)));
            assert_eq!(saved.get("Age"), Some(&Tag::Short(100_000_i32 as i16)));

            // Count validation (`ExtraCodecs.POSITIVE_INT`: 1..=i32::MAX) leaves the orb untouched.
            assert_eq!(
                orb_ref.set_count(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    0
                ),
                Err(ExperienceOrbWriteError::InvalidCount)
            );
            assert_eq!(
                orb_ref.set_count(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    i32::MAX as u32 + 1
                ),
                Err(ExperienceOrbWriteError::InvalidCount)
            );
            assert_eq!(
                orb_ref.count(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp
                }),
                Ok(2)
            );
            assert_eq!(lp.common.lv.bodies.orbs.get(key).unwrap().count, 2);

            assert_eq!(
                orb_ref.set_value(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    11
                ),
                Ok(())
            );
            assert_eq!(
                orb_ref.set_count(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    1
                ),
                Ok(())
            );
            assert_eq!(
                (
                    lp.common.lv.bodies.orbs.get(key).unwrap().value,
                    lp.common.lv.bodies.orbs.get(key).unwrap().count
                ),
                (11, 1)
            );
        });
    });
}
