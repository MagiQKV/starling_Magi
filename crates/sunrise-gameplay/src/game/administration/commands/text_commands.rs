//! `/tellraw` (TellRawCommand) and `/title` (TitleCommand).
use super::{Arg, Context, R, Target, err};
use serde_json::{Map, Value};
use sunrise_game_data::text::{GRAY, Text};
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::lan::data::component_nbt;

/// `EntitySelector.COMPILABLE_CODEC`: a `selector` (or an nbt `entity`) that does not compile, or leaves text after it, makes the component invalid.
pub(in crate::game) fn invalid_selector(
    v: &serde_json::Value,
    reg: &sunrise_command::Registries,
) -> Option<String> {
    match v {
        serde_json::Value::Array(a) => a.iter().find_map(|x| invalid_selector(x, reg)),
        serde_json::Value::Object(o) => {
            let source = o.get("selector").and_then(|s| s.as_str()).or_else(|| {
                o.contains_key("nbt")
                    .then(|| o.get("entity").and_then(|s| s.as_str()))
                    .flatten()
            });
            if let Some(source) = source
                && let Some(why) = compile_selector(source, reg)
            {
                return Some(format!("Invalid selector component: {source}: {why}"));
            }
            o.values().find_map(|x| invalid_selector(x, reg))
        }
        _ => None,
    }
}

/// `EntitySelectorParser.parse` on all of `source`; the error's `getMessage` on failure.
pub(in crate::game) fn compile_selector(
    source: &str,
    reg: &sunrise_command::Registries,
) -> Option<String> {
    let mut reader = sunrise_command::Reader::new(source);
    match sunrise_command::selector::parse(&mut reader, reg, true) {
        Err(e) => Some(match e.context() {
            Some(context) => format!(
                "{} at position {}: {context}",
                e.message.plain(),
                e.java_cursor()
            ),
            None => e.message.plain(),
        }),
        Ok(_) if reader.can_read() => {
            let parsed = &source[..reader.cursor];
            let leftovers = &source[reader.cursor..];
            Some(
                sunrise_game_data::text::Text::tr(
                    "command.trailing_data",
                    &[&format!("{parsed}[{leftovers}]")],
                )
                .plain(),
            )
        }
        Ok(_) => None,
    }
}

/// The `selector` of a selector component: `score` and the text kinds precede it in the content order unless `type` names it.
fn selector_source(o: &Map<String, Value>) -> Option<&str> {
    let selector = o.get("selector")?.as_str()?;
    let chosen = match o.get("type").and_then(Value::as_str) {
        Some(kind) => kind == "selector",
        None => ["text", "translate", "keybind", "score"]
            .iter()
            .all(|key| !o.contains_key(*key)),
    };
    chosen.then_some(selector)
}

