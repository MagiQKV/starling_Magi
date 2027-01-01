//! A death's loot reads the `vehicle` of `EntityPredicate`: a mob riding a boat or a minecart (`#5239`).
use super::*;
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
use crate::game::server_side::ride_transitions::RideCause;
use sunrise_gameplay_common::game::boats_common::Boat;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};
use sunrise_world::loot::{LootData, PackOverlay};

const VEHICLE_LOOT_CHILD: &str = "SUNRISE_TEST_VEHICLE_LOOT_CHILD";

/// One pool per vehicle fact, so the drop names which predicate held.
const TABLE: &str = r#"{"pools":[
    {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}],
     "condition":{"type":"minecraft:entity_properties","entity":"this",
        "predicate":{"minecraft:vehicle":{"minecraft:entity_type":"minecraft:oak_boat"}}}},
    {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:gold_ingot"}],
     "condition":{"type":"minecraft:entity_properties","entity":"this",
        "predicate":{"minecraft:vehicle":{"minecraft:entity_type":"minecraft:birch_boat"}}}},
    {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}],
     "condition":{"type":"minecraft:entity_properties","entity":"this",
        "predicate":{"minecraft:vehicle":{"minecraft:entity_type":"minecraft:oak_boat","minecraft:flags":{"is_on_fire":true}}}}}
]}"#;

/// Binds `files` over an empty item registry and installs them as the server's loot.
pub(in crate::game) fn install_loot(game: &mut ServerGame<'_>, files: &[(String, Vec<Vec<u8>>)]) {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("items.json"), "{}").unwrap();
    let defaults = sunrise_world::item_defaults::read(root.path()).unwrap();
    let loot = {
        let tags = game
            .server
            .world_tables
            .0
            .as_ref()
            .expect("the world's tag generation")
            .tag_generation();
        LootData::load(
            root.path(),
            &PackOverlay::new(files),
            &defaults,
            |_| {},
            &crate::game::loot_facts::generation_sources(tags, game.items()),
        )
        .unwrap()
    };
    let mut items = game.items().clone();
    items.set_loot_generation(loot.generation_arc());
    game.common.server_items = Some(std::sync::Arc::new(items));
    game.server
        .server_loot
        .0
        .set(Some(std::sync::Arc::new(loot)));
}

pub(in crate::game) fn spawn_boat(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
    wood: &str,
) -> EntityKey {
    let boat = Boat::new(wood.into(), Vec3::ZERO, 0.0);
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        boat.kind(),
        [0, 0, 0, id as i32],
        Vec3::ZERO,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_boat(lp, base, ColdBase::new(), boat)
}

/// A zombie that just took fall damage, riding the boat `mount`.
fn spawn_victim(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
    mount: u32,
) -> EntityKey {
    let zombie = game
        .res
        .mob_types()
        .get("minecraft:zombie")
        .unwrap()
        .clone();
    let mut victim = Mob::new(zombie, 0.0);
    victim.last_damage = Some((sunrise_sim::mobs::Damage::fall(), 0));
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        victim.kind.type_key,
        [0, 0, 0, id as i32],
        Vec3::ZERO,
        DEFAULT_MAX_AIR,
    );
    let key = game.admit_new_mob(lp, base, ColdBase::new(), victim);
    assert!(game.mount_with_cause(lp, id, mount, RideCause::Load));
    key
}

/// The item entities a real death of `victim` spawns, by item id.
fn death_drops(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    victim: EntityKey,
) -> Vec<String> {
    let before: Vec<EntityKey> = lp
        .common
        .lv
        .bodies
        .items
        .iter()
        .map(|(key, _)| key)
        .collect();
    let body = lp.common.lv.bodies.mobs.get(victim).unwrap().clone();
    let base = lp.common.lv.store.base(victim).copied().unwrap();
    let synced = crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced(
        &lp.common.lv.store,
        victim,
    )
    .unwrap();
    game.mob_die(lp, &body, &base, synced.read());
    lp.common
        .lv
        .bodies
        .items
        .iter()
        .filter(|(key, _)| !before.contains(key))
        .map(|(_, item)| item.stack.item.to_string())
        .collect()
}

