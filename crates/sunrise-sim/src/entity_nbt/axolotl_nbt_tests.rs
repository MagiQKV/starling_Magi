use super::*;
use crate::mobs::MobSyncedWork;
use crate::store::base::BaseFlags;
use crate::store::synced::types::SlotComponent;

fn entity(id: u32, uuid: [i32; 4], position: Vec3) -> EntityBase {
    EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mod_api::__private::entity_types::PIG,
        uuid,
        position,
        crate::store::base::DEFAULT_MAX_AIR,
    )
}

#[test]
fn axolotl_boolean_memory_preserves_values_and_saved_lifetimes() {
    let key = "minecraft:has_hunting_cooldown";
    let base = entity(1, [0; 4], Vec3::ZERO);
    for (value, expected) in [
        (Some(Tag::Byte(0)), Some(false)),
        (Some(Tag::Byte(1)), Some(true)),
        (Some(Tag::Int(256)), Some(true)),
        (Some(Tag::Float(0.5f32.to_bits())), Some(true)),
        (Some(Tag::Double((-0.5f64).to_bits())), Some(true)),
        (Some(string("true")), None),
        (Some(Tag::Compound(Compound::new())), None),
        (None, None),
    ] {
        for ttl in [None, Some(3), Some(0), Some(-1), Some(i64::MAX)] {
            let mut entry = Tag::Compound(Compound::new());
            if let Some(value) = &value {
                put(&mut entry, "value", value.clone());
            }
            if let Some(ttl) = ttl {
                put(&mut entry, "ttl", Tag::Long(ttl));
            }
            let raw = Tag::compound([(
                "Brain",
                Tag::compound([("memories", Tag::compound([(key, entry)]))]),
            )]);
            let mut kind = crate::mobs::sensor_scan_tests::kind();
            let ty = Arc::make_mut(&mut kind);
            ty.id = "minecraft:axolotl".into();
            ty.species = crate::mobs::Species::Axolotl;
            let mut mob = Mob::new(kind, 0.0);
            restore_axolotl_memories(&mut mob, &base, &raw);
            let synced = MobSyncedWork::for_mob(&mob, None);
            let saved = mob_to_nbt(
                &mob,
                &base,
                synced.read(),
                Some(&raw),
                None,
                |_| None,
                &Default::default(),
            );
            let entry = saved
                .get("Brain")
                .and_then(|b| b.get("memories"))
                .and_then(|m| m.get(key));
            match expected {
                Some(value) => {
                    let entry = entry.expect("false and nonpositive lifetimes remain present");
                    assert_eq!(entry.get("value"), Some(&Tag::Byte(i8::from(value))));
                    let expected_ttl = ttl.filter(|v| *v != i64::MAX).map(Tag::Long);
                    assert_eq!(entry.get("ttl"), expected_ttl.as_ref());
                }
                None => assert!(entry.is_none(), "invalid/missing boolean must be dropped"),
            }
        }
    }
}
#[test]
fn aquatic_from_bucket_saves_defaults_and_tadpole_constant() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/sunrise-client")
        .join(sunrise_core::VANILLA_VERSION);
    if !root.join("items.json").exists() {
        return;
    }
    let types: HashMap<_, _> = crate::mobs::MobTypes::load(&root)
        .unwrap()
        .types
        .into_iter()
        .map(|(id, kind)| (id, Arc::new(kind)))
        .collect();
    for kind in [
        "cod",
        "salmon",
        "pufferfish",
        "tropical_fish",
        "axolotl",
        "tadpole",
    ] {
        for value in [None, Some(false), Some(true)] {
            let mut input = Tag::compound([
                ("id", string(&format!("minecraft:{kind}"))),
                ("Pos", doubles(&[10.5, 220.0, 10.5])),
            ]);
            if let (Some(value), Tag::Compound(map)) = (value, &mut input) {
                map.insert("FromBucket".into(), Tag::Byte(i8::from(value)));
            }
            let (base, m, synced) = mob_from_nbt(&input, &types, 1, None).unwrap();
            let expected = kind == "tadpole" || value.unwrap_or(false);
            for raw in [None, Some(&input)] {
                let saved = mob_to_nbt(
                    &m,
                    &base,
                    synced.read(),
                    raw,
                    None,
                    |_| None,
                    &Default::default(),
                );
                assert_eq!(
                    saved.get("FromBucket"),
                    Some(&Tag::Byte(i8::from(expected))),
                    "{kind}, input={value:?}, raw={}",
                    raw.is_some()
                );
            }
        }
    }
    let pig = Mob::new(types["minecraft:pig"].clone(), 0.0);
    let pig_synced = MobSyncedWork::for_mob(&pig, None);
    assert!(
        mob_to_nbt(
            &pig,
            &entity(1, [1; 4], Vec3::ZERO),
            pig_synced.read(),
            None,
            None,
            |_| None,
            &Default::default()
        )
        .get("FromBucket")
        .is_none()
    );
}

