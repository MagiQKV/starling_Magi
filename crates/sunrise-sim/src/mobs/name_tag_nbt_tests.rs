//! A named mob's `CustomName` in its save: `NameTagItem.interactLivingEntity`
//! sets the tag's whole `custom_name` component on the mob, and
//! `Entity.saveWithoutId` writes that component back with
//! `ComponentSerialization.CODEC` -- so a name tag that carried
//! `{"text":"Bob","color":"red"}` leaves `CustomName: {text: "Bob", color: "red"}`
//! behind, not plain text.
use super::super::{Mob, MobSyncedWork, MobType, Species};
use crate::entity_nbt::{mob_from_nbt, mob_to_nbt, name_text};
use crate::store::synced::types::SlotComponent;
use std::sync::Arc;
use sunrise_core::nbt::Tag;

/// A cow type, without the prepared resources a test machine may not have.
fn kind() -> Arc<MobType> {
    Arc::new(MobType {
        type_key: mod_api::__private::entity_types::COW,
        id: "minecraft:cow".into(),
        species: Species::Cow,
        width: 0.9,
        height: 1.4,
        eye_height: 1.3,
        category: "creature".into(),
        max_health: 10.0,
        speed: 0.2,
        flying_speed: 0.02,
        attack_damage: 1.0,
        attack_knockback: 0.0,
        follow_range: 16.0,
        step_height: 0.6,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        attributes: Default::default(),
        item_stack_limits: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 80,
        flags: Default::default(),
        brain: super::super::Brain::Passive,
        anim: super::super::Anim::Humanoid { zombie_arms: false },
        sounds: ["entity.cow.hurt", "entity.cow.hurt", "entity.cow.death"],
        food: Default::default(),
        tempt: Default::default(),
        ..(*crate::mobs::sensor_scan_tests::kind()).clone()
    })
}

#[test]
fn a_named_mobs_custom_name_saves_its_whole_component() {
    // The component `NameTagItem` puts on the mob, style and all.
    let styled = Tag::compound([
        ("text", Tag::String("Bob".into())),
        ("color", Tag::String("red".into())),
    ]);
    let m = Mob::new(kind(), 0.0);
    let mut synced = MobSyncedWork::for_mob(&m, None);
    synced.set_custom_name(Some(SlotComponent(styled.clone())));

    let base = crate::mobs::living::test_base(&m, 1, sunrise_core::geometry::Vec3::ZERO);
    let saved = mob_to_nbt(
        &m,
        &base,
        synced.read(),
        None,
        None,
        |_| None,
        &Default::default(),
    );
    let saved_name = saved.get("CustomName").expect("CustomName is saved");
    // `/data get entity @e[type=minecraft:cow,limit=1] CustomName` keeps the
    // colour the tag gave it.
    assert_eq!(
        name_text(saved_name),
        name_text(&styled),
        "the colour survives the save"
    );
    assert_ne!(
        name_text(saved_name),
        name_text(&Tag::String("Bob".into())),
        "the name was saved as plain text"
    );
    // Reading the save back names the mob the same way again.
    let types = std::collections::HashMap::from([("minecraft:cow".to_owned(), kind())]);
    let (_, _, back) = mob_from_nbt(&saved, &types, 2, None).expect("the save loads");
    assert_eq!(back.custom_name().map(name_text), Some(name_text(&styled)));

    // A name with no style is the plain string `ComponentSerialization`
    // collapses it to.
    synced.set_custom_name(Some(SlotComponent(Tag::String("Bob".into()))));
    let plain = mob_to_nbt(
        &m,
        &base,
        synced.read(),
        None,
        None,
        |_| None,
        &Default::default(),
    );
    assert_eq!(plain.get("CustomName"), Some(&Tag::String("Bob".into())));

    // Renaming "Bob" with a red "Bob" tag changes the style, not the text.
    synced.set_custom_name(Some(SlotComponent(styled.clone())));
    let restyled = mob_to_nbt(
        &m,
        &base,
        synced.read(),
        Some(&plain),
        None,
        |_| None,
        &Default::default(),
    );
    assert_eq!(
        name_text(restyled.get("CustomName").expect("CustomName is saved")),
        name_text(&styled),
        "a same-text rename keeps its new colour"
    );
}
