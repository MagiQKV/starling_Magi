use sunrise_core::{nbt::Tag, position::BlockPos};
use sunrise_world::level::{TemplateSettings, flags};

use crate::game::native_entity_refs::tests::{prepare_entity_ticking_neighborhood, with_game};
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::commands_common::entity_key_of;
use sunrise_world::worldgen::structure::{Mirror, Rotation};

#[test]
#[ignore = "daily"]
fn live_structure_section_order() {
    run_live_structure_section_order();
}

#[inline(always)]
pub(in crate::game) fn run_live_structure_section_order() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
            prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(4, 4));
            let mut summon = |label, at| {
                let tag = format!(r#"{{Tags:["{label}"]}}"#);
                game.summon_with_nbt(lp, "minecraft:armor_stand", at, &tag)
                    .unwrap()
                    .unwrap()
            };
            let source = [-12.5, 2.0, -12.5];
            let reentered = summon("reentered", source);
            summon("resident", [-8.5, 2.0, -12.5]);
            summon("low", [-12.5, -2.0, -12.5]);
            summon("positive_z", [-12.5, 2.0, 4.5]);
            summon("positive_x", [4.5, 2.0, -12.5]);
            assert!(
                game.place_teleport_filed(
                    lp,
                    reentered,
                    [-12.5, 2.0, 4.5],
                    None,
                    [false; 3],
                    false
                )
                .is_some()
            );
            assert!(
                game.place_teleport_filed(lp, reentered, source, None, [false; 3], false)
                    .is_some()
            );

            let name = "test:section_order";
            assert!(game.save_structure_area(
                lp,
                name,
                [-16, -4, -16],
                [32, 8, 32],
                false,
                "",
                false,
                true
            ));
            let entry = game.template_entry(name).unwrap();
            let label = |tag: &Tag| {
                let Some(Tag::List(tags)) = tag.get("Tags") else {
                    panic!("expected entity tags");
                };
                let [Tag::String(label)] = tags.as_slice() else {
                    panic!("expected one fixture label");
                };
                label.to_string_lossy()
            };
            let Some(Tag::List(entities)) = entry.tag.get("entities") else {
                panic!("expected captured entities");
            };
            let captured: Vec<_> = entities
                .iter()
                .map(|row| label(row.get("nbt").unwrap()))
                .collect();

            game.install_live_features();
            let before = game.server.next_entity;
            let settings = TemplateSettings {
                mirror: Mirror::None,
                rotation: Rotation::None,
                pivot: [0; 3],
                ignore_entities: false,
                known_shape: true,
                integrity: 1.0,
                seed: 0,
                flags: flags::UPDATE_CLIENTS,
            };
            assert!(game.place_template_entry(
                lp,
                &entry,
                BlockPos::new(48, -4, 48),
                settings,
                Mirror::None,
                Rotation::None
            ));
            let mut ids: Vec<_> = lp
                .common
                .lv
                .bodies
                .armor_stands
                .iter()
                .filter_map(|(key, _)| lp.common.lv.store.base(key).map(|base| base.id.get()))
                .filter(|&id| id > before)
                .collect();
            ids.sort_unstable();
            let placed: Vec<_> = ids
                .iter()
                .map(|&id| {
                    let key = entity_key_of(&lp.common.lv.store, id).unwrap();
                    label(lp.common.lv.store.raw(key).unwrap())
                })
                .collect();

            let expected = ["positive_z", "resident", "reentered", "low", "positive_x"];
            assert_eq!(captured, expected);
            assert_eq!(placed, expected);
            println!(
                "structure-order: {}",
                serde_json::json!({"captured": captured, "placed": placed})
            );
        });
    });
}
