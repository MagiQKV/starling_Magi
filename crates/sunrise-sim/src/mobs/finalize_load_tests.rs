//! The attribute instances a mob's own construction and load leave in its
//! `AttributeMap`, which `AttributeMap.pack` then saves (`LivingEntity.addAdditionalSaveData`).
//!
//! The expected lists are vanilla 26.3's: the saved `attributes` of
//! `/summon minecraft:<id> ~ ~ ~ {<extra>}` read back before any tick
//! (`python tools/test_command_exec_parity.py --mob-attribute-save-fixture`, Java side).
use super::*;
use crate::entity_nbt::{mob_from_nbt, mob_from_nbt_into, mob_to_nbt};
use crate::mobs::{MobType, TestMob};
use std::collections::HashMap;
use std::sync::Arc;
use sunrise_core::nbt::{Tag, parse_snbt};

/// A mob type of `species` whose attribute defaults are `defaults` (`createAttributes`).
fn types(id: &str, species: Species, defaults: &[(&str, f64)]) -> HashMap<String, Arc<MobType>> {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = id.into();
    kind.species = species;
    if let Some((_, health)) = defaults.iter().find(|(k, _)| *k == HEALTH) {
        kind.max_health = *health as f32;
    }
    kind.attributes = Arc::new(defaults.iter().map(|(k, v)| ((*k).into(), *v)).collect());
    HashMap::from([(id.to_owned(), Arc::new(kind))])
}

