//! The host's persistent text forms, read as `ComponentSerialization.CODEC` takes them.
use mod_api::text::TextFormError;
use sunrise_command::Registries;
use sunrise_core::json_nbt::{JsonNbtError, tag_to_json};
use sunrise_core::nbt::{self, Tag};
use sunrise_game_data::text::Text;
use sunrise_sim::text_grammar::build;

impl crate::game::CommonGame<'_> {
    /// A component read as `/tellraw` takes it; None when it isn't one (an object with no
    /// content key, an empty list, a content key of the wrong kind).
    pub fn text_from_json(&self, json: &str) -> Read {
        Read(component_from_json(json, &self.ui.registries))
    }
}

/// A component, none, or a refusal, crossing to the API as one `Result`.
pub struct Read(Result<Option<Text>, TextFormError>);

impl crate::game::api_values::TryIntoApi for Read {
    type Api = Option<mod_api::Text>;
    type Error = TextFormError;
    fn try_into_api(&self) -> Result<Self::Api, Self::Error> {
        self.0.as_ref().map_err(Clone::clone)?.try_into_api()
    }
}

/// One JSON or SNBT component (`ComponentSerialization.CODEC`), shared with datapack `TextComponent` fields.
pub(super) fn component_from_json(
    json: &str,
    registries: &Registries,
) -> Result<Option<Text>, TextFormError> {
    // JSON first: it decodes escapes and has a real `null`. SNBT is the fallback (and takes
    // the nesting beyond serde_json's own limit to the parser's 512).
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(json) {
        return Ok(build(&value, registries, false).map(Text::from));
    }
    let (tag, used) = match nbt::parse_snbt(json) {
        Ok(parsed) => parsed,
        // NBT's own limit of 512: the named refusal, not "not a component".
        Err(error) if error.starts_with("arguments.nbtpath.too_deep at ") => {
            return Err(TextFormError::TooDeep);
        }
        Err(_) => return Ok(None),
    };
    let read = if json.as_bytes()[used..].iter().all(u8::is_ascii_whitespace) {
        component_from_snbt(&tag, registries)
    } else {
        Ok(None)
    };
    nbt::discard_tag(tag);
    read
}

fn component_from_snbt(tag: &Tag, registries: &Registries) -> Result<Option<Text>, TextFormError> {
    let value = match tag_to_json(tag) {
        Ok(value) => value,
        Err(JsonNbtError::TooDeep) => return Err(TextFormError::TooDeep),
        Err(_) => return Ok(None),
    };
    // Only the rebuilt value reaches the capture, so a failure anywhere leaves no partial text.
    let text = build(&value, registries, true).map(Text::from);
    sunrise_game_data::component::discard_component(value);
    Ok(text)
}

