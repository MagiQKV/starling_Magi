#![cfg(test)]
use mod_api::{
    Billboard, DisplayKind, DisplayRef, EntityRef, ItemDisplayContext, TextAlignment,
    Transformation,
};
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_items::items::ItemStack;

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use mod_api::{EntityId, Incarnation, WorldEpoch};
    use sunrise_core::{
        geometry::{Aabb, Vec3},
        nbt::Tag,
    };
    use sunrise_gameplay_common::game::api_values::TryIntoApi;
    use sunrise_gameplay_common::game::commands_common::{OtherEntity, entity_key_of};
    use sunrise_gameplay_common::game::test_fixtures::fixture_resident_column;
    use sunrise_sim::lan::track::{pack_entity_dirty, pack_entity_non_default};
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        entity_store::FamilyBody,
        key::EntityKey,
        occupant::ServerOccupant,
    };

    fn admit_other(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
        position: Vec3,
    ) {
        let type_key = mod_api::__private::resolved_entity_type_key(kind).unwrap();
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            type_key,
            [0, 0, 0, id as i32],
            position,
            DEFAULT_MAX_AIR,
        );
        let other = OtherEntity {
            size_answer: None,
            attachment_lifetime: Default::default(),
            knot_check: None,
            interaction: None,
            id,
            kind: kind.into(),
            position,
            yaw: 0.0,
            pitch: 0.0,
        };
        sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::new(),
            Aabb::new(position, position),
            FamilyBody::for_kind(type_key),
            &[],
            true,
            move |bodies, key| {
                bodies.others.insert(key, other);
            },
        )
        .unwrap();
    }

    fn push(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
    ) -> DisplayRef {
        game.options.dedicated = Some(Vec::new());
        admit_other(game, lp, id, kind, Vec3::new(1.0, 70.0, 1.0));
        let entity = game.entity(lp, id).unwrap();
        game.display(lp, entity).unwrap()
    }

    fn key_of(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> EntityKey {
        entity_key_of(&lp.common.lv.store, id).unwrap()
    }

    fn other(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &OtherEntity {
        lp.common.lv.bodies.others.get(key_of(lp, id)).unwrap()
    }

    fn dirty_slots(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Vec<u8> {
        let mut out = Vec::new();
        pack_entity_dirty(&lp.common.lv.store, key_of(lp, id), &mut out);
        out.iter().map(|entry| entry.index).collect()
    }

    fn spawn_metadata(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Vec<(u8, i32, sunrise_protocol::entity_data::Value)> {
        let mut out = Vec::new();
        pack_entity_non_default(&lp.common.lv.store, key_of(lp, id), &mut out);
        out.iter().map(|entry| entry.to_wire()).collect()
    }

    #[test]
    #[ignore = "daily"]
    fn displays_narrow_by_kind_and_share_the_display_state() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let text = push(game, lp, 21, "minecraft:text_display");
                let block = push(game, lp, 22, "minecraft:block_display");
                let item = push(game, lp, 23, "minecraft:item_display");
                assert_eq!(
                    text.kind(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(DisplayKind::Text)
                );
                assert_eq!(
                    block.kind(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(DisplayKind::Block)
                );
                assert_eq!(
                    item.kind(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(DisplayKind::Item)
                );
                assert_eq!(text.entity(), game.entity(lp, 21).unwrap());
                admit_other(game, lp, 24, "minecraft:marker", Vec3::ZERO);
                assert!(game.display(lp, game.entity(lp, 24).unwrap()).is_none());

                assert_eq!(
                    text.transformation(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(Transformation::IDENTITY)
                );
                let moved = Transformation {
                    translation: [0.0, 1.5, 0.0],
                    left_rotation: [0.0, 0.000_000_1, 0.0, 0.0],
                    scale: [2.0, 2.0, 2.0],
                    right_rotation: [0.0; 4],
                };
                // `Display.setTransformation` stores the parts as-is, not via the NBT codec.
                assert!(text.set_transformation(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    moved
                ));
                assert_eq!(
                    text.transformation(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(moved)
                );

                assert_eq!(
                    item.billboard(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(Billboard::Fixed)
                );
                assert!(item.set_billboard(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Billboard::Center
                ));
                assert_eq!(
                    item.billboard(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(Billboard::Center)
                );
                assert_eq!(
                    block.brightness(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(block.set_brightness(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some((15, 3))
                ));
                assert_eq!(
                    block.brightness(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some((15, 3))
                );
                assert!(!block.set_brightness(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Some((16, 0))
                ));
                assert!(block.set_brightness(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    None
                ));
                assert_eq!(
                    block.brightness(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    block.view_range(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(1.0)
                );
                assert!(block.set_view_range(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4.0
                ));
                assert_eq!(
                    block.view_range(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(4.0)
                );
                assert!(block.set_view_range(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    f32::INFINITY
                ));
                assert_eq!(
                    block.view_range(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(f32::INFINITY)
                );
                assert!(block.set_shadow_radius(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    0.5
                ));
                assert!(block.set_shadow_strength(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    0.25
                ));
                assert!(block.set_width(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    2.0
                ));
                assert!(block.set_height(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    3.0
                ));
                assert!(block.set_glow_color_override(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    0xff00ff
                ));
                assert_eq!(
                    (
                        block.shadow_radius(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        block.shadow_strength(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        block.width(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        block.height(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        block.glow_color_override(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        )
                    ),
                    (Some(0.5), Some(0.25), Some(2.0), Some(3.0), Some(0xff00ff))
                );
                assert!(item.set_interpolation_duration(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    8
                ));
                assert!(item.set_start_interpolation(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    -1
                ));
                assert!(item.set_teleport_duration(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    99
                ));
                assert_eq!(
                    (
                        item.interpolation_duration(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        item.start_interpolation(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        item.teleport_duration(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                    ),
                    (Some(8), Some(-1), Some(59))
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn display_kinds_keep_their_own_state_and_refuse_the_others() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let text = push(game, lp, 21, "minecraft:text_display");
                let block = push(game, lp, 22, "minecraft:block_display");
                let item = push(game, lp, 23, "minecraft:item_display");
                assert_eq!(
                    text.line_width(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(200)
                );
                assert_eq!(
                    text.background(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0x4000_0000)
                );
                assert_eq!(
                    text.text_opacity(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(-1)
                );
                assert_eq!(
                    text.alignment(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(TextAlignment::Center)
                );
                assert!(
                    text.set_text(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        mod_api::Text::literal("hello")
                    )
                    .unwrap()
                );
                assert!(text.set_line_width(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    80
                ));
                assert!(text.set_background(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    0x20ff0000
                ));
                assert!(text.set_text_opacity(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    100
                ));
                assert!(text.set_text_shadow(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert!(text.set_see_through(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert!(text.set_default_background(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert!(text.set_alignment(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    TextAlignment::Right
                ));
                assert_eq!(
                    text.text(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
                    .unwrap(),
                    mod_api::Text::literal("hello")
                );
                assert_eq!(
                    (
                        text.line_width(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        text.background(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        text.text_opacity(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        text.text_shadow(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        text.see_through(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        text.default_background(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        text.alignment(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                    ),
                    (
                        Some(80),
                        Some(0x20ff0000),
                        Some(100),
                        Some(true),
                        Some(true),
                        Some(true),
                        Some(TextAlignment::Right)
                    )
                );
                assert!(text.set_alignment(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    TextAlignment::Left
                ));
                assert!(text.set_text_shadow(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    false
                ));
                assert_eq!(
                    text.alignment(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(TextAlignment::Left)
                );
                assert_eq!(
                    text.text_shadow(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(false)
                );
                assert_eq!(
                    text.see_through(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(true)
                );

                let stone = game
                    .block_state_id("minecraft:stone")
                    .unwrap()
                    .try_into_api()
                    .unwrap();
                let stairs = game
                    .block_state_id("minecraft:oak_stairs[facing=east]")
                    .unwrap()
                    .try_into_api()
                    .unwrap();
                let air = game
                    .block_state_id("minecraft:air")
                    .unwrap()
                    .try_into_api()
                    .unwrap();
                assert_eq!(
                    block.block_state(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(air)
                );
                assert!(block.set_block_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    stone
                ));
                assert_eq!(
                    block.block_state(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(stone)
                );
                assert!(block.set_block_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    stairs
                ));
                assert_eq!(
                    block.block_state(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(stairs)
                );
                let invalid =
                    mod_api::__private::block_state_from_ordinal(stairs.block(), u16::MAX);
                assert!(!block.set_block_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    invalid
                ));
                assert_eq!(
                    block.block_state(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(stairs)
                );

                let sword = ItemStack {
                    item: "minecraft:diamond_sword".into(),
                    count: 1,
                    damage: 3,
                    extra: None,
                };
                assert_eq!(
                    item.with_item(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        |_| unreachable!("empty display")
                    ),
                    None::<()>
                );
                assert_eq!(
                    item.item_context(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(ItemDisplayContext::None)
                );
                let sword = sword.try_into_api().unwrap();
                assert_eq!(
                    item.set_item(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Some(sword.clone())
                    ),
                    Ok(true)
                );
                assert!(item.set_item_context(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    ItemDisplayContext::Head
                ));
                assert_eq!(
                    item.with_item(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        |stack| (stack.count(), stack.damage())
                    ),
                    Some((1, 3))
                );
                assert_eq!(
                    item.with_item(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        |stack| stack.project()
                    )
                    .flatten(),
                    Some(sword)
                );
                assert_eq!(
                    item.item_context(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(ItemDisplayContext::Head)
                );
                assert_eq!(
                    item.set_item(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        None
                    ),
                    Ok(true)
                );
                assert_eq!(
                    item.with_item(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        |_| unreachable!("empty display")
                    ),
                    None::<()>
                );

                // The wrong kind reads None and writes nothing.
                assert_eq!(
                    block
                        .text(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap(),
                    None
                );
                assert!(
                    !block
                        .set_text(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            mod_api::Text::literal("x")
                        )
                        .unwrap()
                );
                assert!(!text.set_block_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    stone
                ));
                assert_eq!(
                    text.block_state(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!block.set_item_context(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    ItemDisplayContext::Gui
                ));
                assert!(!item.set_alignment(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    TextAlignment::Left
                ));
                assert_eq!(
                    item.line_width(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn display_writes_reach_entity_data_and_the_saved_entity() {
        use sunrise_game_data::scoreboard::{comp_text, tag_to_json};
        use sunrise_protocol::entity_data::{Value, serializer};

        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let text = push(game, lp, 21, "minecraft:text_display");
                // No display fields in the raw record. An unrelated key still survives a save.
                game.replace_persist_raw(lp, 21, Some(Tag::compound([("keep", Tag::Int(7))])));
                assert!(
                    text.set_text(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        mod_api::Text::literal("saved")
                    )
                    .unwrap()
                );
                assert!(text.set_billboard(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Billboard::Vertical
                ));
                assert!(text.set_view_range(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    2.5
                ));
                assert!(text.set_start_interpolation(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    3
                ));
                assert_eq!(
                    text.text(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                    Some(mod_api::Text::literal("saved"))
                );
                assert_eq!(
                    text.view_range(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(2.5)
                );
                assert!(
                    lp.common
                        .lv
                        .store
                        .raw(key_of(lp, 21))
                        .and_then(|raw| raw.get("text"))
                        .is_none()
                );
                let metadata = spawn_metadata(lp, 21);
                let o = other(lp, 21);
                assert!(metadata.contains(&(15, serializer::BYTE, Value::Byte(1))));
                assert!(metadata.contains(&(17, serializer::FLOAT, Value::Float(2.5))));
                assert!(metadata.contains(&(
                    23,
                    serializer::COMPONENT,
                    Value::Text(Tag::String("saved".into())),
                )));
                let saved = game.other_to_nbt(lp, o, [1, 2, 3, 4]);
                assert_eq!(saved.get("keep"), Some(&Tag::Int(7)));
                assert_eq!(
                    saved.get("billboard"),
                    Some(&Tag::String("vertical".into()))
                );
                assert_eq!(saved.get("view_range"), Some(&Tag::Float(2.5f32.to_bits())));
                assert!(saved.get("start_interpolation").is_none());
                assert_eq!(
                    comp_text(&tag_to_json(saved.get("text").unwrap())).plain(),
                    "saved"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn each_start_delay_write_forces_a_send_even_when_equal() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let text = push(game, lp, 21, "minecraft:text_display");
                let second = push(game, lp, 22, "minecraft:item_display");
                const START_DELAY_SLOT: u8 = 8;
                assert!(!dirty_slots(lp, 21).contains(&START_DELAY_SLOT));
                assert!(!dirty_slots(lp, 22).contains(&START_DELAY_SLOT));
                for _ in 0..2 {
                    assert!(text.set_start_interpolation(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        0
                    ));
                    assert_eq!(
                        text.start_interpolation(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        Some(0)
                    );
                    assert!(dirty_slots(lp, 21).contains(&START_DELAY_SLOT));
                    // The tracking pass spends the dirt; the next write sets it again.
                    let occupant = ServerOccupant::Entity(key_of(lp, 21));
                    let rest = lp.common.lv.store.level_at_rest().unwrap();
                    lp.common
                        .lv
                        .store
                        .clear_synced_dirty_at_rest(occupant, &rest);
                    assert!(!dirty_slots(lp, 21).contains(&START_DELAY_SLOT));
                }
                // Other writes, and writes that fail, force nothing.
                assert!(second.set_view_range(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    3.0
                ));
                assert!(!dirty_slots(lp, 22).contains(&START_DELAY_SLOT));
                assert!(
                    text.entity()
                        .discard(&mut sunrise_gameplay::game::server_side::ServerAt {
                            g: game,
                            lp
                        })
                );
                assert!(!text.set_start_interpolation(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    0
                ));
                assert!(!dirty_slots(lp, 22).contains(&START_DELAY_SLOT));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn stale_removed_and_client_displays_do_nothing() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let text = push(game, lp, 21, "minecraft:text_display");
                let stale = DisplayRef::new(EntityRef::new(
                    WorldEpoch::new(text.entity().epoch().get() + 1),
                    EntityId::new(21).unwrap(),
                    Incarnation::ENTITY,
                ));
                assert_eq!(
                    stale.kind(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    stale.view_range(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!stale.set_view_range(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    2.0
                ));
                assert!(
                    !stale
                        .set_text(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            mod_api::Text::literal("x")
                        )
                        .unwrap()
                );
                assert!(
                    text.entity()
                        .discard(&mut sunrise_gameplay::game::server_side::ServerAt {
                            g: game,
                            lp
                        })
                );
                assert_eq!(
                    text.kind(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert!(!text.set_width(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    1.0
                ));
            });
        });
        #[cfg(feature = "client")]
        {
            use super::super::native_entity_refs::tests::with_client_game;
            use sunrise_client_gameplay::game::ClientGame;
            use sunrise_protocol::{
                connection::Pipe,
                packets::play::{AddEntity, Clientbound},
            };

            // Implementing ServerHost on ClientGame would make this trait inference ambiguous.
            trait WithoutServerWrites<Marker> {
                fn check() {}
            }
            impl<T> WithoutServerWrites<()> for T {}
            impl<T: mod_api::ServerHost> WithoutServerWrites<u8> for T {}
            let _ = <ClientGame<'_> as WithoutServerWrites<_>>::check;

            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (client, _server) = Pipe::pair();
                    game.connect_local(lp, client, "DisplayHandleTest").unwrap();
                    let remote = game.client.remote.as_mut().unwrap();
                    remote.logged_in = true;
                    let kind = remote
                        .builtin
                        .get("minecraft:entity_type")
                        .unwrap()
                        .id("minecraft:text_display")
                        .unwrap();
                    let position = [1.0, 70.0, 1.0];
                    game.handle_packet(
                        lp,
                        Clientbound::AddEntity(AddEntity {
                            id: 21,
                            uuid: 21,
                            kind,
                            position,
                            velocity: [0.0; 3],
                            pitch: 0,
                            yaw: 0,
                            head_yaw: 0,
                            data: 0,
                        }),
                    )
                    .unwrap();
                    let entity = game.entity(lp, 21).expect("the client tracks the display");
                    assert_eq!(
                        entity.position(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(position)
                    );
                    let text = DisplayRef::new(entity);
                    assert_eq!(
                        text.kind(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        None
                    );
                    assert_eq!(
                        text.view_range(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        None
                    );
                    assert!(matches!(
                        text.text(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Err(mod_api::text::TextFormError::Unavailable)
                    ));
                });
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn text_display_preserves_keybind_component_across_load_read_save_and_pairing() {
        use mod_api::text::{TextContent, TextHover};
        use sunrise_protocol::{
            buf::Reader,
            entity_data::{Value, serializer},
            packets::play::{Clientbound, SetEntityData},
        };

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let keybind = Tag::compound([
                    ("keybind", Tag::String("key.jump".into())),
                    (
                        "hover_event",
                        Tag::compound([
                            ("action", Tag::String("show_item".into())),
                            ("id", Tag::String("minecraft:diamond".into())),
                            (
                                "components",
                                Tag::compound([(
                                    "minecraft:custom_data",
                                    Tag::compound([("marker", Tag::Byte(2))]),
                                )]),
                            ),
                        ]),
                    ),
                ]);
                let tag = Tag::compound([
                    ("Pos", Tag::List(vec![Tag::Double(0.0f64.to_bits()); 3])),
                    ("Rotation", Tag::List(vec![Tag::Float(0.0f32.to_bits()); 2])),
                    ("text", keybind.clone()),
                ]);
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let id = game.load_other(lp, tag, "minecraft:text_display").unwrap();
                let display = game.display(lp, game.entity(lp, id).unwrap()).unwrap();
                let projected = display
                    .text(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                    .unwrap()
                    .unwrap();
                assert_eq!(projected.content, TextContent::Keybind("key.jump".into()));
                assert!(matches!(
                    &projected.style.hover,
                    Some(TextHover::Item { id, .. }) if id == "minecraft:diamond"
                ));

                let saved = game.other_to_nbt(lp, other(lp, id), [1, 2, 3, 4]);
                assert_eq!(saved.get("text"), Some(&keybind));

                let metadata = spawn_metadata(lp, id);
                let packet = Clientbound::SetEntityData(SetEntityData {
                    id: id as i32,
                    values: metadata,
                })
                .encode();
                struct ItemNames<'a>(&'a sunrise_items::items::Items);
                impl sunrise_protocol::item::Names for ItemNames<'_> {
                    fn name(&self, _: &str, _: i32) -> Option<String> {
                        None
                    }
                    fn contains_entry(&self, registry: &str, name: &str) -> bool {
                        registry == "minecraft:item" && self.0.get(name).is_some()
                    }
                }
                let names = ItemNames(game.res.items());
                let mut reader = Reader::new(&packet).with_names(&names);
                let packet_id = reader.varint().unwrap();
                let Clientbound::SetEntityData(decoded) =
                    Clientbound::decode_reader(packet_id, reader).unwrap()
                else {
                    panic!("expected display metadata packet");
                };
                assert!(decoded.values.contains(&(
                    23,
                    serializer::COMPONENT,
                    Value::Text(keybind)
                )));

                let sprint = mod_api::Text::new(TextContent::Keybind("key.sprint".into()));
                assert!(
                    display
                        .set_text(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            sprint.clone()
                        )
                        .unwrap()
                );
                assert_eq!(
                    display
                        .text(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap(),
                    Some(sprint)
                );
                let saved = game.other_to_nbt(lp, other(lp, id), [1, 2, 3, 4]);
                assert_eq!(
                    saved.get("text"),
                    Some(&Tag::compound([(
                        "keybind",
                        Tag::String("key.sprint".into()),
                    )]))
                );
            });
        });
    }
}