/// `HappyGhast.addAdditionalSaveData` / `readAdditionalSaveData`: the still timeout
/// (`serverStillTimeout`) goes with the world. A ghast saved while it was held still
/// comes back still, which is what keeps the box a dropped item rests on
/// (`EntityGetter.getEntityCollisions`) and the control a rider has
/// (`getControllingPassenger` reads `isOnStillTimeout`).
#[test]
fn a_happy_ghast_keeps_its_still_timeout() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/sunrise-client")
        .join(sunrise_core::VANILLA_VERSION);
    if !root.join("items.json").exists() {
        return;
    }
    let data = crate::mobs::MobTypes::load(&root).unwrap();
    let types: HashMap<_, _> = data
        .types
        .into_iter()
        .map(|(id, kind)| (id, Arc::new(kind)))
        .collect();
    let kind = types["minecraft:happy_ghast"].clone();
    let mut m = Mob::new(kind, 0.0);
    // Past `HappyGhast.tick`'s 60-tick gate, so the timer counts down from here.
    m.extra.age = 100;
    let base = entity(1, [1; 4], Vec3::new(0.5, 80.0, 0.5));
    let synced = MobSyncedWork::for_mob(&m, None);
    for timeout in [0, 7, 10] {
        m.extra.counter = timeout;
        let saved = mob_to_nbt(
            &m,
            &base,
            synced.read(),
            None,
            None,
            |_| None,
            &Default::default(),
        );
        assert_eq!(
            number(saved.get("still_timeout")),
            Some(i64::from(timeout)),
            "{timeout}"
        );
        let (_, back, _) = mob_from_nbt(&saved, &types, 2, None).unwrap();
        assert_eq!(back.extra.counter, timeout, "{timeout}");
        assert_eq!(
            crate::mobs::happy_ghast::on_still_timeout(&back),
            timeout > 0,
            "{timeout}"
        );
    }
}

