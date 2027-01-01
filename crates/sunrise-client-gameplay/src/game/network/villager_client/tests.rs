use crate::game::client_side::villager_client_client::receive;
use std::sync::Arc;
use sunrise_client::mobs::render;
use sunrise_gameplay_common::game::villager_client::{Builtin, Mob, ResolvedProfessions, Value};
use sunrise_protocol::entity_data::serializer;
use sunrise_sim::mobs::{MobSyncedWork, MobTypes};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
fn table() -> ResolvedProfessions {
    ordered_table(&["test:engineer"])
}
fn ordered_table(names: &[&str]) -> ResolvedProfessions {
    let id = |name| mod_api::Identifier::parse(name).unwrap();
    ResolvedProfessions::prepare(
        names
            .iter()
            .map(|name| {
                (
                    "test".into(),
                    mod_api::ProfessionDefinition {
                        key: mod_api::ProfessionKey(id(name)),
                        workstations: vec![],
                        held_poi: vec![],
                        acquirable_poi: vec![],
                        requested_items: vec![],
                        secondary_blocks: vec![],
                        work_sound: None,
                        trades: vec![],
                    },
                )
            })
            .collect(),
        |_, _| true,
    )
    .unwrap()
}
fn receive_profession(client: &mut Mob, index: u8, slot: i32, table: &ResolvedProfessions) {
    let base = EntityBase::new(
        mod_api::EntityId::new(2).unwrap(),
        client.kind.type_key,
        [0; 4],
        sunrise_core::geometry::Vec3::ZERO,
        DEFAULT_MAX_AIR,
    );
    let values = [(
        index,
        serializer::VILLAGER_DATA,
        Value::Ids(vec![0, slot, 1]),
    )];
    receive(client, &base, &values, &Builtin::default(), 99, table);
}
fn roundtrip(kind: &str, index: u8, custom: bool, texture: &str) {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES").expect("prepared resources"),
    );
    let types = MobTypes::load(&root).unwrap();
    let kind = Arc::new(types.types.get(kind).unwrap().clone());
    let mut client = Mob::new(kind, 0.0);
    let client_table = if custom {
        table()
    } else {
        ResolvedProfessions::vanilla()
    };
    let profession = if custom {
        "test:engineer"
    } else {
        "minecraft:farmer"
    };
    let slot = client_table
        .resolve(profession)
        .expect("registered profession");
    receive_profession(&mut client, index, slot as i32, &client_table);
    let synced = MobSyncedWork::for_mob(&client, None);
    render::villager_client::install(&client_table, &Default::default());
    assert_eq!(client.extra.profession.id(), profession);
    assert!(
        render::layers(&client, synced.read(), 0.0)
            .iter()
            .any(|layer| layer.texture == texture)
    );
}
#[test]
#[ignore = "daily"]
fn engineer_metadata_and_villager_texture() {
    roundtrip(
        "minecraft:villager",
        19,
        true,
        "test:entity/villager/profession/engineer",
    );
}
#[test]
#[ignore = "daily"]
fn engineer_metadata_and_zombie_texture() {
    roundtrip(
        "minecraft:zombie_villager",
        20,
        true,
        "test:entity/zombie_villager/profession/engineer",
    );
}
#[test]
#[ignore = "daily"]
fn vanilla_farmer_metadata_and_texture() {
    roundtrip(
        "minecraft:villager",
        19,
        false,
        "entity/villager/profession/farmer",
    );
}

#[test]
#[ignore = "daily"]
fn villager_client_packet_slots_and_unresolved_identity() {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let types = MobTypes::load(&root).unwrap();
    let client_table = ordered_table(&["test:engineer", "test:surveyor"]);
    for (species, index) in [
        ("minecraft:villager", 19),
        ("minecraft:zombie_villager", 20),
    ] {
        let kind = Arc::new(types.types[species].clone());
        for (expected_slot, expected_id, layer) in [
            (14, "minecraft:weaponsmith", true),
            (15, "test:engineer", true),
            (16, "test:surveyor", true),
            (0, "minecraft:none", false),
        ] {
            let mut client = Mob::new(kind.clone(), 0.0);
            receive_profession(&mut client, index, expected_slot, &client_table);
            assert_eq!(client.extra.profession.id(), expected_id);
            assert_eq!(
                client_table.state_index(&client.extra.profession),
                Some(expected_slot as usize)
            );
            match &client.extra.profession {
                sunrise_sim::mobs::villager::ProfessionState::Registered { slot, .. } => {
                    assert_eq!(*slot, expected_slot as u16);
                }
                state => assert_eq!(state.index(), Some(expected_slot as u8)),
            }
            let synced = MobSyncedWork::for_mob(&client, None);
            render::villager_client::install(&client_table, &Default::default());
            assert_eq!(
                render::layers(&client, synced.read(), 0.0)
                    .iter()
                    .any(|layer| layer.texture.contains("/profession/")),
                layer
            );
        }
    }
}
