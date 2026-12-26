//! The generated component ids against the registries report the prepared data makes from the player's jar.
use super::component;
use crate::registry::Builtin;

#[test]
#[ignore = "daily"]
fn the_generated_component_ids_are_the_jars() {
    let root = crate::prepared_test_root::prepared_root(&[&["registries.json"]]);
    let builtin = Builtin::load(&root.join("registries.json")).unwrap();
    let registry = "minecraft:data_component_type";
    let ids = builtin
        .get(registry)
        .expect("the report has the data component registry");
    assert_eq!(
        ids.names.len(),
        component::NAMES.len(),
        "a component was added or removed: regenerate"
    );
    for (id, name) in component::NAMES.iter().enumerate() {
        assert_eq!(ids.id(name), Some(id as i32), "{name}");
    }
    // The constants are the table's: spot-check a few the codecs read.
    assert_eq!(
        component::NAMES[component::CUSTOM_DATA as usize],
        "minecraft:custom_data"
    );
    assert_eq!(
        component::NAMES[component::CAN_PLACE_ON as usize],
        "minecraft:can_place_on"
    );
    assert_eq!(
        component::NAMES[component::SIGN_TEXT_FRONT as usize],
        "minecraft:sign_text_front"
    );
}
