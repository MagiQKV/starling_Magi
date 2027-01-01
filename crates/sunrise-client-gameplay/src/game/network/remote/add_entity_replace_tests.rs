#![cfg(all(test, feature = "client"))]
//! `AddEntity` at a held id discards any prior occupant across client tables (#6871).

use super::native_client_session::tests::logged_client;
use super::native_entity_refs::tests::with_game_role_client;
use crate::game::{ClientGame, ClientTurn};
use sunrise_core::prepared_test_support::{SERVER_INPUTS, STREAMING_INPUTS};
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::execution_role::ExecutionRole;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ClientOccupant;

fn add_entity(game: &mut ClientGame<'_>, lp: &mut ClientTurn, id: i32, uuid: u128, kind: &str) {
    let kind = game
        .client
        .remote
        .as_ref()
        .unwrap()
        .builtin
        .get("minecraft:entity_type")
        .unwrap()
        .id(kind)
        .unwrap();
    game.handle_packet(
        lp,
        C::AddEntity(play::AddEntity {
            id,
            uuid,
            kind,
            position: [2.5, 64.0, 2.5],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }),
    )
    .unwrap();
}

/// Every body column of the level holding `key`, whichever kind put a row there.
fn bodies_holding(lp: &ClientTurn, key: EntityKey) -> Vec<&'static str> {
    let b = &lp.common.lv.bodies;
    [
        ("mobs", b.mobs.get(key).is_some()),
        ("dropped", b.items.get(key).is_some()),
        ("orbs", b.orbs.get(key).is_some()),
        ("boats", b.boats.get(key).is_some()),
        ("carts", b.carts.get(key).is_some()),
        ("armor_stands", b.armor_stands.get(key).is_some()),
        ("tnts", b.tnts.get(key).is_some()),
        ("falling", b.falling.get(key).is_some()),
        ("projectiles", b.projectiles.get(key).is_some()),
        ("rockets", b.rockets.get(key).is_some()),
        ("tridents", b.tridents.get(key).is_some()),
        ("crystals", b.crystals.get(key).is_some()),
        ("cushions", b.cushions.get(key).is_some()),
        ("item_frames", b.item_frames.get(key).is_some()),
        ("paintings", b.paintings.get(key).is_some()),
        ("fangs", b.fangs.get(key).is_some()),
        ("bolts", b.bolts.get(key).is_some()),
        ("ominous_spawners", b.ominous_spawners.get(key).is_some()),
        ("breath_clouds", b.clouds.get(key).is_some()),
        ("dragon", b.dragons.get(key).is_some()),
        ("knots", b.knots.get(key).is_some()),
        ("eyes", b.eyes.get(key).is_some()),
        ("hooks", b.hooks.get(key).is_some()),
        ("others", b.others.get(key).is_some()),
    ]
    .into_iter()
    .filter_map(|(table, held)| held.then_some(table))
    .collect()
}

/// Every client table holding `id`: one level's stores, whichever kind put a row there.
fn tables_holding(game: &ClientGame<'_>, lp: &ClientTurn, id: i32) -> Vec<&'static str> {
    let key = game.client.replicas.key_by_wire_i32(id);
    let mut tables = key.map_or_else(Vec::new, |key| bodies_holding(lp, key));
    let mut holds = |present: bool, table: &'static str| {
        if present {
            tables.push(table);
        }
    };
    holds(
        game.client
            .remote
            .as_ref()
            .is_some_and(|r| r.general.rows.contains_key(&id))
            || key.is_some_and(|key| lp.common.lv.bodies.general.get(key).is_some()),
        "general",
    );
    holds(
        game.client.remote_clouds.iter().any(|c| c.id == id as u32),
        "clouds",
    );
    holds(game.client.interactions.contains_key(&id), "interactions");
    holds(
        key.is_some_and(|key| game.client.display_render.0.get(key).is_some()),
        "text_displays",
    );
    tables
}

fn mob<'a>(game: &ClientGame<'_>, lp: &'a ClientTurn, id: i32) -> &'a Mob {
    let key = game
        .client
        .replicas
        .key_by_wire_i32(id)
        .expect("the mob is replicated");
    lp.common
        .lv
        .bodies
        .mobs
        .get(key)
        .expect("the mob has a body")
}

/// The first passenger the riding graph seats on `vehicle`.
fn first_passenger(game: &ClientGame<'_>, vehicle: i32) -> Option<EntityKey> {
    let key = game.client.replicas.key_by_wire_i32(vehicle)?;
    game.client
        .replica_store
        .view()
        .riding()
        .first_passenger(ClientOccupant(key))
        .map(ClientOccupant::key)
}

