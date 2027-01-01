//! Lookup and save order of the entities a chunk loads with, across storage
//! families, of an entity spawned during play and of one that crosses into
//! another section. `tools/test_chunk_entity_order_parity.py` compares the
//! printed sequences with the real `PersistentEntitySectionManager`.
use std::collections::HashSet;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_gameplay::game::server_side::persist::ChunkKey;
use sunrise_level::chunk::Chunk;
use sunrise_sim::entity_nbt;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::entity_store::FamilyBody;
use sunrise_sim::store::key::EntityKey;
use {
    sunrise_gameplay::game::native_entity_refs::tests::collect_game_all_entities,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn doubles(values: [f64; 3]) -> Tag {
    Tag::List(
        values
            .into_iter()
            .map(|v| Tag::Double(v.to_bits()))
            .collect(),
    )
}

/// A saved record named by the last int of its UUID.
fn saved(kind: &str, n: i32, at: [f64; 3], extra: Vec<(&str, Tag)>) -> Tag {
    let mut fields = vec![
        ("id", Tag::String(kind.into())),
        ("UUID", Tag::IntArray(vec![2703, 0, 0, n])),
        ("Pos", doubles(at)),
    ];
    fields.extend(extra);
    Tag::compound(fields)
}

fn name(tag: &Tag) -> i32 {
    entity_nbt::uuid(tag).unwrap()[3]
}

/// Every lookup member's name, in lookup order.
fn lookup_order(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> Vec<i32> {
    let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
    let members = collect_game_all_entities(game, lp, level).unwrap();
    members
        .into_iter()
        .filter_map(|e| {
            sunrise_gameplay_common::game::commands_common::entity_uuid_of(
                &lp.common.lv.store,
                e.id().get(),
            )
        })
        .filter(|uuid| uuid[0] == 2703)
        .map(|uuid| uuid[3])
        .collect()
}

fn saved_order(chunks: &[(ChunkKey, Vec<Tag>)]) -> Vec<Vec<i32>> {
    chunks
        .iter()
        .map(|(key, tags)| {
            let mut line = vec![key.0, key.1];
            line.extend(tags.iter().map(name));
            println!("saved-order: {line:?}");
            line
        })
        .collect()
}

fn snapshot(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> Vec<i32> {
    let order = lookup_order(game, lp);
    println!("load-order: {order:?}");
    order
}

#[test]
#[ignore = "daily"]
fn chunk_loaded_families_keep_vanilla_lookup_and_save_order() {
    run_chunk_loaded_families_keep_vanilla_lookup_and_save_order();
}

pub(crate) fn run_chunk_loaded_families_keep_vanilla_lookup_and_save_order() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            let a = (0, 0);
            let b = (1, 0);
            for key in [a, b] {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
            }
            let item = Tag::compound([
                ("id", Tag::String("minecraft:stone".into())),
                ("count", Tag::Int(1)),
            ]);
            let sand = Tag::compound([("Name", Tag::String("minecraft:sand".into()))]);
            // Chunk (0, 0) as vanilla stored it: one root per family, in sections
            // 4, 0 and -2 (the item and the armor stand), a pig riding the boat.
            let first = vec![
                saved("minecraft:tnt", 1, [2.5, 70.0, 2.5], vec![]),
                saved("minecraft:pig", 2, [3.5, 70.0, 3.5], vec![]),
                saved("minecraft:arrow", 3, [4.5, 70.0, 4.5], vec![]),
                saved(
                    "minecraft:oak_boat",
                    4,
                    [5.5, 70.0, 5.5],
                    vec![(
                        "Passengers",
                        Tag::List(vec![saved("minecraft:pig", 5, [5.5, 70.0, 5.5], vec![])]),
                    )],
                ),
                saved("minecraft:item", 6, [6.5, 10.0, 6.5], vec![("Item", item)]),
                saved(
                    "minecraft:falling_block",
                    7,
                    [7.5, 70.0, 7.5],
                    vec![("BlockState", sand)],
                ),
                saved("minecraft:armor_stand", 8, [8.5, -20.0, 8.5], vec![]),
            ];
            let second = vec![
                saved("minecraft:minecart", 9, [18.5, 70.0, 2.5], vec![]),
                saved("minecraft:zombie", 10, [19.5, 70.0, 2.5], vec![]),
                saved("minecraft:end_crystal", 13, [22.5, 70.0, 2.5], vec![]),
                saved(
                    "minecraft:experience_orb",
                    11,
                    [20.5, 70.0, 2.5],
                    vec![("Value", Tag::Short(3)), ("Count", Tag::Int(1))],
                ),
                saved("minecraft:snowball", 12, [21.5, 70.0, 2.5], vec![]),
            ];
            lp.common.lv.world.queue_entity_nbt(a, first);
            lp.common.lv.world.queue_entity_nbt(b, second);
            game.spawn_loaded_entities(lp);
            let mut lookup = vec![snapshot(game, lp)];
            // The chunk unloads with what it stores, then loads that again.
            let unloaded = game.entity_chunks(lp, &HashSet::from([a]), true);
            let unload = saved_order(&unloaded);
            lookup.push(snapshot(game, lp));
            for (key, tags) in unloaded {
                lp.common.lv.world.queue_entity_nbt(key, tags);
            }
            game.spawn_loaded_entities(lp);
            lookup.push(snapshot(game, lp));
            // The pig leaves through a portal and comes back.
            let pig = game.mob_by_uuid(lp, [2703, 0, 0, 2]).unwrap();
            let tag = game.vehicle_tree_nbt(lp, pig).unwrap();
            game.remove_vehicle_tree(lp, pig);
            lookup.push(snapshot(game, lp));
            // An arrow is fired while the pig is away, then the pig comes back.
            let arrow = sunrise_sim::projectiles::Projectile::new(
                sunrise_sim::projectiles::ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::new(21.5, 70.0, 2.5),
                None,
            );
            let arrow_id = game.take_entity_id();
            let kind = mod_api::__private::resolved_entity_type_key(arrow.entity_type()).unwrap();
            let base = EntityBase::new(
                mod_api::EntityId::new(arrow_id).unwrap(),
                kind,
                [2703, 0, 0, 14],
                arrow.previous,
                DEFAULT_MAX_AIR,
            );
            let bounds = arrow.bounds_at(arrow.previous);
            sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
                game,
                lp,
                base,
                ColdBase::new(),
                bounds,
                FamilyBody::for_kind(kind),
                &[],
                true,
                move |bodies, key| {
                    bodies.projectiles.insert(key, arrow);
                },
            )
            .unwrap();
            game.load_mob(lp, tag, None).unwrap();
            lookup.push(snapshot(game, lp));
            // The TNT falls from section 4 into section -2, behind the armor stand.
            let tnt = lp
                .common
                .lv
                .bodies
                .tnts
                .iter()
                .map(|(key, _)| lp.common.lv.store.base(key).unwrap())
                .find(|base| base.uuid == [2703, 0, 0, 1])
                .unwrap();
            let (tnt, from) = (tnt.id.get(), tnt.position());
            let tnt = game.entity(lp, tnt).unwrap();
            assert!(tnt.teleport_to(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                [from.x, -20.0, from.z],
                None
            ));
            lookup.push(snapshot(game, lp));
            let mut chunks = game.entity_chunks(lp, &HashSet::from([a, b]), false);
            chunks.sort_by_key(|(key, _)| *key);
            let save = saved_order(&chunks);
            // VanillaChunkEntityOrderOracle's sequences for the same records.
            assert_eq!(
                lookup,
                vec![
                    vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 13, 11, 12],
                    vec![9, 10, 13, 11, 12],
                    vec![9, 10, 13, 11, 12, 6, 1, 2, 3, 4, 5, 7, 8],
                    vec![9, 10, 13, 11, 12, 6, 1, 3, 4, 5, 7, 8],
                    vec![9, 10, 13, 11, 12, 6, 1, 3, 4, 5, 7, 8, 14, 2],
                    vec![9, 10, 13, 11, 12, 6, 1, 3, 4, 5, 7, 8, 14, 2],
                ]
            );
            assert_eq!(unload, vec![vec![0, 0, 6, 1, 2, 3, 4, 7, 8]]);
            assert_eq!(
                save,
                vec![
                    vec![0, 0, 6, 3, 4, 7, 2, 8, 1],
                    vec![1, 0, 9, 10, 13, 11, 12, 14]
                ]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_crossing_without_a_listener_saves_after_the_entity_already_in_the_section() {
    run_a_crossing_without_a_listener_saves_after_the_entity_already_in_the_section();
}

pub(crate) fn run_a_crossing_without_a_listener_saves_after_the_entity_already_in_the_section() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            assert!(!mod_api::__private::listened(
                mod_api::HookId::EntityEnteringSection
            ));
            let key = (0, 0);
            lp.common
                .lv
                .world
                .chunks
                .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
            // The pig joins first, in section 0; the zombie after it, in section 4.
            lp.common.lv.world.queue_entity_nbt(
                key,
                vec![
                    saved("minecraft:pig", 1, [3.5, 10.0, 3.5], vec![]),
                    saved("minecraft:zombie", 2, [2.5, 70.0, 2.5], vec![]),
                ],
            );
            game.spawn_loaded_entities(lp);
            let save =
                |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                    saved_order(&game.entity_chunks(lp, &HashSet::from([key]), false))
                };
            assert_eq!(save(game, lp), vec![vec![0, 0, 1, 2]]);
            // The pig walks up into section 4, which already holds the zombie.
            let id = game.mob_by_uuid(lp, [2703, 0, 0, 1]).unwrap();
            let from = lp
                .common
                .lv
                .store
                .base(entity_key(lp, id).unwrap())
                .unwrap()
                .position();
            let pig = game.entity(lp, id).unwrap();
            assert!(pig.teleport_to(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                [from.x, 70.0, from.z],
                None
            ));
            // Vanilla's onMove puts it at the end of that section, after the zombie.
            assert_eq!(save(game, lp), vec![vec![0, 0, 2, 1]]);
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
