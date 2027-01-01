use super::*;

fn types() -> HashMap<String, Arc<MobType>> {
    let kind = crate::mobs::sensor_scan_tests::kind();
    HashMap::from([(kind.id.clone(), kind)])
}

fn input(amplifier: Option<Tag>) -> Tag {
    let mut effect = Tag::compound([
        ("id", string("minecraft:night_vision")),
        ("duration", Tag::Int(200)),
        ("ambient", Tag::Byte(1)),
        ("show_particles", Tag::Byte(0)),
        ("show_icon", Tag::Byte(0)),
    ]);
    if let Some(value) = amplifier {
        put(&mut effect, "amplifier", value);
    }
    Tag::compound([
        ("id", string("minecraft:cow")),
        ("Pos", doubles(&[6.5, 200.0, 6.5])),
        ("Health", Tag::Float(10.0f32.to_bits())),
        ("NoAI", Tag::Byte(1)),
        ("NoGravity", Tag::Byte(1)),
        ("Tags", Tag::List(vec![string("amplifier-control")])),
        ("active_effects", Tag::List(vec![effect])),
    ])
}

fn saved_effect(tag: &Tag) -> &Tag {
    let Some(Tag::List(effects)) = tag.get("active_effects") else {
        panic!("actual effect missing: {tag:?}");
    };
    assert_eq!(effects.len(), 1);
    &effects[0]
}

#[test]
fn decoded_numeric_amplifiers_roundtrip_without_raw_input() {
    let cases = [
        (None, 0),
        (Some(Tag::Byte(0)), 0),
        (Some(Tag::Int(1)), 1),
        (Some(Tag::Byte(127)), 127),
        (Some(Tag::Byte(-128)), 128),
        (Some(Tag::Byte(-1)), 255),
        (Some(Tag::Int(256)), 0),
        (Some(Tag::Int(-1)), 255),
        (Some(Tag::Long(9007199254740993)), 1),
        (Some(Tag::Long(-4294967297)), 255),
        (Some(Tag::Float(1.75f32.to_bits())), 1),
        (Some(Tag::Float((-0.5f32).to_bits())), 0),
        (Some(Tag::Double((-1.75f64).to_bits())), 255),
        (Some(Tag::Double(256.75f64.to_bits())), 0),
        (Some(Tag::Double(1e20f64.to_bits())), 255),
        (Some(Tag::Double((-1e20f64).to_bits())), 0),
    ];
    let types = types();
    for (value, expected) in cases {
        let raw = input(value.clone());
        let (mut base, mob, synced) = mob_from_nbt(&raw, &types, 7, None).unwrap();
        base.uuid = [158, 0, 0, 1];
        let mut loaded = crate::mobs::StoredEffect::new("minecraft:night_vision", 200, expected);
        loaded.show_icon = false;
        assert_eq!(mob.extra.effects, [loaded], "{value:?}");
        for source in [None, Some(&raw)] {
            let saved = mob_to_nbt(
                &mob,
                &base,
                synced.read(),
                source,
                None,
                |_| None,
                &Default::default(),
            );
            let effect = saved_effect(&saved);
            let expected_tag = (expected != 0).then_some(Tag::Byte(expected as u8 as i8));
            assert_eq!(effect.get("amplifier"), expected_tag.as_ref(), "{value:?}");
            assert_eq!(effect.get("duration"), Some(&Tag::Int(200)));
            assert_eq!(effect.get("ambient"), Some(&Tag::Byte(1)));
            assert_eq!(effect.get("show_particles"), Some(&Tag::Byte(0)));
            assert_eq!(effect.get("show_icon"), Some(&Tag::Byte(0)));
            let (_, back, _) = mob_from_nbt(&saved, &types, 8, None).unwrap();
            assert_eq!(back.extra.effects, mob.extra.effects);
        }
    }
}