#[test]
fn bucket_cooldown_and_brain_memories_survive_and_expired_cooldown_is_removed() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/sunrise-client")
        .join(sunrise_core::VANILLA_VERSION);
    if !root.join("items.json").exists() {
        return;
    }
    let data = crate::mobs::MobTypes::load(&root).unwrap();
    let kind = Arc::new(data.types.get("minecraft:axolotl").unwrap().clone());
    let mut m = Mob::new(kind.clone(), 0.0);
    let mut m_base = entity(1, [1, 2, 3, 4], Vec3::new(0.0, 4.0, 0.0));
    let mut synced = MobSyncedWork::for_mob(&m, None);
    crate::mobs::animal_brain::set_hunting_cooldown(&mut m, &m_base, 123);
    m.extra.variant = 4;
    m.extra.age = -24000;
    synced.set_age_locked(true);
    synced.set_no_ai(true);
    synced.set_silent(true);
    synced.set_no_gravity(true);
    m.has_glowing_tag = true;
    m_base.flags.set(BaseFlags::INVULNERABLE, true);
    m.persistent = true;
    synced.set_custom_name(Some(SlotComponent(string("Bucket friend"))));
    synced.set_health(5.0);

    {
        let mm = &mut m.extra.animal_brain.as_mut().unwrap().mem;
        mm.play_dead_ticks.set(78);
        mm.temptation_cooldown_ticks.set(42);
    }
    let raw = Tag::compound([(
        "Brain",
        Tag::compound([(
            "memories",
            Tag::compound([("test:unrelated", Tag::compound([("value", Tag::Int(9))]))]),
        )]),
    )]);
    let tag = mob_to_nbt(
        &m,
        &m_base,
        synced.read(),
        Some(&raw),
        None,
        |_| None,
        &Default::default(),
    );
    let memories = tag.get("Brain").unwrap().get("memories").unwrap();
    assert!(memories.get("test:unrelated").is_some());
    assert_eq!(
        number(
            memories
                .get("minecraft:play_dead_ticks")
                .unwrap()
                .get("value")
        ),
        Some(78)
    );
    assert_eq!(
        number(
            memories
                .get("minecraft:temptation_cooldown_ticks")
                .unwrap()
                .get("value")
        ),
        Some(42)
    );
    let mut stack = crate::items::ItemStack::new("minecraft:axolotl_bucket", 1);
    stack.extra = Some(Box::new(bucket_components(&m, &m_base, synced.read())));
    assert_eq!(
        text(stack.data().unwrap().other("minecraft:axolotl/variant")),
        Some("blue".into())
    );
    assert!(
        bucket_data(&m, &m_base, synced.read())
            .get("Variant")
            .is_none()
    );
    let stack = item_from_nbt(&item_to_nbt(&stack, &Default::default())).unwrap();
    let mut restored = Mob::new(kind, 0.0);
    let mut restored_base = entity(2, [0; 4], Vec3::new(0.0, 4.0, 0.0));
    let mut restored_synced = MobSyncedWork::for_mob(&restored, None);
    apply_item_components(
        &mut restored,
        &mut restored_base,
        &mut restored_synced,
        &stack,
    );
    assert_eq!(
        crate::mobs::animal_brain::hunting_cooldown(&restored),
        Some(123)
    );
    assert_eq!(
        (
            restored.extra.variant,
            restored.extra.age,
            restored_synced.age_locked()
        ),
        (4, -24000, true)
    );
    assert!(
        restored_synced.no_ai()
            && restored_synced.silent()
            && restored_synced.no_gravity()
            && restored.has_glowing_tag
            && restored_base.flags.contains(BaseFlags::INVULNERABLE)
            && restored.persistent
    );
    assert_eq!(
        restored_synced.custom_name(),
        Some(&string("Bucket friend"))
    );
    assert_eq!(restored_synced.health(), 5.0);
    m.has_glowing_tag = false;
    m.add_effect(&mut synced, "glowing", 200, 0);
    assert!(m.has_effect("minecraft:glowing"));
    assert!(
        bucket_data(&m, &m_base, synced.read())
            .get("Glowing")
            .is_none()
    );
    m.has_glowing_tag = true;
    assert_eq!(
        number(bucket_data(&m, &m_base, synced.read()).get("Glowing")),
        Some(1)
    );
    for (persistent, expected) in [(None, false), (Some(0), false), (Some(1), true)] {
        let mut data = Tag::Compound(Compound::new());
        if let Some(value) = persistent {
            put(&mut data, "PersistenceRequired", Tag::Byte(value));
        }
        let mut bucket = crate::items::ItemStack::new("minecraft:axolotl_bucket", 1);
        bucket
            .data_mut()
            .set_other("minecraft:bucket_entity_data", Some(data));
        restored.persistent = false;
        apply_item_components(
            &mut restored,
            &mut restored_base,
            &mut restored_synced,
            &bucket,
        );
        assert_eq!(restored.persistent, expected);
        restored.persistent = true;
        apply_item_components(
            &mut restored,
            &mut restored_base,
            &mut restored_synced,
            &bucket,
        );
        assert!(restored.persistent, "bucket data cannot clear persistence");
    }
    restored_synced.set_ticks_frozen(140);
    restored.ignite_for_ticks(&mut restored_base, &mut restored_synced, 160);
    assert_eq!(restored_synced.ticks_frozen(), 0);
    restored_synced.set_ticks_frozen(140);
    restored.ignite_for_ticks(&mut restored_base, &mut restored_synced, 1);
    assert_eq!(
        restored_synced.ticks_frozen(),
        0,
        "even an ignition that does not extend burning clears freeze"
    );
    for (id, name) in AXOLOTL_VARIANTS.iter().enumerate() {
        let mut vanilla = crate::items::ItemStack::new("minecraft:axolotl_bucket", 1);
        vanilla
            .data_mut()
            .set_other("minecraft:axolotl/variant", Some(string(name)));
        apply_item_components(
            &mut restored,
            &mut restored_base,
            &mut restored_synced,
            &vanilla,
        );
        assert_eq!(
            usize::from(restored.extra.variant),
            id,
            "component-only vanilla buckets work"
        );
    }
    let mut legacy = crate::items::ItemStack::new("minecraft:axolotl_bucket", 1);
    legacy.data_mut().set_other(
        "minecraft:bucket_entity_data",
        Some(Tag::compound([("Variant", Tag::Int(3))])),
    );
    apply_item_components(
        &mut restored,
        &mut restored_base,
        &mut restored_synced,
        &legacy,
    );
    assert_eq!(restored.extra.variant, 3);
    legacy
        .data_mut()
        .set_other("minecraft:axolotl/variant", Some(string("gold")));
    apply_item_components(
        &mut restored,
        &mut restored_base,
        &mut restored_synced,
        &legacy,
    );
    assert_eq!(
        restored.extra.variant, 2,
        "component wins over old Sunrise data"
    );

    crate::mobs::animal_brain::set_hunting_cooldown(&mut m, &m_base, 0);
    assert!(
        bucket_data(&m, &m_base, synced.read())
            .get("HuntingCooldown")
            .is_none()
    );
    let saved = mob_to_nbt(
        &m,
        &m_base,
        synced.read(),
        Some(&tag),
        None,
        |_| None,
        &Default::default(),
    );
    assert!(
        saved
            .get("Brain")
            .unwrap()
            .get("memories")
            .unwrap()
            .get("minecraft:has_hunting_cooldown")
            .is_none()
    );
    restore_axolotl_memories(&mut restored, &restored_base, &saved);
    let mm = &restored.extra.animal_brain.as_ref().unwrap().mem;
    assert_eq!(mm.play_dead_ticks.value(), Some(78));
    assert_eq!(mm.temptation_cooldown_ticks.value(), Some(42));
}