/// Text the JSON reader refuses, also read through a running game's host in `sunrise-client`.
#[cfg(any(test, feature = "test-support"))]
pub mod fixtures {
    /// Objects and lists that are not one component are refused whole, however deep.
    pub const NOT_COMPONENTS: [&str; 52] = [
        "{}",
        r#"{"color":"red"}"#,
        r#"{"unrelated":"x","extra":[]}"#,
        r#"{"bold":true,"italic":false}"#,
        r#"{"text":{"a":1}}"#,
        r#"{"text":["a"]}"#,
        r#"{"translate":5}"#,
        r#"{"translate":"k","with":"a"}"#,
        r#"{"keybind":true}"#,
        r#"{"selector":["@a"]}"#,
        r#"{"score":{"name":"a"}}"#,
        r#"{"score":"a"}"#,
        r#"{"nbt":"a.b"}"#,
        r#"{"nbt":"a.b","source":"entity","block":"0 0 0"}"#,
        r#"{"type":"bogus","text":"a"}"#,
        r#"{"type":"keybind","text":"a"}"#,
        r#"{"text":"a","extra":"b"}"#,
        r#"{"text":"a","extra":[{}]}"#,
        r#"{"text":"a","extra":[{"text":"b","extra":[{"color":"red"}]}]}"#,
        r#"[{}]"#,
        r#"["a",{"color":"red"}]"#,
        r#"["a",[]]"#,
        r#"[1]"#,
        r#"{"text":"a","extra":[{"text":"b","extra":5}]}"#,
        // A number is not a string: `text` is not coerced.
        r#"{"text":1}"#,
        // `extra` is a non-empty list.
        r#"{"text":"a","extra":[]}"#,
        // A style field that is there and wrong refuses the whole component.
        r##"{"text":"a","color":"#GGGGGG"}"##,
        r#"{"text":"a","color":5}"#,
        r#"{"text":"a","bold":"yes"}"#,
        r#"{"text":"a","shadow_color":"red"}"#,
        r#"{"text":"a","insertion":1}"#,
        r#"{"text":"a","font":5}"#,
        r#"{"text":"a","click_event":{"action":"bogus"}}"#,
        r#"{"text":"a","click_event":"run_command"}"#,
        r#"{"text":"a","hover_event":{"action":"show_text"}}"#,
        r#"{"text":"a","hover_event":{"action":"show_text","value":{}}}"#,
        r#"{"text":"a","hover_event":{"action":"show_item","id":"minecraft:bad item"}}"#,
        r#"{"text":"a","hover_event":{"action":"show_item","id":"air"}}"#,
        r#"{"text":"a","hover_event":{"action":"show_item","id":"minecraft:stone","components":{"!minecraft:lore":[]}}}"#,
        r#"{"text":"a","hover_event":{"action":"show_item","id":"minecraft:stone","components":{"minecraft:custom_name":{}}}}"#,
        r#"{"text":"a","hover_event":{"action":"show_item","id":"minecraft:stone","components":{"minecraft:damage":"x"}}}"#,
        r#"{"text":"a","hover_event":{"action":"show_item","id":"minecraft:stone","components":{"minecraft:damage":-1}}}"#,
        r#"{"text":"a","hover_event":{"action":"show_item","id":"minecraft:stone","components":{"minecraft:nothing":1}}}"#,
        r#"{"text":"a","hover_event":{"action":"show_item","id":"minecraft:stone","components":{"damage":1,"minecraft:damage":2}}}"#,
        r#"{"text":"a","hover_event":{"action":"show_item","id":"minecraft:stone","components":{"minecraft:creative_slot_lock":{}}}}"#,
        // The partial result is never used: a good entry before a bad one.
        r#"["a",{"text":"b","extra":["ok",{"bad":1}]}]"#,
        r#"{"text":"a","bold":true,"extra":["ok",{"text":"b","italic":"no"}]}"#,
        // A selector and an NBT path must parse; a selector's separator stays strict.
        r#"{"selector":"@x"}"#,
        r#"{"selector":"@a","separator":5}"#,
        r#"{"nbt":"[","entity":"@s"}"#,
        r#"{"nbt":"a","entity":"@x"}"#,
        r#"{"nbt":"a","entity":"@s","interpret":true,"plain":true}"#,
    ];

    pub const NUMERIC_FLAGS: [&str; 10] = [
        r#"{"text":"a","bold":0}"#,
        r#"{"text":"a","bold":1}"#,
        r#"{"text":"a","italic":0}"#,
        r#"{"text":"a","italic":1}"#,
        r#"{"text":"a","underlined":0}"#,
        r#"{"text":"a","underlined":1}"#,
        r#"{"text":"a","strikethrough":0}"#,
        r#"{"text":"a","strikethrough":1}"#,
        r#"{"text":"a","obfuscated":0}"#,
        r#"{"text":"a","obfuscated":1}"#,
    ];
}

#[cfg(test)]
mod tests {
    use super::{
        Registries, Text, TextFormError,
        fixtures::{NOT_COMPONENTS, NUMERIC_FLAGS},
    };
    use crate::game::api_values::TryIntoApi;
    use mod_api::text::{TextClick, TextContent, TextNbtSource};

    fn component_from_json(json: &str) -> Option<Text> {
        super::component_from_json(json, &sunrise_command::Registries::default()).unwrap()
    }

    fn api(text: &Text) -> mod_api::Text {
        text.try_into_api().unwrap()
    }

