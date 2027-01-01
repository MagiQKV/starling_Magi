//! Text as JSON and NBT through a running game's host (#7069, #7074).
use mod_api::text::{TextClick, TextContent, TextFormError, TextNbtSource};
use sunrise_gameplay_common::game::native_text_json::fixtures::{NOT_COMPONENTS, NUMERIC_FLAGS};

#[test]
#[ignore = "daily"]
fn host_nbt_and_owned_stack_text_follow_component_semantics() {
    use mod_api::{Host, Identifier, ItemStack, Tag, Text, TextHover};
    use serde_json::json;
    use std::sync::Arc;
    use sunrise_gameplay::game::native_entity_refs::tests::{run_fresh_cases, with_game_at};

    let name = "cut_layout::game::native_text_json_tests::host_nbt_and_owned_stack_text_follow_component_semantics";
    if run_fresh_cases(name, "SUNRISE_ITEM_STACK_TEXT_CHILD", &["components"]) {
        return;
    }
    with_game_at(crate::prepared_test_root::prepared_root(&[]), |game| {
        let models = Arc::make_mut(&mut game.pack.item_models);
        let prototypes = Arc::make_mut(&mut models.prototypes);
        prototypes.insert(
            "minecraft:stone".into(),
            [
                (
                    "minecraft:custom_name".into(),
                    json!({"text": "Default custom", "color": "red"}),
                ),
                ("minecraft:item_name".into(), json!("Default item")),
                ("minecraft:lore".into(), json!([["Default lore"]])),
            ]
            .into(),
        );
        prototypes.insert("minecraft:stick".into(), Default::default());
        game.with_turn(|game, lp| {
            let host: &dyn Host =
                &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };

            let mut label = Text::new(TextContent::Translatable {
                key: "fixture.label".into(),
                fallback: Some("Hello %s".into()),
                arguments: vec![Text::literal("Ada")],
            })
            .append(Text::literal("!"));
            label.style.bold = Some(true);
            label.style.italic = Some(false);
            label.style.hover = Some(TextHover::Text(Box::new(Text::literal("Hint"))));
            // Synthetic expected form checked with 26.3 ComponentSerialization.CODEC and NbtOps.
            let (expected, _) = sunrise_core::nbt::parse_snbt(concat!(
                "{translate:'fixture.label',fallback:'Hello %s',with:['Ada'],",
                "italic:0b,bold:1b,hover_event:{action:'show_text',value:'Hint'},extra:['!']}"
            ))
            .unwrap();
            assert_eq!(host.text_to_nbt(&label), Ok(expected.clone()));
            assert_eq!(host.text_from_nbt(&expected), Ok(Some(label.clone())));
            let literal = Text::literal("§cLiteral");
            let literal_tag = Tag::String("§cLiteral".into());
            assert_eq!(host.text_to_nbt(&literal), Ok(literal_tag.clone()));
            assert_eq!(host.text_from_nbt(&literal_tag), Ok(Some(literal.clone())));
            assert_eq!(host.text_from_nbt(&Tag::Int(4)), Ok(None));
            let deep_tag = (0..513).fold(Tag::String("leaf".into()), |tag, _| Tag::List(vec![tag]));
            assert_eq!(host.text_from_nbt(&deep_tag), Err(TextFormError::TooDeep));
            sunrise_core::nbt::discard_tag(deep_tag);

            // A separator uses one container per parent; extra uses a compound and a list.
            let selector = |child| {
                Text::new(TextContent::Selector {
                    pattern: "@s".into(),
                    separator: Some(Box::new(child)),
                })
            };
            let separators = (0..512).fold(Text::literal("leaf"), |child, _| selector(child));
            let encoded = host.text_to_nbt(&separators).unwrap();
            let mut at = &encoded;
            for _ in 0..512 {
                assert_eq!(at.get("selector"), Some(&Tag::String("@s".into())));
                at = at.get("separator").unwrap();
            }
            assert_eq!(at, &Tag::String("leaf".into()));
            assert!(host.text_from_nbt(&encoded).unwrap().is_some());
            assert_eq!(
                host.text_to_nbt(&selector(separators)),
                Err(TextFormError::TooDeep)
            );
            let over = Tag::compound([
                ("selector", Tag::String("@s".into())),
                ("separator", encoded),
            ]);
            assert_eq!(host.text_from_nbt(&over), Err(TextFormError::TooDeep));
            sunrise_core::nbt::discard_tag(over);

            let extras =
                |leaf| (0..256).fold(leaf, |child, _| Text::literal("parent").append(child));
            let mut encoded = host.text_to_nbt(&extras(Text::literal("leaf"))).unwrap();
            assert!(host.text_from_nbt(&encoded).unwrap().is_some());
            let mut at = &mut encoded;
            for _ in 0..256 {
                let Some(Tag::List(children)) = at.get_mut("extra") else {
                    panic!("extra list missing");
                };
                at = &mut children[0];
            }
            assert_eq!(at, &Tag::String("leaf".into()));
            *at = Tag::compound([("text", Tag::String("leaf".into())), ("bold", Tag::Byte(1))]);
            assert_eq!(host.text_from_nbt(&encoded), Err(TextFormError::TooDeep));
            sunrise_core::nbt::discard_tag(encoded);
            let mut leaf = Text::literal("leaf");
            leaf.style.bold = Some(true);
            let too_deep = extras(leaf);
            assert_eq!(host.text_to_nbt(&too_deep), Err(TextFormError::TooDeep));

            let mut default_custom_name = Text::literal("Default custom");
            default_custom_name.style.color = Some("red".into());
            for (id, defaults) in [("minecraft:stone", true), ("minecraft:stick", false)] {
                let key = host.item_key(&Identifier::parse(id).unwrap()).unwrap();
                let mut stack = ItemStack::of(key);
                assert_eq!(
                    stack.custom_name(host),
                    Ok(defaults.then(|| default_custom_name.clone()))
                );
                assert_eq!(
                    stack.item_name(host),
                    Ok(defaults.then(|| Text::literal("Default item")))
                );
                let mut lore = stack.lore(host).unwrap();
                assert_eq!(
                    lore,
                    if defaults {
                        vec![Text::literal("Default lore")]
                    } else {
                        vec![]
                    }
                );
                lore.push(literal.clone());
                stack.set_lore(host, &lore).unwrap();
                stack.set_custom_name(host, Some(&label)).unwrap();
                stack.set_item_name(host, Some(&literal)).unwrap();
                assert_eq!(stack.custom_name(host), Ok(Some(label.clone())));
                assert_eq!(stack.item_name(host), Ok(Some(literal.clone())));
                assert_eq!(stack.lore(host), Ok(lore));

                let mut opaque = Text::literal("With a payload");
                let payload = Tag::ByteArray(vec![1, 2]);
                opaque.style.click = Some(TextClick::Custom {
                    id: "fixture:event".into(),
                    payload: Some(payload.clone()),
                });
                stack.set_lore(host, &[opaque]).unwrap();
                let mut lines = stack.lore(host).unwrap();
                lines.push(literal.clone());
                stack.set_lore(host, &lines).unwrap();
                let patch = stack.components().unwrap().as_nbt();
                let Some(Tag::List(lines)) = patch.get_str("minecraft:lore") else {
                    panic!("lore list missing");
                };
                assert_eq!(
                    lines[0]
                        .get("click_event")
                        .and_then(|event| event.get("payload")),
                    Some(&payload)
                );

                let before = stack.clone();
                let components = Tag::compound([(
                    "minecraft:custom_name",
                    Tag::compound([("selector", Tag::String("@".into()))]),
                )]);
                let mut malformed_hover = Text::literal("Malformed hover item");
                malformed_hover.style.hover = Some(TextHover::Item {
                    id: "minecraft:stone".into(),
                    count: 1,
                    components: Some(components),
                });
                assert_eq!(
                    stack.set_custom_name(host, Some(&malformed_hover)),
                    Err(TextFormError::Malformed)
                );
                assert_eq!(stack, before);

                let mut malformed = Text::literal("Malformed");
                malformed.style.color = Some("not_a_color".into());
                assert_eq!(
                    stack.set_custom_name(host, Some(&malformed)),
                    Err(TextFormError::Malformed)
                );
                assert_eq!(
                    stack.set_item_name(host, Some(&malformed)),
                    Err(TextFormError::Malformed)
                );
                assert_eq!(
                    stack.set_lore(host, &[literal.clone(), malformed]),
                    Err(TextFormError::Malformed)
                );
                let invalid = [label.clone(), too_deep.clone()];
                assert_eq!(stack.set_lore(host, &invalid), Err(TextFormError::TooDeep));
                assert_eq!(
                    stack.set_custom_name(host, Some(&too_deep)),
                    Err(TextFormError::TooDeep)
                );
                assert_eq!(
                    stack.set_item_name(host, Some(&too_deep)),
                    Err(TextFormError::TooDeep)
                );
                assert_eq!(
                    stack.set_lore(host, &vec![literal.clone(); 257]),
                    Err(TextFormError::Malformed)
                );
                assert_eq!(stack, before);
                let full = vec![literal.clone(); 256];
                stack.set_lore(host, &full).unwrap();
                assert_eq!(stack.lore(host), Ok(full));

                let restore_defaults = |stack: &mut ItemStack| {
                    let mut equivalent = Text::literal("Default custom");
                    equivalent.style.color = Some("#FF5555".into());
                    stack.set_custom_name(host, Some(&equivalent)).unwrap();
                    assert_eq!(
                        stack.custom_name(host),
                        Ok(Some(default_custom_name.clone()))
                    );
                    stack
                        .set_item_name(host, Some(&Text::literal("Default item")))
                        .unwrap();
                    stack
                        .set_lore(host, &[Text::literal("Default lore")])
                        .unwrap();
                    assert!(stack.components().is_none());
                };
                if defaults {
                    restore_defaults(&mut stack);
                }
                stack.set_custom_name(host, None).unwrap();
                stack.set_item_name(host, None).unwrap();
                stack.set_lore(host, &[]).unwrap();
                assert_eq!(stack.custom_name(host), Ok(None));
                assert_eq!(stack.item_name(host), Ok(None));
                assert_eq!(stack.lore(host), Ok(vec![]));
                if defaults {
                    let patch = stack.components().unwrap().as_nbt();
                    assert_eq!(patch.len(), 3);
                    for id in [
                        "!minecraft:custom_name",
                        "!minecraft:item_name",
                        "!minecraft:lore",
                    ] {
                        assert_eq!(
                            patch.get(&id.into()),
                            Some(&Tag::Compound(Default::default()))
                        );
                    }
                    restore_defaults(&mut stack);
                } else {
                    assert!(stack.components().is_none());
                }
            }
        });
    });
}

