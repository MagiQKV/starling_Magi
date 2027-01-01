use super::*;
use crate::mobs::Species;
use crate::store::base::BaseFlags;

fn types(species: Species, id: &str) -> HashMap<String, Arc<MobType>> {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let ty = Arc::make_mut(&mut kind);
    ty.id = id.into();
    ty.species = species;
    HashMap::from([(id.to_owned(), kind)])
}

fn entity(uuid: [i32; 4]) -> EntityBase {
    EntityBase::new(
        mod_api::EntityId::new(92).unwrap(),
        mod_api::__private::entity_types::PIG,
        uuid,
        Vec3::new(1.5, 200.0, 4.5),
        crate::store::base::DEFAULT_MAX_AIR,
    )
}

fn input(id: &str, temper: Option<i32>) -> Tag {
    let mut raw = Tag::compound([
        ("id", string(id)),
        ("Pos", doubles(&[1.5, 200.0, 4.5])),
        ("Health", Tag::Float(10.0_f32.to_bits())),
        ("NoAI", Tag::Byte(1)),
        ("NoGravity", Tag::Byte(1)),
        ("Silent", Tag::Byte(1)),
        ("Invulnerable", Tag::Byte(1)),
        ("LastPoseTick", Tag::Long(1)),
        ("CustomName", string("kept")),
        ("Tags", Tag::List(vec![string("kept")])),
        ("audit:kept", Tag::Int(17)),
    ]);
    if let Some(temper) = temper {
        put(&mut raw, "Tame", Tag::Byte(0));
        put(&mut raw, "Temper", Tag::Int(temper));
        put(&mut raw, "Bred", Tag::Byte(1));
        put(&mut raw, "EatingHaystack", Tag::Byte(1));
    }
    raw
}