/// The mob `/summon minecraft:<id> ~ ~ ~ {<extra>}` loads, and the tag it loads from.
fn loaded(id: &str, species: Species, defaults: &[(&str, f64)], extra: &str) -> (TestMob, Tag) {
    let snbt = format!(r#"{{id:"{id}",Pos:[0.5d,200d,0.5d]{extra}}}"#);
    let input = parse_snbt(&snbt).unwrap().0;
    let (base, mob, synced) = mob_from_nbt(&input, &types(id, species, defaults), 1, None).unwrap();
    (TestMob { mob, base, synced }, input)
}

/// The saved `attributes`, as (id, base) sorted by id: `AttributeMap` is a hash map, so its list has no fixed order.
/// Saved with the loaded tag and without it, which must agree.
fn saved(m: &TestMob, input: &Tag) -> Vec<(String, f64)> {
    let mut out: Option<Vec<(String, f64)>> = None;
    for raw in [None, Some(input)] {
        let tag = mob_to_nbt(
            &m.mob,
            &m.base,
            m.synced.read(),
            raw,
            None,
            |_| None,
            &Default::default(),
        );
        let Some(Tag::List(list)) = tag.get("attributes") else {
            panic!("no attributes list");
        };
        let mut pairs: Vec<(String, f64)> = list
            .iter()
            .map(|a| {
                let Some(Tag::String(name)) = a.get("id") else {
                    panic!("instance with no id");
                };
                let Some(Tag::Double(base)) = a.get("base") else {
                    panic!("instance with no base");
                };
                (name.to_string().unwrap(), f64::from_bits(*base))
            })
            .collect();
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        if let Some(first) = &out {
            assert_eq!(first, &pairs, "the loaded tag changes the list");
        }
        out = Some(pairs);
    }
    out.unwrap()
}

fn expect(
    id: &str,
    species: Species,
    defaults: &[(&str, f64)],
    extra: &str,
    expected: &[(&str, f64)],
) {
    let expected: Vec<(String, f64)> = expected.iter().map(|(k, v)| ((*k).into(), *v)).collect();
    let (m, input) = loaded(id, species, defaults, extra);
    assert_eq!(saved(&m, &input), expected, "{id} {extra}");
}

const SPEED: &str = "minecraft:movement_speed";
const HEALTH: &str = "minecraft:max_health";
const DAMAGE: &str = "minecraft:attack_damage";

#[test]
fn an_enderman_load_makes_its_speed_instance() {
    // Enderman.setTarget reads movement_speed, and the load ends with it
    // (readPersistentAngerSaveData), with or without saved anger.
    let d = [(SPEED, f64::from(0.3f32))];
    for extra in ["", ",anger_end_time:5000L"] {
        expect(
            "minecraft:enderman",
            Species::Enderman,
            &d,
            extra,
            &[(SPEED, 0.300_000_011_920_928_96)],
        );
    }
}

#[test]
fn a_wolf_loaded_without_an_owner_makes_its_health_instance() {
    // TamableAnimal.readAdditionalSaveData: setTame(false, true) ->
    // Wolf.applyTamingSideEffects sets 8.
    let d = [(HEALTH, 8.0)];
    expect("minecraft:wolf", Species::Wolf, &d, "", &[(HEALTH, 8.0)]);
}

#[test]
fn a_wolf_tamed_in_game_saves_its_forty_health() {
    // Wolf.applyTamingSideEffects (setTame(true, true)) sets the base to 40.
    let (mut m, input) = loaded("minecraft:wolf", Species::Wolf, &[(HEALTH, 8.0)], "");
    crate::mobs::tame::set_tame(&mut m.mob, &mut m.synced, true);
    assert_eq!(m.attrs.max_health, 40.0);
    assert_eq!(m.synced.health(), 40.0);
    assert_eq!(saved(&m, &input), [(HEALTH.to_owned(), 40.0)]);
    // And back: 8 again.
    crate::mobs::tame::set_tame(&mut m.mob, &mut m.synced, false);
    assert_eq!(saved(&m, &input), [(HEALTH.to_owned(), 8.0)]);
}

/// The mob saved and loaded again.
fn reloaded(m: &TestMob) -> TestMob {
    let tag = mob_to_nbt(
        &m.mob,
        &m.base,
        m.synced.read(),
        None,
        None,
        |_| None,
        &Default::default(),
    );
    let types = types("minecraft:wolf", Species::Wolf, &[(HEALTH, 8.0)]);
    let (base, mob, synced) = mob_from_nbt(&tag, &types, 1, None).unwrap();
    TestMob { mob, base, synced }
}

#[test]
fn a_wolf_loaded_with_only_an_owner_keeps_eight_health() {
    // TamableAnimal.readAdditionalSaveData: setTame(true, false), no taming side effects.
    let d = [(HEALTH, 8.0)];
    let owner = ",Owner:[I;1,2,3,4]";
    expect("minecraft:wolf", Species::Wolf, &d, owner, &[]);
    let (m, _) = loaded("minecraft:wolf", Species::Wolf, &d, owner);
    for m in [&m, &reloaded(&m), &reloaded(&reloaded(&m))] {
        assert!(m.extra.tame);
        assert_eq!(m.extra.owner, Some([1, 2, 3, 4]));
        assert_eq!(m.attrs.max_health, 8.0);
        assert_eq!(value(m, Attr::MaxHealth), 8.0);
        assert_eq!(m.synced.health(), 8.0);
    }
    let (m, _) = loaded(
        "minecraft:wolf",
        Species::Wolf,
        &d,
        ",Owner:[I;1,2,3,4],Health:40f",
    );
    assert_eq!(m.synced.health(), 8.0);
}

#[test]
fn a_saved_tame_wolf_loads_its_forty_health() {
    let extra =
        r#",Owner:[I;1,2,3,4],Health:31f,attributes:[{id:"minecraft:max_health",base:40d}]"#;
    let (m, _) = loaded("minecraft:wolf", Species::Wolf, &[(HEALTH, 8.0)], extra);
    for m in [&m, &reloaded(&m)] {
        assert_eq!(m.attrs.max_health, 40.0);
        assert_eq!(m.synced.health(), 31.0);
    }
}

#[test]
fn a_loaded_wild_wolf_keeps_its_health_modifier() {
    // setTame(false, true) sets only the base; a saved modifier still adds to it.
    let extra = r#",Health:12f,attributes:[{id:"minecraft:max_health",base:8d,modifiers:[{id:"test:boost",amount:4d,operation:"add_value"}]}]"#;
    let (m, _) = loaded("minecraft:wolf", Species::Wolf, &[(HEALTH, 8.0)], extra);
    assert_eq!(m.attrs.max_health, 12.0);
    assert_eq!(m.synced.health(), 12.0);
}

/// The max health and health of `id` loaded into `live` from `{Health:31f<extra>}`.
fn loaded_into(
    live: &TestMob,
    id: &str,
    species: Species,
    defaults: &[(&str, f64)],
    extra: &str,
) -> (f32, f32) {
    let snbt = format!(r#"{{id:"{id}",Pos:[0.5d,200d,0.5d],Health:31f{extra}}}"#);
    let input = parse_snbt(&snbt).unwrap().0;
    let types = types(id, species, defaults);
    let (_, mob, synced) = mob_from_nbt_into(&input, &types, 1, None, Some(&live.mob)).unwrap();
    (mob.attrs.max_health, synced.health())
}

#[test]
fn a_load_into_a_live_wolf_keeps_the_max_health_the_tag_omits() {
    let d = [(HEALTH, 8.0)];
    let owner = ",Owner:[I;1,2,3,4]";
    let (mut live, _) = loaded("minecraft:wolf", Species::Wolf, &d, owner);
    crate::mobs::tame::set_tame(&mut live.mob, &mut live.synced, true);
    add_modifier(&mut live, Attr::MaxHealth, "test:boost", 4.0, Op::AddValue);
    let load = |extra: &str| loaded_into(&live, "minecraft:wolf", Species::Wolf, &d, extra);
    assert_eq!(load(owner), (44.0, 31.0));
    // A saved base replaces the live one and the live modifier stays.
    let saved = r#",Owner:[I;1,2,3,4],attributes:[{id:"minecraft:max_health",base:8d}]"#;
    assert_eq!(load(saved), (12.0, 12.0));
    // setTame(false, true) sets the base again; the first tick clamps the health.
    assert_eq!(load(""), (12.0, 31.0));
}

#[test]
fn a_cubes_size_replaces_the_live_max_health_base() {
    let d = [(HEALTH, 1.0)];
    let (mut live, _) = loaded("minecraft:slime", Species::Slime, &d, ",Size:3");
    set_base(&mut live, Attr::MaxHealth, 30.0);
    let load = |extra: &str| loaded_into(&live, "minecraft:slime", Species::Slime, &d, extra);
    assert_eq!(load(",Size:1"), (4.0, 4.0));
}

#[test]
fn a_wild_wolf_saved_above_eight_health_is_clamped_after_the_load() {
    // As in Java, Health keeps the saved maximum until the first tick's `refreshDirtyAttributes`.
    let extra = r#",Health:20f,attributes:[{id:"minecraft:max_health",base:20d}]"#;
    let (m, _) = loaded("minecraft:wolf", Species::Wolf, &[(HEALTH, 8.0)], extra);
    assert_eq!(m.attrs.max_health, 8.0);
    assert_eq!(m.synced.health(), 20.0);
    assert!(m.extra.max_health_dirty);
}

#[test]
fn a_wolf_owned_by_nbt_follows_health_boost() {
    let (mut m, _) = loaded(
        "minecraft:wolf",
        Species::Wolf,
        &[(HEALTH, 8.0)],
        ",Owner:[I;1,2,3,4]",
    );
    m.mob
        .add_effect(&mut m.synced, "minecraft:health_boost", 600, 0);
    assert_eq!(m.attrs.max_health, 12.0);
    m.synced.set_health(12.0);
    assert!(
        m.mob
            .retain_effects(&mut m.synced, |e| e.id != "minecraft:health_boost")
    );
    assert_eq!(m.attrs.max_health, 8.0);
    assert_eq!(m.synced.health(), 8.0);
}

#[test]
fn a_wolf_with_no_stored_base_reads_forty_health_once_tamed() {
    // A wolf tamed in game before anything stored its max_health base: `/attribute` reads the
    // 40 `applyTamingSideEffects` sets, and a refresh keeps the cap there.
    let (mut m, _) = loaded("minecraft:wolf", Species::Wolf, &[(HEALTH, 8.0)], "");
    m.extra.attributes = None;
    assert_eq!(base_value(&m, Attr::MaxHealth), 8.0);
    crate::mobs::tame::set_tame(&mut m.mob, &mut m.synced, true);
    assert_eq!(base_value(&m, Attr::MaxHealth), 40.0);
    assert_eq!(value(&m, Attr::MaxHealth), 40.0);
    assert_eq!(m.attrs.max_health, 40.0);
    refresh(&mut m, Attr::MaxHealth);
    assert_eq!(m.attrs.max_health, 40.0);
    // And back: 8 again.
    crate::mobs::tame::set_tame(&mut m.mob, &mut m.synced, false);
    assert_eq!(base_value(&m, Attr::MaxHealth), 8.0);
    assert_eq!(value(&m, Attr::MaxHealth), 8.0);
    refresh(&mut m, Attr::MaxHealth);
    assert_eq!(m.attrs.max_health, 8.0);
}

#[test]
fn a_wolf_tamed_under_health_boost_loses_the_bonus_when_it_ends() {
    // Health Boost II is +8 on top of the base 40; when it ends the maximum is 40 again.
    let (mut m, _) = loaded("minecraft:wolf", Species::Wolf, &[(HEALTH, 8.0)], "");
    m.extra.attributes = None;
    m.mob
        .add_effect(&mut m.synced, "minecraft:health_boost", 600, 1);
    crate::mobs::tame::set_tame(&mut m.mob, &mut m.synced, true);
    assert_eq!(m.attrs.max_health, 48.0);
    assert!(
        m.mob
            .retain_effects(&mut m.synced, |e| e.id != "minecraft:health_boost")
    );
    assert_eq!(m.attrs.max_health, 40.0);
    assert_eq!(m.synced.health(), 40.0);
}

#[test]
fn a_baby_goat_or_hoglin_makes_its_attack_instance() {
    // AgeableMob.setAge crosses the baby boundary: Goat/Hoglin.ageBoundaryReached.
    let goat = [(DAMAGE, 2.0)];
    expect("minecraft:goat", Species::Goat, &goat, "", &[]);
    expect("minecraft:goat", Species::Goat, &goat, ",Age:0", &[]);
    expect(
        "minecraft:goat",
        Species::Goat,
        &goat,
        ",Age:-24000",
        &[(DAMAGE, 1.0)],
    );
    let hoglin = [(DAMAGE, 6.0)];
    expect("minecraft:hoglin", Species::Hoglin, &hoglin, "", &[]);
    expect(
        "minecraft:hoglin",
        Species::Hoglin,
        &hoglin,
        ",Age:-24000",
        &[(DAMAGE, 0.5)],
    );
    expect(
        "minecraft:zoglin",
        Species::Zoglin,
        &[(DAMAGE, 6.0)],
        ",IsBaby:1b",
        &[(DAMAGE, 0.5)],
    );
}

#[test]
fn the_other_species_stay_as_they_were() {
    expect("minecraft:pig", Species::Pig, &[(SPEED, 0.25)], "", &[]);
    expect(
        "minecraft:cat",
        Species::Cat,
        &[],
        ",Owner:[I;1,2,3,4]",
        &[],
    );
    expect("minecraft:shulker", Species::Shulker, &[], ",Peek:30", &[]);
    expect(
        "minecraft:zombie",
        Species::Zombie,
        &[(SPEED, f64::from(0.23f32))],
        "",
        &[(SPEED, 0.230_000_004_172_325_13)],
    );
}

#[test]
fn a_wolf_with_a_health_modifier_keeps_its_taming_base() {
    // Wolf.applyTamingSideEffects owns the base (8 wild, 40 tamed in game); a max_health
    // modifier changes the value, never the saved base, save after save.
    let d = [(HEALTH, 8.0)];
    for (extra, tame, base) in [
        ("", false, 8.0),
        (",Owner:[I;1,2,3,4]", false, 8.0),
        (",Owner:[I;1,2,3,4]", true, 40.0),
    ] {
        let (mut m, mut tag) = loaded("minecraft:wolf", Species::Wolf, &d, extra);
        if tame {
            crate::mobs::tame::set_tame(&mut m.mob, &mut m.synced, true);
        }
        add_modifier(&mut m, Attr::MaxHealth, "test:boost", 10.0, Op::AddValue);
        for _ in 0..2 {
            assert_eq!(saved(&m, &tag), [(HEALTH.to_owned(), base)], "{extra}");
            tag = mob_to_nbt(
                &m.mob,
                &m.base,
                m.synced.read(),
                Some(&tag),
                None,
                |_| None,
                &Default::default(),
            );
            let (base, mob, synced) =
                mob_from_nbt(&tag, &types("minecraft:wolf", Species::Wolf, &d), 1, None).unwrap();
            m = TestMob { mob, base, synced };
        }
    }
}

/// Loaded `Health` matches the vanilla 26.3 witness `tools/test_mob_attribute_nbt_parity.py` records (#2360).
#[test]
#[ignore = "run by tools/test_mob_attribute_nbt_parity.py"]
fn a_loaded_health_is_clamped_to_the_loaded_max_health() {
    let path = std::env::var("SUNRISE_MOB_LOADED_HEALTH_WITNESS")
        .expect("run through tools/test_mob_attribute_nbt_parity.py, which records the witness");
    let witness = std::fs::read_to_string(&path).unwrap();
    let mut rows = 0usize;
    for line in witness.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        let &[
            name,
            entity,
            default_max_hex,
            loaded_max_hex,
            loaded_health_hex,
            saved_health_hex,
            snbt,
        ] = parts.as_slice()
        else {
            panic!("bad witness row: {line}");
        };
        let short = entity.strip_prefix("minecraft:").unwrap_or(entity);
        let species = crate::mobs::species::ALL
            .iter()
            .find(|def| def.name == short)
            .unwrap_or_else(|| panic!("unknown species {entity} in {name}"))
            .species;
        let default_max = f64::from_bits(u64::from_str_radix(default_max_hex, 16).unwrap());
        let expected_max = u32::from_str_radix(loaded_max_hex, 16).unwrap();
        let expected_health = u32::from_str_radix(loaded_health_hex, 16).unwrap();
        let expected_saved = u32::from_str_radix(saved_health_hex, 16).unwrap();

        let mut mob_types = types(entity, species, &[(HEALTH, default_max)]);
        Arc::make_mut(mob_types.get_mut(entity).unwrap()).max_health = default_max as f32;
        let input = parse_snbt(snbt).unwrap().0;
        let (base, mob, synced) = mob_from_nbt(&input, &mob_types, 1, None).unwrap();
        assert_eq!(
            mob.attrs.max_health.to_bits(),
            expected_max,
            "{name}: loaded max_health bits"
        );
        assert_eq!(
            synced.health().to_bits(),
            expected_health,
            "{name}: loaded health bits"
        );
        let saved_tag = mob_to_nbt(
            &mob,
            &base,
            synced.read(),
            None,
            None,
            |_| None,
            &Default::default(),
        );
        assert_eq!(
            saved_tag.get("Health"),
            Some(&Tag::Float(expected_saved)),
            "{name}: saved Health bits"
        );
        rows += 1;
    }
    assert!(rows > 0, "witness file had no rows");
}