/// Every selector, nbt and score object of a component; a `separator` is resolved by the content that owns it.
fn collect_contents(v: &Value, out: &mut Vec<Map<String, Value>>) {
    match v {
        Value::Object(o) => {
            if selector_source(o).is_some() || o.contains_key("nbt") || o.contains_key("score") {
                out.push(o.clone());
            }
            for (key, child) in o {
                if key != "separator" {
                    collect_contents(child, out);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_contents(x, out)),
        _ => {}
    }
}

/// `ComponentUtils.formatList`: one value is itself, several are joined by `separator`.
fn format_list(mut values: Vec<Text>, separator: &Text) -> Text {
    match values.len() {
        0 => Text::empty(),
        1 => values.remove(0),
        _ => {
            let mut out = Text::empty();
            for (i, value) in values.into_iter().enumerate() {
                if i > 0 {
                    out.push(separator.clone());
                }
                out.push(value);
            }
            out
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// ComponentArgument with its selectors, scores and nbt resolved for the source (ComponentUtils.updateForEntity).
    pub(in crate::game) fn component_arg(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
        name: &str,
    ) -> R<Text> {
        let Some(Arg::Str(json)) = ctx.get(name) else {
            return Ok(Text::empty());
        };
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| err("argument.component.invalid", &[&e]))?;
        if let Some(message) = invalid_selector(&value, &self.common.ui.registries) {
            return Err(err("argument.component.invalid", &[&message]));
        }
        self.resolve_text_component(lp, &value)
    }
    /// A decoded component with each selector, nbt and score content replaced by its resolved text.
    fn resolve_text_component(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        value: &Value,
    ) -> R<Text> {
        let mut contents = Vec::new();
        collect_contents(value, &mut contents);
        let mut resolved: Vec<(Map<String, Value>, Text)> = Vec::new();
        for o in contents {
            let t = if selector_source(&o).is_some() {
                self.resolve_selector_component(lp, &o)?
            } else if o.contains_key("score") {
                self.resolve_score_component(lp, &o)?
            } else {
                self.resolve_nbt_component(lp, &o)?
            };
            resolved.push((o, t));
        }
        // A selector inside a hover event is not a content of its own: the default separator joins it.
        let mut resolve = |raw: &str| -> Text {
            let mut reader = sunrise_command::Reader::new(raw);
            let entities = sunrise_command::args::ArgType::Entity {
                single: false,
                players: false,
            };
            let Ok(Arg::Entity(sel)) = entities.parse(&mut reader, &self.common.ui.registries)
            else {
                return Text::literal(raw);
            };
            let found = self.select(lp, &sel);
            let names = found.into_iter().map(|t| self.target_name(lp, t)).collect();
            format_list(names, &Text::colored(", ", GRAY))
        };
        Ok(sunrise_game_data::component::to_text_with(
            value,
            &mut resolve,
            &mut |o| {
                resolved
                    .iter()
                    .find(|(k, _)| k == o)
                    .map(|(_, t)| t.clone())
            },
        ))
    }
    /// A content's `separator` resolved as a component, or `default` without one.
    fn resolve_separator(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        o: &Map<String, Value>,
        default: Text,
    ) -> R<Text> {
        match o.get("separator") {
            Some(separator) => self.resolve_text_component(lp, separator),
            None => Ok(default),
        }
    }
    /// `SelectorContents.resolve`: the matched entities' names joined by the separator (gray ", " by default).
    fn resolve_selector_component(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        o: &Map<String, Value>,
    ) -> R<Text> {
        let separator = self.resolve_separator(lp, o, Text::colored(", ", GRAY))?;
        let raw = selector_source(o).unwrap_or_default();
        let mut reader = sunrise_command::Reader::new(raw);
        let entities = sunrise_command::args::ArgType::Entity {
            single: false,
            players: false,
        };
        let Ok(Arg::Entity(sel)) = entities.parse(&mut reader, &self.common.ui.registries) else {
            return Ok(Text::literal(raw));
        };
        let found = self.select(lp, &sel);
        let names = found.into_iter().map(|t| self.target_name(lp, t)).collect();
        Ok(format_list(names, &separator))
    }
    /// The text of a `score` component (ScoreContents.resolve): the named holder's score, `*` being the player the command runs for.
    pub(in crate::game::server_side) fn resolve_score_component(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        o: &serde_json::Map<String, serde_json::Value>,
    ) -> R<Text> {
        let score = o.get("score");
        let field = |k: &str| score.and_then(|s| s.get(k)).and_then(|v| v.as_str());
        let (name, objective) = (
            field("name").unwrap_or(""),
            field("objective").unwrap_or(""),
        );
        // findTargetName: a selector that matches one entity is that entity, one that matches none is just the name.
        let mut reader = sunrise_command::Reader::new(name);
        let ty = sunrise_command::args::ArgType::Entity {
            single: false,
            players: false,
        };
        let mut holder = name.to_owned();
        if let Ok(Arg::Entity(sel)) = ty.parse(&mut reader, &self.common.ui.registries)
            && !reader.can_read()
        {
            let found = self.select(lp, &sel);
            if found.len() > 1 {
                return Err(err("argument.entity.toomany", &[]));
            }
            if let Some(t) = found.first().and_then(|t| self.holder_name(lp, *t)) {
                holder = t;
            }
        }
        if holder == "*" {
            holder = self.acting_player_name(lp).to_owned();
        }
        let board = &self.common.score.board;
        let (Some(objective), Some(score)) =
            (board.objective(objective), board.score(&holder, objective))
        else {
            return Ok(Text::empty());
        };
        // numberFormatOrDefault(StyledFormat.NO_STYLE).
        let format = (score.number_format.clone())
            .or_else(|| objective.number_format.clone())
            .unwrap_or(sunrise_game_data::scoreboard::NumberFormat::Styled(
                serde_json::json!({}),
            ));
        Ok(format.format(score.value))
    }
    /// `NbtContents.resolve`: the path's values in the entity, block or storage data, rich-styled (or plain, or interpreted), joined by the separator.
    pub(in crate::game::server_side) fn resolve_nbt_component(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        o: &serde_json::Map<String, serde_json::Value>,
    ) -> R<Text> {
        use sunrise_core::nbt::Tag;
        let path = o.get("nbt").and_then(|v| v.as_str()).unwrap_or("");
        let mut sources: Vec<Tag> = Vec::new();
        if let Some(sel) = o.get("entity").and_then(|v| v.as_str()) {
            let mut reader = sunrise_command::Reader::new(sel);
            let ty = sunrise_command::args::ArgType::Entity {
                single: false,
                players: false,
            };
            if let Ok(Arg::Entity(s)) = ty.parse(&mut reader, &self.common.ui.registries) {
                for t in self.select(lp, &s) {
                    if let Ok(tag) = self.data_of(lp, &super::data::DataRef::Entity(t)) {
                        sources.push(tag);
                    }
                }
            }
        } else if let Some(id) = o.get("storage").and_then(|v| v.as_str()) {
            let id = if id.contains(':') {
                id.to_owned()
            } else {
                format!("minecraft:{id}")
            };
            sources.push(self.common.score.storage.get(&id));
        } else if let Some(pos) = o.get("block").and_then(|v| v.as_str()) {
            // BlockDataSource: a BlockPosArgument, so `~` and `^` resolve against the source.
            let mut reader = sunrise_command::Reader::new(pos);
            let block_pos = sunrise_command::args::ArgType::BlockPos;
            if let Ok(Arg::Coords(c)) = block_pos.parse(&mut reader, &self.common.ui.registries) {
                let at = self.resolve_coords(lp, &c).map(|v| v.floor() as i32);
                if let Ok(tag) = self.data_of(lp, &super::data::DataRef::Block(at)) {
                    sources.push(tag);
                }
            }
        }
        let Ok(compiled) = sunrise_game_data::nbt_path::NbtPath::parse(path) else {
            return Ok(Text::empty());
        };
        let separator = self.resolve_separator(lp, o, Text::literal(", "))?;
        let plain = o.get("plain").and_then(|v| v.as_bool()) == Some(true);
        let interpret = o.get("interpret").and_then(|v| v.as_bool()) == Some(true);
        let mut out = Text::empty();
        let mut first = true;
        for data in &sources {
            for tag in compiled.get(data).unwrap_or_default() {
                if !first {
                    out.push(separator.clone());
                }
                first = false;
                let piece = if interpret {
                    sunrise_game_data::scoreboard::comp_text(
                        &sunrise_game_data::scoreboard::tag_to_json(&tag),
                    )
                } else if plain {
                    Text::literal(sunrise_game_data::snbt::pretty(&tag).plain())
                } else {
                    sunrise_game_data::snbt::pretty(&tag)
                };
                out.push(piece);
            }
        }
        Ok(out)
    }
    /// The players the command reaches: the window's own and the LAN guests.
    pub(in crate::game::server_side) fn player_targets(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<Vec<Target>> {
        let targets = self.entities(lp, ctx, "targets", true)?;
        Ok(targets
            .into_iter()
            .filter(|t| matches!(t, Target::Player | Target::Guest(_)))
            .collect())
    }
    pub(in crate::game::server_side) fn cmd_tellraw(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let players = self.player_targets(lp, ctx)?;
        let message = self.component_arg(lp, ctx, "message")?;
        // Each player's chat (a guest's through the connection).
        for &t in &players {
            self.for_player(lp, t, |g, lp| g.server_system_message(lp, message.clone()));
        }
        Ok(players.len() as i32)
    }
    pub(in crate::game::server_side) fn cmd_title(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let players = self.player_targets(lp, ctx)?;
        let n = players.len();
        let name = players
            .first()
            .map_or_else(Text::empty, |t| self.target_name(lp, *t));
        let single = n == 1;
        let key = if ctx.has("clear") {
            self.titles_or_packet(lp, &players, C::ClearTitles(play::Bool1 { value: false }));
            "cleared"
        } else if ctx.has("reset") {
            self.titles_or_packet(lp, &players, C::ClearTitles(play::Bool1 { value: true }));
            "reset"
        } else if ctx.has("times") {
            let get = |k: &str| match ctx.get(k) {
                Some(Arg::Int(v)) => *v,
                _ => -1,
            };
            let (fade_in, stay, fade_out) = (get("fadeIn"), get("stay"), get("fadeOut"));
            self.titles_or_packet(
                lp,
                &players,
                C::SetTitlesAnimation(play::TitlesAnimation {
                    fade_in,
                    stay,
                    fade_out,
                }),
            );
            "times"
        } else {
            let text = self.component_arg(lp, ctx, "title")?;
            let sent = play::Text {
                text: component_nbt(&text.component()),
            };
            if ctx.has("subtitle") {
                self.titles_or_packet(lp, &players, C::SetSubtitleText(sent));
                "show.subtitle"
            } else if ctx.has("actionbar") {
                self.titles_or_packet(lp, &players, C::SetActionBarText(sent));
                "show.actionbar"
            } else {
                self.titles_or_packet(lp, &players, C::SetTitleText(sent));
                "show.title"
            }
        };
        let message = if single {
            Text::translate(&format!("commands.title.{key}.single"), &[name])
        } else {
            Text::translate(
                &format!("commands.title.{key}.multiple"),
                &[Text::literal(n.to_string())],
            )
        };
        self.feedback(lp, message);
        Ok(n as i32)
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

#[cfg(test)]
pub(in crate::game) mod tests {
    use super::invalid_selector;
    use sunrise_command::Registries;

    fn check(json: &str) -> Option<String> {
        invalid_selector(&serde_json::from_str(json).unwrap(), &Registries::default())
    }

    #[test]
    fn a_selector_component_is_compiled_when_decoded() {
        assert_eq!(check(r#"{"selector":"@a"}"#), None);
        let bad = check(r#"{"selector":"@a[x"}"#).unwrap();
        assert!(
            bad.starts_with("Invalid selector component: @a[x: "),
            "{bad}"
        );
    }

    #[test]
    fn text_after_the_selector_is_trailing_data() {
        let bad = check(r#"["x",{"extra":[{"selector":"@s foo"}]}]"#).unwrap();
        assert!(
            bad.starts_with("Invalid selector component: @s foo: "),
            "{bad}"
        );
        assert!(
            bad.contains("command.trailing_data") || bad.contains("Trailing"),
            "{bad}"
        );
    }

    #[test]
    fn an_nbt_entity_is_compiled_and_a_score_name_is_not() {
        assert!(check(r#"{"nbt":"a","entity":"@e[type"}"#).is_some());
        assert_eq!(check(r#"{"nbt":"a","storage":"x:y"}"#), None);
        assert_eq!(
            check(r#"{"score":{"name":"@a foo","objective":"o"}}"#),
            None
        );
    }

    #[test]
    fn a_separator_belongs_to_its_content_and_text_kinds_precede_the_selector() {
        let parse = |json: &str| serde_json::from_str::<serde_json::Value>(json).unwrap();
        let mut found = Vec::new();
        super::collect_contents(
            &parse(r#"{"selector":"@a","separator":{"nbt":"a","storage":"x:y"}}"#),
            &mut found,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(super::selector_source(&found[0]), Some("@a"));
        let text_wins = parse(r#"{"text":"t","selector":"@a"}"#);
        assert_eq!(super::selector_source(text_wins.as_object().unwrap()), None);
        let typed = parse(r#"{"type":"selector","text":"t","selector":"@a"}"#);
        assert_eq!(
            super::selector_source(typed.as_object().unwrap()),
            Some("@a")
        );
    }
}