#[test]
fn camel_inherited_fields_decode_and_save_without_raw_or_with_stale_raw() {
    for (species, id) in [
        (Species::Camel, "minecraft:camel"),
        (Species::CamelHusk, "minecraft:camel_husk"),
    ] {
        let types = types(species, id);
        for temper in [None, Some(0), Some(50), Some(-1), Some(256), Some(i32::MAX)] {
            let raw = input(id, temper);
            let (base, mob, synced) = mob_from_nbt(&raw, &types, 92, None).unwrap();
            assert!(
                mob.extra.tame,
                "Camel.isTamed remains true even with Tame:0b"
            );
            assert_eq!(mob.extra.bred, temper.is_some());
            assert_eq!(
                mob.extra.flag,
                temper.is_some(),
                "actual loaded eating state"
            );
            assert!(
                synced.no_ai()
                    && synced.no_gravity()
                    && synced.silent()
                    && base.flags.contains(BaseFlags::INVULNERABLE)
            );
            assert!(!mob.extra.camel_sitting && !mob.extra.flag2);
            assert_eq!(mob.extra.pose_change_tick, 1);
            let mut stale = raw.clone();
            for (field, value) in [
                ("Tame", Tag::Byte(0)),
                ("Temper", Tag::Long(9999)),
                ("Bred", Tag::Byte(i8::from(temper.is_none()))),
                ("EatingHaystack", Tag::Byte(i8::from(temper.is_none()))),
            ] {
                put(&mut stale, field, value);
            }
            let mut live = entity([92, 0, 0, 1]);
            live.flags = base.flags;
            for source in [None, Some(&raw), Some(&stale)] {
                let saved = mob_to_nbt(
                    &mob,
                    &live,
                    synced.read(),
                    source,
                    None,
                    |_| None,
                    &Default::default(),
                );
                assert_eq!(saved.get("Tame"), Some(&Tag::Byte(1)), "{id}, {temper:?}");
                assert_eq!(saved.get("Temper"), Some(&Tag::Int(temper.unwrap_or(0))));
                for field in ["Bred", "EatingHaystack"] {
                    assert_eq!(
                        saved.get(field),
                        Some(&Tag::Byte(i8::from(temper.is_some())))
                    );
                }
                for field in ["NoAI", "NoGravity", "Silent", "Invulnerable"] {
                    assert_eq!(saved.get(field), Some(&Tag::Byte(1)));
                }
                assert_eq!(saved.get("UUID"), Some(&Tag::IntArray(vec![92, 0, 0, 1])));
                if source.is_some() {
                    for field in ["CustomName", "Tags", "audit:kept"] {
                        assert_eq!(saved.get(field), raw.get(field));
                    }
                }
            }
        }
    }
}
#[test]
fn camel_signed_state_and_mutations_override_contradictory_raw() {
    for (species, id) in [
        (Species::Camel, "minecraft:camel"),
        (Species::CamelHusk, "minecraft:camel_husk"),
    ] {
        let types = types(species, id);
        for (tag, value) in [
            (Tag::Int(-1), -1),
            (Tag::Int(256), 256),
            (Tag::Int(i32::MAX), i32::MAX),
            (Tag::Float((-1.5_f32).to_bits()), -2),
            (Tag::Long(4_294_967_297), 1),
            (string("bad"), 0),
        ] {
            let mut raw = input(id, Some(50));
            put(&mut raw, "Temper", tag);
            let (_, mob, synced) = mob_from_nbt(&raw, &types, 92, None).unwrap();
            assert_eq!(mob.extra.equine_temper, value, "actual signed model state");
            assert!(mob.extra.tame && mob.extra.bred && mob.extra.flag);
            assert_eq!(
                mob_to_nbt(
                    &mob,
                    &entity([92, 0, 0, 1]),
                    synced.read(),
                    None,
                    None,
                    |_| None,
                    &Default::default()
                )
                .get("Temper"),
                Some(&Tag::Int(value))
            );
        }
        let raw = input(id, Some(50));
        let (base, mut mob, synced) = mob_from_nbt(&raw, &types, 92, None).unwrap();
        crate::mobs::camel::finish_load(&mut mob, &base, 1024);
        let unchanged = (
            base.id.get(),
            base.position(),
            base.velocity,
            synced.health(),
            mob.extra.variant3,
            mob.extra.pose_change_tick,
            mob.extra.egg_time,
            mob.extra.camel_sitting,
            mob.extra.flag2,
        );
        mob.extra.equine_temper = -77;
        mob.extra.bred = false;
        mob.extra.flag = false;
        for source in [None, Some(&raw)] {
            let saved = mob_to_nbt(
                &mob,
                &entity([92, 0, 0, 1]),
                synced.read(),
                source,
                None,
                |_| None,
                &Default::default(),
            );
            assert_eq!(saved.get("Temper"), Some(&Tag::Int(-77)));
            assert_eq!(saved.get("Tame"), Some(&Tag::Byte(1)));
            assert_eq!(saved.get("Bred"), Some(&Tag::Byte(0)));
            assert_eq!(saved.get("EatingHaystack"), Some(&Tag::Byte(0)));
        }
        assert_eq!(
            (
                base.id.get(),
                base.position(),
                base.velocity,
                synced.health(),
                mob.extra.variant3,
                mob.extra.pose_change_tick,
                mob.extra.egg_time,
                mob.extra.camel_sitting,
                mob.extra.flag2
            ),
            unchanged
        );
    }
}

#[test]
fn camel_saved_carry_loads_and_saves_the_seven_equines_fields() {
    for (species, id) in [
        (Species::Horse, "minecraft:horse"),
        (Species::Donkey, "minecraft:donkey"),
        (Species::Mule, "minecraft:mule"),
        (Species::SkeletonHorse, "minecraft:skeleton_horse"),
        (Species::ZombieHorse, "minecraft:zombie_horse"),
        (Species::Llama, "minecraft:llama"),
        (Species::TraderLlama, "minecraft:trader_llama"),
    ] {
        let mut raw = input(id, Some(12));
        put(&mut raw, "Tame", Tag::Byte(1));
        let (_, mob, synced) = mob_from_nbt(&raw, &types(species, id), 92, None).unwrap();
        assert_eq!(mob.extra.equine_temper, 12);
        // AbstractHorse.readAdditionalSaveData loads EatingHaystack for every equine.
        assert!(mob.extra.flag);
        for source in [None, Some(&raw)] {
            let saved = mob_to_nbt(
                &mob,
                &entity([92, 0, 0, 1]),
                synced.read(),
                source,
                None,
                |_| None,
                &Default::default(),
            );
            assert_eq!(saved.get("Temper"), Some(&Tag::Int(12)));
            assert_eq!(saved.get("Tame"), Some(&Tag::Byte(1)));
            assert_eq!(saved.get("Bred"), Some(&Tag::Byte(1)));
            assert_eq!(saved.get("EatingHaystack"), Some(&Tag::Byte(1)));
        }
    }
}