/// Public host reads valid components, returns `Ok(None)` for invalid ones, and rejects excessive nesting.
#[test]
#[ignore = "daily"]
fn the_host_reads_components_and_returns_none_for_the_rest() {
    use sunrise_gameplay::game::native_entity_refs::tests::with_game_at;
    with_game_at(crate::prepared_test_root::prepared_root(&[]), |game| {
        game.with_turn(|game, lp| {
            let host: &dyn mod_api::Host = &sunrise_gameplay::game::server_side::ServerAtRef {
                g: game,
                lp: &*lp,
            };
            let read = |json: &str| {
                host.text_from_json(json)
                    .unwrap()
                    .map(|t| t.content.clone())
            };
            assert_eq!(
                read(r#"{"text":"Click","click_event":{"action":"run_command","value":"/help"}}"#),
                None
            );
            assert_eq!(
                read(r#"{"text":"Hi"}"#),
                Some(TextContent::Literal("Hi".into()))
            );
            assert_eq!(
                read("\"plain\""),
                Some(TextContent::Literal("plain".into()))
            );
            assert_eq!(
                read(r#"["a",{"text":"b"}]"#),
                Some(TextContent::Literal("a".into()))
            );
            assert!(matches!(
                read(r#"{"translate":"chat.type.text"}"#),
                Some(TextContent::Translatable { .. })
            ));
            // An explicit `type` decides alone: the stray `text` and the other sources are ignored.
            assert_eq!(
                read(r#"{"type":"keybind","keybind":"key.jump","text":"wrong"}"#),
                Some(TextContent::Keybind("key.jump".into()))
            );
            assert!(matches!(
                read(r#"{"type":"nbt","source":"entity","nbt":"Health","block":"0 64 0","entity":"@s"}"#),
                Some(TextContent::Nbt { path, source: TextNbtSource::Entity(selector), .. })
                    if path == "Health" && selector == "@s"
            ));
            let hover = host.text_from_json(r#"{"text":"a","hover_event":{"action":"show_entity","id":"minecraft:pig","uuid":[0,0,0,1],"name":{"type":"keybind","keybind":"key.jump","text":"wrong"}}}"#).unwrap().unwrap();
            assert!(
                matches!(&hover.style.hover, Some(mod_api::text::TextHover::Entity { name: Some(name), .. }) if name.content == TextContent::Keybind("key.jump".into()))
            );
            assert_eq!(
                read(
                    r#"{"text":"a","hover_event":{"action":"show_entity","id":"minecraft:pig","uuid":[0,0,0,1],"name":{"type":"keybind","text":"wrong"}}}"#
                ),
                None
            );
            for valid in [
                r#"{"text":"a","bold":true}"#,
                r#"{"text":"a","italic":false}"#,
                r#"{"text":"a","underlined":true}"#,
                r#"{"text":"a","strikethrough":false}"#,
                r#"{"text":"a","obfuscated":true}"#,
            ] {
                assert!(read(valid).is_some(), "{valid}");
            }
            for invalid in NOT_COMPONENTS.into_iter().chain(NUMERIC_FLAGS) {
                assert_eq!(read(invalid), None, "{invalid}");
            }
            assert_eq!(
                read(r#"{"text":"\u0041"}"#),
                Some(TextContent::Literal("A".into()))
            );
            let mut deep = String::from(r#""leaf""#);
            for _ in 0..513 {
                deep = format!(r#"{{"text":"n","extra":[{deep}]}}"#);
            }
            assert_eq!(
                host.text_from_json(&deep)
                    .map(|text| text.map(|t| t.content.clone())),
                Err(mod_api::text::TextFormError::TooDeep)
            );
            assert_eq!(read("{} trailing"), None);
            assert_eq!(read("12"), None);
        });
    });
}