/// A plain entity roll of `test:vehicle` with mob `id` as `this`, by item id.
fn table_drops(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
) -> Vec<String> {
    let this = game
        .loot_subject(lp, crate::game::commands::Target::Mob(id))
        .expect("the mob is a loot subject");
    let roll = crate::game::loot_rolls::EntityRoll {
        table: "test:vehicle",
        this: Some(&this),
        ..Default::default()
    };
    game.roll_entity_loot(lp, &roll)
        .expect("the table rolls")
        .iter()
        .map(|stack| stack.item.to_string())
        .collect()
}

/// A zombie riding a boat reaches the `vehicle` predicate with the boat's type and fire state, and a birch boat keeps its own pool.
#[test]
#[ignore = "daily"]
fn a_boat_mount_reaches_the_death_loot_vehicle_predicate() {
    if run_fresh_cases(
        "game::server_side::creatures_server::vehicle_loot_tests::a_boat_mount_reaches_the_death_loot_vehicle_predicate",
        VEHICLE_LOOT_CHILD,
        &["death_drops"],
    ) {
        return;
    }
    // Install is idempotent and a test binary outside `deps/` needs it explicitly.
    mod_platform::__private::test_platform::install();
    let files = vec![
        (
            "loot_table/test:vehicle".to_owned(),
            vec![TABLE.as_bytes().to_vec()],
        ),
        (
            "loot_table/minecraft:entities/zombie".to_owned(),
            vec![TABLE.as_bytes().to_vec()],
        ),
    ];

    with_game(|game| {
        game.with_turn(|game, lp| {
            install_loot(game, &files);
            let oak = spawn_boat(game, lp, 70, "oak");
            spawn_boat(game, lp, 72, "birch");
            let victim = spawn_victim(game, lp, 71, 70);

            assert_eq!(table_drops(game, lp, 71), ["minecraft:diamond"]);
            assert_eq!(death_drops(game, lp, victim), ["minecraft:diamond"]);

            assert!(game.set_store_fire_ticks(lp, oak, 1));
            assert_eq!(
                table_drops(game, lp, 71),
                ["minecraft:diamond", "minecraft:emerald"]
            );
            assert_eq!(
                death_drops(game, lp, victim),
                ["minecraft:diamond", "minecraft:emerald"],
                "the fire fact reaches the vehicle predicate"
            );

            assert!(game.mount_with_cause(lp, 71, 72, RideCause::Load));
            assert_eq!(table_drops(game, lp, 71), ["minecraft:gold_ingot"]);
            assert_eq!(
                death_drops(game, lp, victim),
                ["minecraft:gold_ingot"],
                "the oak predicates do not match a birch boat"
            );
        })
    });
}

/// A boat mount also answers a plain entity roll, not only the death table: both read the entity as `this`.
#[test]
#[ignore = "daily"]
fn the_target_projection_is_the_entity_the_roll_reads() {
    if run_fresh_cases(
        "game::server_side::creatures_server::vehicle_loot_tests::the_target_projection_is_the_entity_the_roll_reads",
        VEHICLE_LOOT_CHILD,
        &["target_projection"],
    ) {
        return;
    }
    // Install is idempotent and a test binary outside `deps/` needs it explicitly.
    mod_platform::__private::test_platform::install();
    let files = vec![(
        "loot_table/test:vehicle".to_owned(),
        vec![TABLE.as_bytes().to_vec()],
    )];

    with_game(|game| {
        game.with_turn(|game, lp| {
            install_loot(game, &files);
            spawn_boat(game, lp, 70, "oak");
            spawn_victim(game, lp, 71, 70);

            assert_eq!(table_drops(game, lp, 71), ["minecraft:diamond"]);
        })
    });
}