/// `MobEffectInstance.Details.CODEC`: `show_icon` is its own field, and a saved effect
/// without one takes `show_particles`.
#[test]
fn a_mobs_show_icon_roundtrips_apart_from_show_particles() {
    let types = types();
    let with = |fields: &[(&str, i8)]| {
        let mut raw = input(None);
        let mut effect = Tag::compound([
            ("id", string("minecraft:night_vision")),
            ("duration", Tag::Int(200)),
        ]);
        for (key, value) in fields {
            put(&mut effect, key, Tag::Byte(*value));
        }
        put(&mut raw, "active_effects", Tag::List(vec![effect]));
        raw
    };
    let cases: [(&[(&str, i8)], bool, Option<Tag>); 4] = [
        (&[("show_icon", 0)], false, None),
        (
            &[("show_particles", 0), ("show_icon", 1)],
            true,
            Some(Tag::Byte(0)),
        ),
        (&[("show_particles", 0)], false, Some(Tag::Byte(0))),
        (&[], true, None),
    ];
    for (fields, icon, particles) in cases {
        let (mut base, mob, synced) = mob_from_nbt(&with(fields), &types, 7, None).unwrap();
        base.uuid = [158, 0, 0, 1];
        assert_eq!(mob.extra.effects[0].show_icon, icon, "{fields:?}");
        let saved = mob_to_nbt(
            &mob,
            &base,
            synced.read(),
            None,
            None,
            |_| None,
            &Default::default(),
        );
        let effect = saved_effect(&saved);
        assert_eq!(effect.get("show_icon"), Some(&Tag::Byte(i8::from(icon))));
        assert_eq!(effect.get("show_particles"), particles.as_ref());
    }
}

#[test]
fn modeled_amplifier_mutation_overrides_stale_raw_and_omits_zero() {
    let raw = input(Some(Tag::Byte(12)));
    let (mut base, mut mob, synced) = mob_from_nbt(&raw, &types(), 7, None).unwrap();
    base.uuid = [158, 0, 0, 2];
    for amplifier in [0, 128, 255, 1] {
        mob.extra.effects[0].amplifier = amplifier;
        for source in [None, Some(&raw)] {
            let saved = mob_to_nbt(
                &mob,
                &base,
                synced.read(),
                source,
                None,
                |_| None,
                &Default::default(),
            );
            let expected = (amplifier != 0).then_some(Tag::Byte(amplifier as u8 as i8));
            assert_eq!(saved_effect(&saved).get("amplifier"), expected.as_ref());
            assert_eq!(saved.get("Health"), Some(&Tag::Float(10.0f32.to_bits())));
            assert_eq!(saved.get("NoAI"), Some(&Tag::Byte(1)));
            if source.is_some() {
                assert_eq!(saved.get("Tags"), raw.get("Tags"));
            }
        }
    }
}

/// `MobEffectInstance.Details` is recursive: a hidden effect's `amplifier` is the same
/// `UNSIGNED_BYTE` as the active effect's, so 128 to 255 (saved as a negative byte) survive a
/// save and reload at every depth of the chain.
#[test]
fn hidden_effect_amplifiers_load_as_unsigned_bytes_at_every_depth() {
    let types = types();
    let mut raw = input(Some(Tag::Byte(2)));
    let deepest = Tag::compound([("duration", Tag::Int(1200)), ("amplifier", Tag::Byte(-1))]);
    let hidden = Tag::compound([
        ("duration", Tag::Int(600)),
        ("amplifier", Tag::Byte(-56)),
        ("hidden_effect", deepest),
    ]);
    let Some(Tag::List(effects)) = raw.get("active_effects").cloned() else {
        unreachable!()
    };
    let mut effect = effects[0].clone();
    put(&mut effect, "hidden_effect", hidden);
    put(&mut raw, "active_effects", Tag::List(vec![effect]));

    let amplifiers = |mob: &crate::mobs::Mob| {
        let chain = &mob.extra.effect_chains[0];
        let deeper = chain.hidden.as_deref().expect("the second hidden effect");
        (chain.amplifier, deeper.amplifier)
    };
    let (mut base, mob, synced) = mob_from_nbt(&raw, &types, 7, None).unwrap();
    base.uuid = [158, 0, 0, 3];
    assert_eq!(amplifiers(&mob), (200, 255));

    let saved = mob_to_nbt(
        &mob,
        &base,
        synced.read(),
        None,
        None,
        |_| None,
        &Default::default(),
    );
    let hidden = saved_effect(&saved).get("hidden_effect").unwrap();
    assert_eq!(hidden.get("amplifier"), Some(&Tag::Byte(-56)));
    let deepest = hidden.get("hidden_effect").unwrap();
    assert_eq!(deepest.get("amplifier"), Some(&Tag::Byte(-1)));
    let (_, back, _) = mob_from_nbt(&saved, &types, 8, None).unwrap();
    assert_eq!(amplifiers(&back), (200, 255));
}