/// A held id belongs only to its new replica after `AddEntity`, detaching vehicle and leash links.
#[test]
#[ignore = "daily"]
fn a_new_entity_at_a_held_id_discards_every_previous_occupant() {
    mod_platform::testing::with_mods(Default::default(), || {
        let root = crate::prepared_test_root::prepared_root(&[
            STREAMING_INPUTS,
            SERVER_INPUTS,
            &["entity-models.json", "gameplay-facts.json"],
        ]);
        with_game_role_client(root, ExecutionRole::Client, |game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                // (old kind, its table, new kind, its table, the target the id resolves to).
                let cases: [(&str, &str, &str, &str, fn(u32) -> Target); 8] = [
                    (
                        "minecraft:zombie",
                        "mobs",
                        "minecraft:painting",
                        "paintings",
                        Target::Painting,
                    ),
                    (
                        "minecraft:painting",
                        "paintings",
                        "minecraft:zombie",
                        "mobs",
                        Target::Mob,
                    ),
                    (
                        "minecraft:zombie",
                        "mobs",
                        "minecraft:arrow",
                        "projectiles",
                        Target::Projectile,
                    ),
                    (
                        "minecraft:arrow",
                        "projectiles",
                        "minecraft:zombie",
                        "mobs",
                        Target::Mob,
                    ),
                    (
                        "minecraft:zombie",
                        "mobs",
                        "minecraft:experience_orb",
                        "orbs",
                        Target::Orb,
                    ),
                    (
                        "minecraft:zombie",
                        "mobs",
                        "minecraft:armor_stand",
                        "armor_stands",
                        Target::Stand,
                    ),
                    (
                        "minecraft:zombie",
                        "mobs",
                        "minecraft:item_frame",
                        "item_frames",
                        Target::Frame,
                    ),
                    (
                        "minecraft:item_frame",
                        "item_frames",
                        "minecraft:zombie",
                        "mobs",
                        Target::Mob,
                    ),
                ];
                for (case, (old_kind, old_table, new_kind, new_table, target)) in
                    cases.iter().enumerate()
                {
                    let id = 701 + case as i32;
                    let old_uuid = 0x1000 + id as u128;
                    let new_uuid = 0x2000 + id as u128;
                    add_entity(game, lp, id, old_uuid, old_kind);
                    assert!(
                        tables_holding(game, lp, id).contains(old_table),
                        "{old_kind} should occupy {old_table} before the packet"
                    );
                    let old_key = game.client.replicas.key_by_wire_i32(id);

                    add_entity(game, lp, id, new_uuid, new_kind);
                    assert_eq!(
                        tables_holding(game, lp, id),
                        vec![*new_table],
                        "{old_kind} -> {new_kind} left a row behind (#6871)"
                    );
                    let new_key = game.client.replicas.key_by_wire_i32(id);
                    if let Some(old_key) = old_key
                        && Some(old_key) != new_key
                    {
                        assert_eq!(
                            bodies_holding(lp, old_key),
                            Vec::<&str>::new(),
                            "{old_kind} -> {new_kind} left the retired body behind (#6871)"
                        );
                    }
                    let remote = game.client.remote.as_ref().unwrap();
                    assert_eq!(game.client.tracked_entity(id).unwrap().0, *new_kind);
                    assert_eq!(remote.level_entity_uuids.get(&id), Some(&new_uuid));
                    assert_eq!(remote.level_uuids.get(&new_uuid), Some(&id));
                    assert_ne!(
                        remote.level_uuids.get(&old_uuid),
                        Some(&id),
                        "the retired {old_kind}'s uuid still names the id"
                    );

                    let entity = game
                        .entity(lp, id as u32)
                        .expect("the new replica resolves");
                    assert_eq!(
                        game.native_client_entity_target(lp, entity),
                        Some(target(id as u32))
                    );
                }
                // Replacing a passenger clears the surviving vehicle's rider state.
                let (horse_id, rider_id) = (810, 811);
                add_entity(game, lp, horse_id, 0x3810, "minecraft:horse");
                add_entity(game, lp, rider_id, 0x3811, "minecraft:zombie");
                game.handle_packet(
                    lp,
                    C::SetPassengers(play::SetPassengers {
                        vehicle: horse_id,
                        passengers: vec![rider_id],
                    }),
                )
                .unwrap();
                assert_eq!(
                    first_passenger(game, horse_id),
                    game.client.replicas.key_by_wire_i32(rider_id)
                );
                assert!(first_passenger(game, horse_id).is_some());
                add_entity(game, lp, rider_id, 0x4811, "minecraft:painting");
                assert_eq!(
                    first_passenger(game, horse_id),
                    None,
                    "surviving horse must clear rider after passenger replacement"
                );

                // Replacing a resolved leash holder clears the surviving mob's leash; pending holders survive.
                let (cow_id, holder_id, pending_cow_id, pending_holder_id) = (820, 821, 822, 823);
                add_entity(game, lp, cow_id, 0x3820, "minecraft:cow");
                add_entity(game, lp, holder_id, 0x3821, "minecraft:villager");
                game.handle_packet(
                    lp,
                    C::SetEntityLink(play::SetEntityLink {
                        source: cow_id,
                        dest: holder_id,
                    }),
                )
                .unwrap();
                add_entity(game, lp, pending_cow_id, 0x3822, "minecraft:cow");
                game.handle_packet(
                    lp,
                    C::SetEntityLink(play::SetEntityLink {
                        source: pending_cow_id,
                        dest: pending_holder_id,
                    }),
                )
                .unwrap();
                add_entity(game, lp, holder_id, 0x4821, "minecraft:zombie");
                assert_eq!(
                    mob(game, lp, cow_id).extra.leash,
                    None,
                    "resolved leash holder eviction must not jump to replacement entity"
                );
                assert_eq!(
                    mob(game, lp, pending_cow_id).extra.leash,
                    Some(sunrise_sim::mobs::leash::Holder::Mob(
                        pending_holder_id as u32
                    )),
                    "pending unresolved holder must stay until it arrives"
                );
            });
        });
    });
}
