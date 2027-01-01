use super::*;
use crate::mobs::{MobSyncedWork, Species, sensor_scan_tests::kind};
use crate::store::base::EntityBase;
use mod_api::EntityId;
fn types() -> HashMap<String, Arc<MobType>> {
    let mut pig = (*kind()).clone();
    pig.id = "minecraft:pig".into();
    pig.species = Species::Pig;
    HashMap::from([("minecraft:pig".to_owned(), Arc::new(pig))])
}
fn saved(m: &Mob, base: &EntityBase, synced: &MobSyncedWork) -> Tag {
    mob_to_nbt(
        m,
        base,
        synced.read(),
        None,
        None,
        |_| None,
        &Default::default(),
    )
}
#[test]
fn loaded_speed_fallback_survives_a_no_raw_save() {
    let input = sunrise_core::nbt::parse_snbt(r#"{id:"minecraft:pig",UUID:[I;202,0,0,1],Pos:[2.5d,200d,4.5d],Health:10f,NoAI:1b,NoGravity:1b,active_effects:[{id:"minecraft:speed",amplifier:1b,duration:40,show_icon:1b,hidden_effect:{duration:200,ambient:1b,show_particles:0b,show_icon:0b}}]}"#).unwrap().0;
    let (base, m, synced) = mob_from_nbt(&input, &types(), 7, None).unwrap();
    assert_eq!(base.id, EntityId::new(7).unwrap());
    assert_eq!(m.kind.id, "minecraft:pig");
    assert!(synced.no_ai() && synced.no_gravity());
    assert_eq!(synced.health(), 10.0);
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration, e.amplifier))
            .collect::<Vec<_>>(),
        [("minecraft:speed", 40, 1)]
    );
    let tag = saved(&m, &base, &synced);
    let hidden = tag
        .get("active_effects")
        .and_then(|t| match t {
            Tag::List(v) => v.first(),
            _ => None,
        })
        .and_then(|e| e.get("hidden_effect"));
    assert_eq!(
        hidden.and_then(|t| t.get("duration")),
        Some(&Tag::Int(200)),
        "real decoder must retain weaker duration without raw input"
    );
}
// Added after the frozen old proof: modeled mutation and stale raw controls.
#[test]
fn fallback_model_wins_over_stale_raw_and_clears_without_resurrection() {
    let input = sunrise_core::nbt::parse_snbt(r#"{id:"minecraft:pig",Pos:[2.5d,200d,4.5d],Tags:["untouched"],active_effects:[{id:"minecraft:speed",amplifier:1b,duration:40,hidden_effect:{duration:200,ambient:1b,show_particles:0b,show_icon:0b}}]}"#).unwrap().0;
    let (base, mut m, synced) = mob_from_nbt(&input, &types(), 7, None).unwrap();
    let h = &m.extra.effect_chains[0];
    assert_eq!(
        (
            h.id,
            h.duration,
            h.amplifier,
            h.ambient,
            h.visible,
            h.show_icon
        ),
        ("minecraft:speed", 200, 0, true, false, false)
    );
    m.extra.effect_chains[0].duration = 123;
    m.extra.effects[0].duration = 30;
    let actual = mob_to_nbt(
        &m,
        &base,
        synced.read(),
        Some(&input),
        None,
        |_| None,
        &Default::default(),
    );
    let first = |t: &Tag| match t.get("active_effects").unwrap() {
        Tag::List(v) => v[0].clone(),
        _ => panic!(),
    };
    assert_eq!(first(&actual).get("duration"), Some(&Tag::Int(30)));
    assert_eq!(
        first(&actual).get("hidden_effect").unwrap().get("duration"),
        Some(&Tag::Int(123))
    );
    assert_eq!(actual.get("Tags"), input.get("Tags"));
    m.extra.effect_chains.clear();
    for raw in [None, Some(&input)] {
        let actual = mob_to_nbt(
            &m,
            &base,
            synced.read(),
            raw,
            None,
            |_| None,
            &Default::default(),
        );
        assert!(first(&actual).get("hidden_effect").is_none());
    }
}