    /// JSON and SNBT components preserve structure while non-components are refused.
    #[test]
    fn text_from_json_reads_components_as_tellraw_does() {
        let text = api(&component_from_json(
            r#"{"text":"Hi ","color":"gold","extra":[{"text":"there","bold":true}]}"#,
        )
        .unwrap());
        assert_eq!(text.content, TextContent::Literal("Hi ".into()));
        assert_eq!(text.style.color.as_deref(), Some("gold"));
        assert_eq!(text.children.len(), 1);
        assert_eq!(text.children[0].style.bold, Some(true));
        let text = api(
            &component_from_json(r#"{"translate":"chat.type.text","with":["a","b"]}"#).unwrap(),
        );
        assert!(
            matches!(&text.content, TextContent::Translatable { key, arguments, .. } if key == "chat.type.text" && arguments.len() == 2)
        );
        let text = api(&component_from_json(
            "{text:'run',click_event:{action:run_command,command:'/spawn'}}",
        )
        .unwrap());
        assert_eq!(
            text.style.click,
            Some(TextClick::RunCommand("/spawn".into()))
        );
        assert_eq!(
            api(&component_from_json("  \"plain\"\n").unwrap()).content,
            TextContent::Literal("plain".into())
        );
        for refused in [
            "",
            "{\"text\":\"a\"} trailing",
            "{\"text\":\"open",
            "12",
            "true",
            "[]",
        ] {
            assert!(component_from_json(refused).is_none(), "{refused:?}");
        }
    }

    #[test]
    fn text_from_json_distinguishes_json_flags_from_snbt_bytes() {
        for input in NUMERIC_FLAGS {
            assert!(component_from_json(input).is_none(), "{input}");
        }
        for flag in [
            "bold",
            "italic",
            "underlined",
            "strikethrough",
            "obfuscated",
        ] {
            for value in [false, true] {
                let json = format!(r#"{{"text":"a","{flag}":{value}}}"#);
                assert!(component_from_json(&json).is_some(), "{json}");
                let snbt = format!("{{text:a,{flag}:{}b}}", u8::from(value));
                let built = api(&component_from_json(&snbt).unwrap());
                let actual = match flag {
                    "bold" => built.style.bold,
                    "italic" => built.style.italic,
                    "underlined" => built.style.underlined,
                    "strikethrough" => built.style.strikethrough,
                    _ => built.style.obfuscated,
                };
                assert_eq!(actual, Some(value), "{snbt}");
            }
        }
    }

    #[test]
    fn text_from_json_rebuilds_hover_entity_name() {
        let input = r#"{"text":"a","hover_event":{"action":"show_entity","id":"minecraft:pig","uuid":[0,0,0,1],"name":{"type":"keybind","keybind":"key.jump","text":"wrong"}}}"#;
        let text = api(&component_from_json(input).unwrap());
        assert!(
            matches!(&text.style.hover, Some(mod_api::text::TextHover::Entity { name: Some(name), .. }) if name.content == TextContent::Keybind("key.jump".into()))
        );
        assert!(component_from_json(r#"{"text":"a","hover_event":{"action":"show_entity","id":"minecraft:pig","uuid":[0,0,0,1],"name":{"type":"keybind","text":"wrong"}}}"#).is_none());
    }

    #[test]
    fn text_from_json_refuses_objects_that_are_not_components() {
        for refused in NOT_COMPONENTS {
            assert!(component_from_json(refused).is_none(), "{refused}");
        }
        // The same objects in SNBT.
        assert!(component_from_json("{color:red}").is_none());
        assert!(component_from_json("{}").is_none());
    }

    /// An explicit `type` is built as that type, whatever other content keys sit beside it.
    #[test]
    fn text_from_json_builds_an_explicit_type_alone() {
        let content = |json: &str| api(&component_from_json(json).unwrap()).content.clone();
        assert_eq!(
            content(r#"{"type":"keybind","keybind":"key.jump","text":"wrong"}"#),
            TextContent::Keybind("key.jump".into())
        );
        assert_eq!(
            content(r#"{"type":"text","text":"right","keybind":"key.jump"}"#),
            TextContent::Literal("right".into())
        );
        let text = api(&component_from_json(
            r#"{"text":"a","extra":[{"type":"keybind","keybind":"key.use","text":"x"}]}"#,
        )
        .unwrap());
        assert_eq!(
            text.children[0].content,
            TextContent::Keybind("key.use".into())
        );
        assert!(matches!(
            content(
                r#"{"type":"nbt","source":"entity","nbt":"Health","block":"0 64 0","entity":"@s"}"#
            ),
            TextContent::Nbt { path, source: TextNbtSource::Entity(selector), .. }
                if path == "Health" && selector == "@s"
        ));
        assert!(matches!(
            content(r#"{"type":"nbt","source":"block","nbt":"Items","block":"0 64 0","entity":"@s"}"#),
            TextContent::Nbt { source: TextNbtSource::Block(pos), .. } if pos == "0 64 0"
        ));
    }

    /// Without a `type` the first kind the keys satisfy decides, in the codec's order
    /// (`text`, `translatable`, `keybind`, `score`, `selector`, `nbt`, `object`); a lenient
    /// field of the wrong kind is dropped from the built value.
    #[test]
    fn text_from_json_builds_what_the_codec_decodes() {
        let content = |json: &str| api(&component_from_json(json).unwrap()).content.clone();
        assert_eq!(
            content(r#"{"text":"a","keybind":"key.jump"}"#),
            TextContent::Literal("a".into())
        );
        assert_eq!(
            content(r#"{"selector":"@a","keybind":"key.jump"}"#),
            TextContent::Keybind("key.jump".into())
        );
        assert!(matches!(
            content(r#"{"selector":"@a","score":{"name":"x","objective":"o"}}"#),
            TextContent::Score { .. }
        ));
        assert!(matches!(
            content(r#"{"translate":"k","fallback":5}"#),
            TextContent::Translatable { key, fallback: None, .. } if key == "k"
        ));
        assert!(matches!(
            content(r#"{"sprite":"test:icon","player":{"name":"Steve"}}"#),
            TextContent::Object(mod_api::text::TextObject::Atlas { sprite, .. }) if sprite == "test:icon"
        ));
        assert!(matches!(
            content(r#"{"atlas":7,"sprite":"test:icon","player":{"name":"Steve"}}"#),
            TextContent::Object(mod_api::text::TextObject::Player { .. })
        ));
        // `{"text":1}` fails the text kind, so the next kind that decodes is used.
        assert_eq!(
            content(r#"{"text":1,"keybind":"key.use"}"#),
            TextContent::Keybind("key.use".into())
        );
    }

    /// JSON escapes decode to the character they name.
    #[test]
    fn text_from_json_decodes_json_escapes() {
        for (json, expected) in [
            (r#"{"text":"\u0041"}"#, "A"),
            // SNBT takes the same escapes.
            (r#"'\u0041\ud83d\ude00'"#, "A\u{1F600}"),
            (r#"{"text":"\""}"#, "\""),
            (r#"{"text":"\\"}"#, "\\"),
            (r#"{"text":"\/"}"#, "/"),
            (r#"{"text":"a\nb\tc\r\b\f"}"#, "a\nb\tc\r\u{8}\u{c}"),
            (r#""\u00e9\ud83d\ude00""#, "\u{e9}\u{1F600}"),
        ] {
            assert_eq!(
                api(&component_from_json(json).unwrap()).content,
                TextContent::Literal(expected.into()),
                "{json}"
            );
        }
    }

    /// A component 513 `extra` levels deep is refused with the named nesting error, not read
    /// as "not a component".
    #[test]
    fn text_from_json_names_the_nesting_refusal() {
        let deep = |levels: usize| {
            let mut json = String::from(r#"{"text":"leaf"}"#);
            for _ in 0..levels {
                json = format!(r#"{{"text":"n","extra":[{json}]}}"#);
            }
            json
        };
        assert!(matches!(
            super::component_from_json(&deep(513), &Registries::default()),
            Err(TextFormError::TooDeep)
        ));
        assert!(matches!(
            super::component_from_json(&deep(3), &Registries::default()),
            Ok(Some(_))
        ));
    }

    /// Each content kind of `ComponentSerialization`, with `extra` and arrays, is a component.
    #[test]
    fn text_from_json_accepts_each_content_kind() {
        for accepted in [
            r#"{"text":"a"}"#,
            r#"{"text":"","extra":null}"#,
            r#"{"type":null,"text":"a","bold":null,"unknown":[1]}"#,
            r#"{"text":"a","shadow_color":[1,0,0.5,1],"font":"alt","insertion":"i"}"#,
            r##"{"text":"a","color":"#FF00FF","bold":true,"click_event":{"action":"open_url","url":"https://example.com"}}"##,
            r#"{"text":"a","hover_event":{"action":"show_text","value":["tip",{"text":"x"}]}}"#,
            r#"{"text":"a","hover_event":{"action":"show_item","id":"minecraft:stone","components":{"minecraft:custom_name":"Blade","minecraft:damage":2,"!minecraft:unbreakable":{}}}}"#,
            r#"{"translate":"k","fallback":5}"#,
            r#"{"nbt":"a","entity":"@s","interpret":"x","plain":5,"separator":5}"#,
            r#"{"translate":"k"}"#,
            r#"{"translate":"k","fallback":"f","with":["a",1,true,{"text":"b"}]}"#,
            r#"{"keybind":"key.jump"}"#,
            r#"{"selector":"@a","separator":{"text":","}}"#,
            r#"{"score":{"name":"@s","objective":"o"}}"#,
            r#"{"nbt":"a.b","entity":"@s"}"#,
            r#"{"nbt":"a.b","block":"0 64 0","interpret":true}"#,
            r#"{"nbt":"a.b","storage":"ns:s"}"#,
            r#"{"type":"nbt","source":"storage","nbt":"a","storage":"ns:s"}"#,
            r#"{"type":"text","text":"a"}"#,
            r#"{"type":"translatable","translate":"k"}"#,
            r#"{"object":"atlas","sprite":"block/stone"}"#,
            r#"{"player":{"name":"Steve"}}"#,
            r#"{"text":"a","extra":["b",{"text":"c","extra":[{"keybind":"key.use"}]}]}"#,
            r#"["a",{"text":"b"},["c"]]"#,
            "{text:a}",
            "[{text:'a'},'b']",
        ] {
            assert!(component_from_json(accepted).is_some(), "{accepted}");
        }
    }
}
