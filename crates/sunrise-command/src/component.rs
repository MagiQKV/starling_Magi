//! ComponentSerialization.CODEC and Style.Serializer.MAP_CODEC decoding of
//! SNBT text components, with the data-fixer-upper error messages
//! (ComponentArgument, StyleArgument and component-valued item data).
use super::codec::{get, no_key, not_list, not_map};
use sunrise_core::nbt::{Compound, Tag};

/// A DataResult error: its message and whether it carries a partial result.
struct E {
    msg: String,
    partial: bool,
}
type R = Result<(), E>;
fn err(msg: impl Into<String>) -> R {
    Err(E {
        msg: msg.into(),
        partial: false,
    })
}
fn partial(msg: impl Into<String>) -> R {
    Err(E {
        msg: msg.into(),
        partial: true,
    })
}
/// Codec.either.
fn either(first: R, second: impl FnOnce() -> R) -> R {
    let a = match first {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    let b = match second() {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    if a.partial {
        return Err(a);
    }
    if b.partial {
        return Err(b);
    }
    err(format!(
        "Failed to parse either. First: {}; Second: {}",
        a.msg, b.msg
    ))
}
fn is_string(t: &Tag) -> bool {
    matches!(t, Tag::String(_))
}
fn string(t: &Tag) -> R {
    if is_string(t) {
        Ok(())
    } else {
        err("Not a string")
    }
}
fn string_of(t: &Tag) -> Option<String> {
    match t {
        Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}
/// ListCodec: element errors (newest first) with the decoded rest as partial.
fn list(t: &Tag, element: &dyn Fn(&Tag) -> R) -> Result<usize, E> {
    let Tag::List(items) = t else {
        return Err(E {
            msg: not_list(t),
            partial: false,
        });
    };
    let mut errors: Vec<String> = Vec::new();
    let mut ok = 0;
    for i in items {
        match element(i) {
            Ok(()) => ok += 1,
            Err(e) => {
                if e.partial {
                    ok += 1;
                }
                errors.push(e.msg);
            }
        }
    }
    if errors.is_empty() {
        return Ok(ok);
    }
    errors.reverse();
    Err(E {
        msg: errors.join("; "),
        partial: true,
    })
}
/// ExtraCodecs.nonEmptyList(listOf(element)).
fn non_empty_list(t: &Tag, element: &dyn Fn(&Tag) -> R) -> R {
    match list(t, element) {
        Ok(0) => err("List must have contents"),
        Ok(_) => Ok(()),
        Err(e) if !e.partial => Err(e),
        Err(e) => {
            // The partial result is validated too.
            let decoded = match t {
                Tag::List(items) => items.iter().filter(|i| element(i).is_ok()).count(),
                _ => 0,
            };
            if decoded == 0 {
                err(format!("{}; List must have contents", e.msg))
            } else {
                Err(e)
            }
        }
    }
}
fn bool_value(t: &Tag) -> R {
    if super::codec::is_number(t) {
        Ok(())
    } else {
        err("Not a number")
    }
}
/// Identifier.CODEC.
pub fn identifier(t: &Tag) -> Result<(), String> {
    let Some(s) = string_of(t) else {
        return Err("Not a string".into());
    };
    let (ns, path) = match s.split_once(':') {
        Some(("", p)) => ("minecraft".to_owned(), p.to_owned()),
        Some((n, p)) => (n.to_owned(), p.to_owned()),
        None => ("minecraft".to_owned(), s.clone()),
    };
    let ns_ok = ns != ".."
        && ns
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-'));
    if !ns_ok {
        return Err(format!(
            "Not a valid resource location: {s} Non [a-z0-9_.-] character in namespace of location: {ns}:{path}"
        ));
    }
    let path_ok = path.chars().all(|c| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-' | '/')
    });
    if !path_ok {
        return Err(format!(
            "Not a valid resource location: {s} Non [a-z0-9/._-] character in path of location: {ns}:{path}"
        ));
    }
    Ok(())
}
/// TextColor.CODEC.
fn color(t: &Tag) -> R {
    let Some(s) = string_of(t) else {
        return partial("Not a string");
    };
    if let Some(hex) = s.strip_prefix('#') {
        let digits = hex.strip_prefix(['+', '-']).unwrap_or(hex);
        let valid = !digits.is_empty() && digits.chars().all(|c| c.is_ascii_hexdigit());
        return match i64::from_str_radix(hex, 16) {
            Ok(v) if valid && i32::try_from(v).is_ok() => {
                if (0..=0xFF_FFFF).contains(&v) {
                    Ok(())
                } else {
                    partial(format!("Color value out of range: {s}"))
                }
            }
            _ => partial(format!("Invalid color value: {s}")),
        };
    }
    if sunrise_game_data::text::named_color(&s).is_some() {
        Ok(())
    } else {
        partial(format!("Invalid color name: {s}"))
    }
}
/// ExtraCodecs.ARGB_COLOR_CODEC: an int, or a list of four floats.
fn argb_color(t: &Tag) -> R {
    either(bool_value(t), || {
        let floats = list(t, &|e| {
            if super::codec::is_number(e) {
                Ok(())
            } else {
                err("Not a number")
            }
        })?;
        match floats {
            4 => Ok(()),
            n if n > 4 => partial("Input is not a list of 4 elements"),
            _ => err("Input is not a list of 4 elements"),
        }
    })
}
/// An action's payload codec over the event compound (`t` is the whole event, for error text).
type Payload = fn(&Compound, &Tag) -> R;
/// A required field of an event payload.
fn required<'t>(map: &'t Compound, t: &Tag, key: &str) -> Result<&'t Tag, E> {
    get(map, key).ok_or_else(|| E {
        msg: no_key(key, t),
        partial: true,
    })
}
fn within(result: Result<(), String>) -> R {
    result.or_else(partial)
}
/// ExtraCodecs.CHAT_STRING.
fn chat_string(t: &Tag) -> R {
    let Some(s) = string_of(t) else {
        return partial("Not a string");
    };
    match s
        .chars()
        .find(|&c| !sunrise_game_data::text::is_allowed_chat_character(c))
    {
        Some(c) => partial(format!("Disallowed chat character: '{c}'")),
        None => Ok(()),
    }
}
/// Codec.INT validated to `min..=max` (`message` is vanilla's range error).
fn int_in(t: &Tag, min: i32, max: i32, message: impl FnOnce(i32) -> String) -> R {
    let Some(n) = sunrise_core::nbt::numeric_int(t) else {
        return partial("Not a number");
    };
    if (min..=max).contains(&n) {
        Ok(())
    } else {
        partial(message(n))
    }
}
/// ExtraCodecs.UNTRUSTED_URI: a `java.net.URI` whose scheme is http or https.
fn untrusted_uri(t: &Tag) -> R {
    let Some(s) = string_of(t) else {
        return partial("Not a string");
    };
    let uri = sunrise_core::java_uri::parse(&s).map_err(|e| E {
        msg: e.to_string(),
        partial: true,
    })?;
    let scheme = uri.scheme().map(|s| {
        s.chars()
            .map(sunrise_core::java_string::to_lower_char)
            .collect::<String>()
    });
    match scheme.as_deref() {
        None => partial(format!("Missing protocol in URI: {s}")),
        Some("http" | "https") => Ok(()),
        Some(_) => partial(format!("Unsupported protocol in URI: {s}")),
    }
}
/// Item.CODEC: an identifier other than `minecraft:air`.
fn item_id(t: &Tag) -> R {
    within(identifier(t))?;
    match string_of(t).as_deref() {
        Some("air" | "minecraft:air" | ":air") => partial("Item must not be minecraft:air"),
        _ => Ok(()),
    }
}
/// UUIDUtil.LENIENT_CODEC: four ints (as an int array or a list), or `UUID.fromString` text.
fn uuid(t: &Tag) -> R {
    let four = |n: usize| {
        if n == 4 {
            Ok(())
        } else {
            partial("Input is not a list of 4 ints")
        }
    };
    match t {
        Tag::IntArray(ints) => four(ints.len()),
        Tag::List(items) if items.iter().all(super::codec::is_number) => four(items.len()),
        Tag::String(s) => {
            let s = s.to_string_lossy();
            match sunrise_core::text::parse_java_uuid(&s) {
                Some(_) => Ok(()),
                None => partial(format!("Invalid UUID {s}")),
            }
        }
        _ => partial("Not a string"),
    }
}
fn open_url(map: &Compound, t: &Tag) -> R {
    untrusted_uri(required(map, t, "url")?)
}
fn open_file(map: &Compound, t: &Tag) -> R {
    string(required(map, t, "path")?).or_else(|e| partial(e.msg))
}
fn command(map: &Compound, t: &Tag) -> R {
    chat_string(required(map, t, "command")?)
}
fn show_dialog(map: &Compound, t: &Tag) -> R {
    dialog_holder(required(map, t, "dialog")?)
}
const DIALOG_TYPES: &[&str] = &[
    "notice",
    "confirmation",
    "multi_action",
    "server_links",
    "dialog_list",
];
const DIALOG_BODY_TYPES: &[&str] = &["item", "plain_message"];
const DIALOG_INPUT_TYPES: &[&str] = &["boolean", "number_range", "single_option", "text"];
const DIALOG_ACTION_TYPES: &[&str] = &[
    "open_url",
    "run_command",
    "suggest_command",
    "show_dialog",
    "change_page",
    "copy_to_clipboard",
    "custom",
    "dynamic/run_command",
    "dynamic/custom",
];
/// The `minecraft:` entry of `known` that the `type` field of a dispatch codec names.
fn dispatch_type(map: &Compound, t: &Tag, known: &[&'static str]) -> Result<&'static str, E> {
    let ty = required(map, t, "type")?;
    within(identifier(ty))?;
    let name = string_of(ty).unwrap_or_default();
    let path = match name.split_once(':') {
        Some(("" | "minecraft", path)) => path,
        Some(_) => "",
        None => name.as_str(),
    };
    known.iter().copied().find(|k| *k == path).ok_or_else(|| E {
        msg: format!("Unknown element name:{name}"),
        partial: true,
    })
}
/// An optional field of a record codec: absent passes, present must decode.
fn field(map: &Compound, key: &str, check: &dyn Fn(&Tag) -> R) -> R {
    get(map, key).map_or(Ok(()), check)
}
fn text(t: &Tag) -> R {
    component(t).or_else(|e| partial(e.msg))
}
fn flag(t: &Tag) -> R {
    bool_value(t).or_else(|e| partial(e.msg))
}
fn plain(t: &Tag) -> R {
    string(t).or_else(|e| partial(e.msg))
}
/// `Boolean.byteValue` of a number tag, as `NbtOps.getBooleanValue` reads it.
fn truthy(t: &Tag) -> bool {
    sunrise_core::nbt::numeric_int(t).is_some_and(|n| n as i8 != 0)
}
/// `Dialog.WIDTH_CODEC` and the other `ExtraCodecs.intRange(1, max)` fields.
fn width(t: &Tag, max: i32) -> R {
    int_in(t, 1, max, |n| {
        format!("Value must be within range [1;{max}]: {n}")
    })
}
/// `ExtraCodecs.POSITIVE_INT`.
fn positive(t: &Tag) -> R {
    int_in(t, 1, i32::MAX, |n| format!("Value must be positive: {n}"))
}
/// `Codec.FLOAT`: a number narrowed to a float.
fn float_of(t: &Tag) -> Option<f32> {
    Some(match t {
        Tag::Byte(n) => f32::from(*n),
        Tag::Short(n) => f32::from(*n),
        Tag::Int(n) => *n as f32,
        Tag::Long(n) => *n as f32,
        Tag::Float(n) => f32::from_bits(*n),
        Tag::Double(n) => f64::from_bits(*n) as f32,
        _ => return None,
    })
}
fn float(t: &Tag) -> R {
    float_of(t).map(|_| ()).ok_or_else(|| E {
        msg: "Not a number".into(),
        partial: true,
    })
}
/// `Dialog.CODEC`: a registry id, or a dialog written inline.
fn dialog_holder(t: &Tag) -> R {
    match t {
        Tag::Compound(map) => inline_dialog(map, t),
        id => within(identifier(id)),
    }
}
/// `Dialog.LIST_CODEC`: a `#tag`, one holder, or a list of them.
fn dialog_holders(t: &Tag) -> R {
    if let Some(s) = string_of(t)
        && let Some(tag) = s.strip_prefix('#')
    {
        return within(identifier(&Tag::String(tag.into())));
    }
    match t {
        Tag::List(_) => list(t, &dialog_holder).map(|_| ()),
        one => dialog_holder(one),
    }
}
/// `Dialog.DIRECT_CODEC` over an inline compound: `type`, `CommonDialogData` and the type's own fields.
fn inline_dialog(map: &Compound, t: &Tag) -> R {
    let kind = dispatch_type(map, t, DIALOG_TYPES)?;
    dialog_common(map, t)?;
    let button = |key: &str| field(map, key, &dialog_button);
    let columns = || field(map, "columns", &positive);
    let button_width = || field(map, "button_width", &|v| width(v, 1024));
    match kind {
        "notice" => button("action"),
        "confirmation" => {
            dialog_button(required(map, t, "yes")?)?;
            dialog_button(required(map, t, "no")?)
        }
        "multi_action" => {
            non_empty_list(required(map, t, "actions")?, &dialog_button)?;
            button("exit_action")?;
            columns()
        }
        "server_links" => {
            button("exit_action")?;
            columns()?;
            button_width()
        }
        _ => {
            dialog_holders(required(map, t, "dialogs")?)?;
            button("exit_action")?;
            columns()?;
            button_width()
        }
    }
}
/// `CommonDialogData.MAP_CODEC`, with its pause and `after_action` check.
fn dialog_common(map: &Compound, t: &Tag) -> R {
    text(required(map, t, "title")?)?;
    field(map, "external_title", &text)?;
    field(map, "can_close_with_escape", &flag)?;
    field(map, "pause", &flag)?;
    field(map, "after_action", &|v| match string_of(v).as_deref() {
        Some("close" | "none" | "wait_for_response") => Ok(()),
        Some(other) => partial(format!("Unknown element name:{other}")),
        None => partial("Not a string"),
    })?;
    // DialogBody.COMPACT_LIST_CODEC: one body, or a list of them.
    field(map, "body", &|v| match v {
        Tag::List(_) => list(v, &dialog_body).map(|_| ()),
        one => dialog_body(one),
    })?;
    field(map, "inputs", &|v| list(v, &dialog_input).map(|_| ()))?;
    let unpauses = get(map, "after_action").and_then(string_of).as_deref() != Some("none");
    if get(map, "pause").is_none_or(truthy) && !unpauses {
        return partial(
            "Dialogs that pause the game must use after_action values that unpause it after user action!",
        );
    }
    Ok(())
}
/// `ActionButton.CODEC`.
fn dialog_button(t: &Tag) -> R {
    let Tag::Compound(map) = t else {
        return partial(not_map(t));
    };
    text(required(map, t, "label")?)?;
    field(map, "tooltip", &text)?;
    field(map, "width", &|v| width(v, 1024))?;
    field(map, "action", &dialog_action)
}
/// `Action.CODEC`: a server-allowed click action, or one of the two dynamic ones.
fn dialog_action(t: &Tag) -> R {
    let Tag::Compound(map) = t else {
        return partial(not_map(t));
    };
    match dispatch_type(map, t, DIALOG_ACTION_TYPES)? {
        "dynamic/run_command" => {
            let template = required(map, t, "template")?;
            let Some(s) = string_of(template) else {
                return partial("Not a string");
            };
            if dialog_template(&s) {
                Ok(())
            } else {
                partial(format!("Failed to parse template {s}"))
            }
        }
        "dynamic/custom" => {
            within(identifier(required(map, t, "id")?))?;
            match get(map, "additions") {
                None | Some(Tag::Compound(_)) => Ok(()),
                Some(other) => partial(not_map(other)),
            }
        }
        name => match CLICK_ACTIONS.iter().find(|(action, _)| *action == name) {
            Some((_, payload)) => payload(map, t),
            None => partial(format!("Unknown element name:{name}")),
        },
    }
}
/// `StringTemplate.isValidVariableName`, over UTF-16 units as Java reads them.
fn variable_name(name: &str) -> bool {
    name.encode_utf16().all(|unit| {
        unit == u16::from(b'_') || sunrise_core::java_character::is_letter_or_digit(unit)
    })
}
/// `ParsedTemplate.CODEC`: at least one `$(name)`, each name valid and closed.
fn dialog_template(s: &str) -> bool {
    let mut rest = s;
    let mut variables = 0;
    while let Some(at) = rest.find("$(") {
        let Some(end) = rest[at + 2..].find(')') else {
            return false;
        };
        if !variable_name(&rest[at + 2..at + 2 + end]) {
            return false;
        }
        variables += 1;
        rest = &rest[at + 3 + end..];
    }
    variables > 0
}
/// `PlainMessage.MAP_CODEC`.
fn message_fields(map: &Compound, t: &Tag) -> R {
    text(required(map, t, "contents")?)?;
    field(map, "width", &|v| width(v, 1024))
}
/// `PlainMessage.CODEC`: the full form, or just the contents.
fn plain_message(t: &Tag) -> R {
    let full = match t {
        Tag::Compound(map) => message_fields(map, t),
        other => partial(not_map(other)),
    };
    full.or_else(|first| text(t).map_err(|_| first))
}
/// `ItemStackTemplate.CODEC`: an item id, or `id`, `count` and `components`.
fn item_template(t: &Tag) -> R {
    let Tag::Compound(map) = t else {
        return item_id(t);
    };
    item_id(required(map, t, "id")?)?;
    field(map, "count", &|v| {
        int_in(v, 1, 99, |n| {
            format!("Value must be within range [1;99]: {n}")
        })
    })?;
    if let Some(components) = get(map, "components")
        && !matches!(components, Tag::Compound(_))
    {
        return partial(not_map(components));
    }
    within(sunrise_world::item_defaults::validate_stack_tag(t))?;
    within(sunrise_world::component_value::source::validate_template_tag_with_deferred_native(t))
}
/// `DialogBody.DIALOG_BODY_CODEC`, dispatched on `type`.
fn dialog_body(t: &Tag) -> R {
    let Tag::Compound(map) = t else {
        return partial(not_map(t));
    };
    match dispatch_type(map, t, DIALOG_BODY_TYPES)? {
        "plain_message" => message_fields(map, t),
        _ => {
            item_template(required(map, t, "item")?)?;
            field(map, "description", &plain_message)?;
            field(map, "show_decorations", &flag)?;
            field(map, "show_tooltip", &flag)?;
            field(map, "width", &|v| width(v, 256))?;
            field(map, "height", &|v| width(v, 256))
        }
    }
}
/// `Input.CODEC`: its key, and the control of its `type`.
fn dialog_input(t: &Tag) -> R {
    let Tag::Compound(map) = t else {
        return partial(not_map(t));
    };
    match string_of(required(map, t, "key")?) {
        Some(key) if variable_name(&key) => {}
        Some(key) => return partial(format!("{key} is not a valid input name")),
        None => return partial("Not a string"),
    }
    let label = || text(required(map, t, "label")?);
    let control_width = || field(map, "width", &|v| width(v, 1024));
    match dispatch_type(map, t, DIALOG_INPUT_TYPES)? {
        "text" => {
            control_width()?;
            label()?;
            field(map, "label_visible", &flag)?;
            field(map, "initial", &plain)?;
            field(map, "max_length", &positive)?;
            let max_length = get(map, "max_length")
                .and_then(sunrise_core::nbt::numeric_int)
                .unwrap_or(32);
            let initial = get(map, "initial").and_then(string_of).unwrap_or_default();
            if initial.encode_utf16().count() > max_length as usize {
                return partial("Default text length exceeds allowed size");
            }
            field(map, "multiline", &|v| {
                let Tag::Compound(m) = v else {
                    return partial(not_map(v));
                };
                field(m, "max_lines", &positive)?;
                field(m, "height", &|h| width(h, 512))
            })
        }
        "boolean" => {
            label()?;
            field(map, "initial", &flag)?;
            field(map, "on_true", &plain)?;
            field(map, "on_false", &plain)
        }
        "single_option" => {
            control_width()?;
            let options = required(map, t, "options")?;
            non_empty_list(options, &|o| match o {
                Tag::String(_) => Ok(()),
                Tag::Compound(m) => {
                    plain(required(m, o, "id")?)?;
                    field(m, "display", &text)?;
                    field(m, "initial", &flag)
                }
                other => partial(not_map(other)),
            })?;
            let initial =
                |o: &Tag| matches!(o, Tag::Compound(m) if get(m, "initial").is_some_and(truthy));
            if matches!(options, Tag::List(items) if items.iter().filter(|o| initial(o)).count() > 1)
            {
                return partial("Multiple initial values");
            }
            label()?;
            field(map, "label_visible", &flag)
        }
        _ => {
            control_width()?;
            label()?;
            field(map, "label_format", &plain)?;
            let start = float_of(required(map, t, "start")?);
            let end = float_of(required(map, t, "end")?);
            let (Some(start), Some(end)) = (start, end) else {
                return partial("Not a number");
            };
            field(map, "initial", &float)?;
            field(map, "step", &|v| {
                float(v)?;
                match float_of(v) {
                    Some(s) if (f32::from_bits(1)..=f32::MAX).contains(&s) => Ok(()),
                    _ => partial("Value must be positive"),
                }
            })?;
            // Math.min and Math.max are NaN when either end is, and no initial value is outside NaN.
            if let Some(initial) = get(map, "initial").and_then(float_of)
                && !start.is_nan()
                && !end.is_nan()
            {
                let (initial, low, high) = (
                    f64::from(initial),
                    f64::from(start.min(end)),
                    f64::from(start.max(end)),
                );
                if initial < low || initial > high {
                    return partial(format!(
                        "Initial value {initial} is outside of range [{low}, {high}]"
                    ));
                }
            }
            Ok(())
        }
    }
}
fn change_page(map: &Compound, t: &Tag) -> R {
    int_in(required(map, t, "page")?, 1, i32::MAX, |n| {
        format!("Value must be positive: {n}")
    })
}
fn copy_to_clipboard(map: &Compound, t: &Tag) -> R {
    string(required(map, t, "value")?).or_else(|e| partial(e.msg))
}
fn custom(map: &Compound, t: &Tag) -> R {
    within(identifier(required(map, t, "id")?))
}
fn show_text(map: &Compound, t: &Tag) -> R {
    component(required(map, t, "value")?).or_else(|e| partial(e.msg))
}
fn show_item(map: &Compound, t: &Tag) -> R {
    item_id(required(map, t, "id")?)?;
    if let Some(count) = get(map, "count") {
        int_in(count, 1, 99, |n| {
            format!("Value must be within range [1;99]: {n}")
        })?;
    }
    if let Some(components) = get(map, "components")
        && !matches!(components, Tag::Compound(_))
    {
        return partial(not_map(components));
    }
    within(sunrise_world::item_defaults::validate_stack_tag(t))?;
    within(sunrise_world::component_value::source::validate_template_tag_with_deferred_native(t))
}
fn show_entity(map: &Compound, t: &Tag) -> R {
    within(identifier(required(map, t, "id")?))?;
    uuid(required(map, t, "uuid")?)?;
    match get(map, "name") {
        Some(name) => component(name).or_else(|e| partial(e.msg)),
        None => Ok(()),
    }
}
/// A KeyDispatch over an action enum (`Unknown element name:`) that decodes the action's own payload.
fn action_event(t: &Tag, actions: &[(&str, Payload)]) -> R {
    let Tag::Compound(map) = t else {
        return partial(not_map(t));
    };
    let Some(action) = get(map, "action") else {
        return partial(no_key("action", t));
    };
    let Some(name) = string_of(action) else {
        return partial("Not a string");
    };
    let Some((_, payload)) = actions.iter().find(|(a, _)| *a == name) else {
        return partial(format!("Unknown element name:{name}"));
    };
    payload(map, t)
}
const CLICK_ACTIONS: &[(&str, Payload)] = &[
    ("open_url", open_url),
    ("open_file", open_file),
    ("run_command", command),
    ("suggest_command", command),
    ("show_dialog", show_dialog),
    ("change_page", change_page),
    ("copy_to_clipboard", copy_to_clipboard),
    ("custom", custom),
];
const HOVER_ACTIONS: &[(&str, Payload)] = &[
    ("show_text", show_text),
    ("show_item", show_item),
    ("show_entity", show_entity),
];
/// The `click_event` and `hover_event` fields of a style: the one validator for SNBT, JSON and pack text.
fn style_events(map: &Compound) -> R {
    if let Some(v) = get(map, "click_event") {
        let action = match v {
            Tag::Compound(m) => get(m, "action").and_then(string_of),
            _ => None,
        };
        if action.as_deref() == Some("open_file") {
            return partial("Click event type not allowed: OPEN_FILE");
        }
        action_event(v, CLICK_ACTIONS)?;
    }
    if let Some(v) = get(map, "hover_event") {
        action_event(v, HOVER_ACTIONS)?;
    }
    Ok(())
}
/// A style compound's events through [`style_events`], so a pack description refuses what a command does.
pub fn validate_style_events(events: &Compound) -> Result<(), String> {
    style_events(events).map_err(|e| e.msg)
}
/// Style.Serializer.MAP_CODEC (every field optional; errors keep a partial style).
fn style_fields(map: &Compound) -> R {
    if let Some(c) = get(map, "color") {
        color(c)?;
    }
    if let Some(c) = get(map, "shadow_color")
        && let Err(e) = argb_color(c)
    {
        return partial(e.msg);
    }
    for key in [
        "bold",
        "italic",
        "underlined",
        "strikethrough",
        "obfuscated",
    ] {
        if let Some(v) = get(map, key)
            && bool_value(v).is_err()
        {
            return partial("Not a number");
        }
    }
    style_events(map)?;
    if let Some(v) = get(map, "insertion")
        && !is_string(v)
    {
        return partial("Not a string");
    }
    if let Some(v) = get(map, "font")
        && let Err(m) = identifier(v)
    {
        return partial(m);
    }
    Ok(())
}
fn selector_string(t: &Tag) -> bool {
    let Some(s) = string_of(t) else { return false };
    let reg = super::args::Registries {
        permission: 4,
        ..Default::default()
    };
    let mut r = super::Reader::new(&s);
    super::selector::parse(&mut r, &reg, true).is_ok() && !r.can_read()
}
fn optional_component(map: &Compound, key: &str) -> bool {
    get(map, key).is_none_or(|v| component(v).is_ok())
}
/// The content codecs (PlainText, Translatable, Keybind, Score, Selector, Nbt, Object).
fn content(kind: &str, map: &Compound) -> bool {
    match kind {
        "text" => get(map, "text").is_some_and(is_string),
        "translatable" => {
            get(map, "translate").is_some_and(is_string)
                && get(map, "fallback").is_none_or(is_string)
                && get(map, "with").is_none_or(|w| matches!(w, Tag::List(_)))
        }
        "keybind" => get(map, "keybind").is_some_and(is_string),
        "score" => match get(map, "score") {
            Some(Tag::Compound(s)) => {
                get(s, "name").is_some_and(is_string) && get(s, "objective").is_some_and(is_string)
            }
            _ => false,
        },
        "selector" => {
            get(map, "selector").is_some_and(selector_string)
                && optional_component(map, "separator")
        }
        "nbt" => {
            let path_ok = get(map, "nbt")
                .and_then(string_of)
                .is_some_and(|p| sunrise_game_data::nbt_path::NbtPath::parse(&p).is_ok());
            let source = if let Some(e) = get(map, "entity") {
                selector_string(e)
            } else if let Some(b) = get(map, "block") {
                string_of(b).is_some_and(|s| {
                    let reg = super::args::Registries::default();
                    let mut r = super::Reader::new(&s);
                    super::ArgType::BlockPos.parse(&mut r, &reg).is_ok() && !r.can_read()
                })
            } else if let Some(s) = get(map, "storage") {
                identifier(s).is_ok()
            } else {
                false
            };
            path_ok && source && optional_component(map, "separator")
        }
        "object" => {
            let kind = get(map, "object").and_then(string_of);
            let atlas = || {
                get(map, "sprite").is_some_and(|s| identifier(s).is_ok())
                    && get(map, "atlas").is_none_or(|a| identifier(a).is_ok())
            };
            let player = || get(map, "player").is_some();
            match kind.as_deref() {
                Some("atlas") => atlas(),
                Some("player") => player(),
                Some(_) => false,
                None => atlas() || player(),
            }
        }
        _ => false,
    }
}
const CONTENT_TYPES: [&str; 7] = [
    "text",
    "translatable",
    "keybind",
    "score",
    "selector",
    "nbt",
    "object",
];
fn full(t: &Tag) -> R {
    let Tag::Compound(map) = t else {
        return err(not_map(t));
    };
    let contents_ok = if let Some(ty) = get(map, "type") {
        let Some(name) = string_of(ty) else {
            return err("Not a string");
        };
        if !CONTENT_TYPES.contains(&name.as_str()) {
            return err(format!("Unknown element id: {name}"));
        }
        content(&name, map)
    } else {
        CONTENT_TYPES.iter().any(|k| content(k, map))
    };
    if !contents_ok {
        return err("No matching codec found");
    }
    if let Some(extra) = get(map, "extra") {
        match non_empty_list(extra, &component) {
            Ok(()) => {}
            Err(e) => return partial(e.msg),
        }
    }
    style_fields(map)
}
fn component(t: &Tag) -> R {
    either(either(string(t), || non_empty_list(t, &component)), || {
        full(t)
    })
}
/// ComponentSerialization.CODEC.parse: the error message on failure.
pub fn decode(t: &Tag) -> Result<(), String> {
    sunrise_world::item_defaults::validate_text_tag(t)?;
    component(t).map_err(|e| e.msg)
}
/// Style.Serializer.CODEC.parse.
pub fn decode_style(t: &Tag) -> Result<(), String> {
    sunrise_world::item_defaults::validate_style_tag(t)?;
    match t {
        Tag::Compound(map) => style_fields(map).map_err(|e| e.msg),
        _ => Err(not_map(t)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(snbt: &str) -> Result<(), String> {
        decode_style(&sunrise_core::nbt::parse_snbt(snbt).unwrap().0)
    }

    #[test]
    fn shadow_color_and_server_click_actions_are_checked() {
        assert_eq!(style("{shadow_color:-1}"), Ok(()));
        assert_eq!(style("{shadow_color:[1.0f,0.5f,0.0f,1.0f]}"), Ok(()));
        assert!(style("{shadow_color:\"red\"}").is_err());
        assert!(style("{shadow_color:[1.0f,0.5f]}").is_err());
        assert_eq!(
            style("{click_event:{action:open_file,path:\"x\"}}"),
            Err("Click event type not allowed: OPEN_FILE".to_owned())
        );
        assert_eq!(
            style("{click_event:{action:copy_to_clipboard,value:\"x\"}}"),
            Ok(())
        );
    }

    #[test]
    fn event_payloads_are_decoded_by_their_action() {
        let accepted = [
            "{click_event:{action:change_page,page:2}}",
            "{click_event:{action:open_url,url:\"https://example.com/a\"}}",
            "{click_event:{action:run_command,command:\"/say hi\"}}",
            "{click_event:{action:custom,id:\"a:b\"}}",
            "{hover_event:{action:show_text,value:\"tip\"}}",
            "{hover_event:{action:show_item,id:\"minecraft:stone\",count:3}}",
            "{hover_event:{action:show_entity,id:\"minecraft:pig\",uuid:[I;1,2,3,4],name:\"n\"}}",
            "{hover_event:{action:show_entity,id:\"pig\",uuid:\"00000000-0000-0001-0000-000000000002\"}}",
        ];
        for snbt in accepted {
            assert_eq!(style(snbt), Ok(()), "{snbt}");
        }
        let refused = [
            "{click_event:{action:change_page,page:0}}",
            "{click_event:{action:change_page,page:-3}}",
            "{click_event:{action:change_page,page:\"1\"}}",
            "{click_event:{action:open_url,url:\"ftp://example.com\"}}",
            "{click_event:{action:open_url,url:\"example.com\"}}",
            "{click_event:{action:open_url,url:5}}",
            "{click_event:{action:run_command,command:\"§k\"}}",
            "{click_event:{action:suggest_command,command:7}}",
            "{click_event:{action:copy_to_clipboard,value:7}}",
            "{click_event:{action:custom,id:\"Bad Id\"}}",
            "{hover_event:{action:show_text,value:{type:\"bogus\"}}}",
            "{hover_event:{action:show_item,id:\"minecraft:air\"}}",
            "{hover_event:{action:show_item,id:\"minecraft:stone\",count:0}}",
            "{hover_event:{action:show_item,id:\"minecraft:stone\",components:1}}",
            "{hover_event:{action:show_entity,id:\"minecraft:pig\",uuid:[I;1,2,3]}}",
            "{hover_event:{action:show_entity,id:\"minecraft:pig\",uuid:\"nope\"}}",
            "{hover_event:{action:show_entity,id:\"minecraft:pig\",uuid:[I;1,2,3,4],name:{type:\"bogus\"}}}",
        ];
        for snbt in refused {
            assert!(style(snbt).is_err(), "{snbt}");
        }
    }

    fn dialog(inline: &str) -> Result<(), String> {
        style(&format!(
            r#"{{click_event:{{action:show_dialog,dialog:{inline}}}}}"#
        ))
    }

    #[test]
    fn inline_dialogs_decode_by_their_type() {
        let accepted = [
            r#""minecraft:some_dialog""#,
            r#"{type:"minecraft:notice",title:"x"}"#,
            r#"{type:"notice",title:{text:"x"},external_title:"y",can_close_with_escape:0b,pause:0b,after_action:none}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:plain_message",contents:"b"},inputs:[{type:"minecraft:text",key:"name",label:"n",initial:"ab",max_length:4}],action:{label:"ok",action:{type:"run_command",command:"say hi"}}}"#,
            r#"{type:"minecraft:confirmation",title:"x",yes:{label:"y"},no:{label:"n",width:200}}"#,
            r#"{type:"minecraft:multi_action",title:"x",actions:[{label:"a",action:{type:"dynamic/run_command",template:"say $(name)"}}],columns:3}"#,
            r#"{type:"minecraft:server_links",title:"x",exit_action:{label:"e"},button_width:100}"#,
            r#"{type:"minecraft:dialog_list",title:"x",dialogs:["a:b",{type:"minecraft:notice",title:"i"}]}"#,
            r##"{type:"minecraft:dialog_list",title:"x",dialogs:"#a:b"}"##,
            r#"{type:"minecraft:notice",title:"x",inputs:[{type:"minecraft:number_range",key:"n",label:"n",start:0.0f,end:10.0f,initial:5.0f,step:1.0f},{type:"minecraft:single_option",key:"o",label:"o",options:["a",{id:"b",initial:1b}]},{type:"minecraft:boolean",key:"b",label:"b"}]}"#,
        ];
        for inline in accepted {
            assert_eq!(dialog(inline), Ok(()), "{inline}");
        }
        let refused = [
            r#"{type:"minecraft:notice"}"#,
            r#"{title:"x"}"#,
            r#"{type:"minecraft:bogus",title:"x"}"#,
            r#"{type:"minecraft:notice",title:{type:"bogus"}}"#,
            r#"{type:"minecraft:notice",title:"x",after_action:"later"}"#,
            r#"{type:"minecraft:notice",title:"x",after_action:none}"#,
            r#"{type:"minecraft:notice",title:"x",can_close_with_escape:"yes"}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:plain_message"}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:bogus"}}"#,
            r#"{type:"minecraft:notice",title:"x",inputs:[{type:"minecraft:text",key:"bad key",label:"n"}]}"#,
            r#"{type:"minecraft:notice",title:"x",inputs:[{type:"minecraft:text",key:"k",label:"n",initial:"abc",max_length:2}]}"#,
            r#"{type:"minecraft:notice",title:"x",inputs:[{type:"minecraft:single_option",key:"o",label:"o",options:[]}]}"#,
            r#"{type:"minecraft:notice",title:"x",inputs:[{type:"minecraft:number_range",key:"n",label:"n",start:0.0f,end:1.0f,initial:2.0f}]}"#,
            r#"{type:"minecraft:notice",title:"x",action:{}}"#,
            r#"{type:"minecraft:notice",title:"x",action:{label:"a",action:{type:"open_file",path:"x"}}}"#,
            r#"{type:"minecraft:notice",title:"x",action:{label:"a",action:{type:"dynamic/run_command",template:"no variables"}}}"#,
            r#"{type:"minecraft:confirmation",title:"x",yes:{label:"y"}}"#,
            r#"{type:"minecraft:multi_action",title:"x",actions:[]}"#,
            r#"{type:"minecraft:multi_action",title:"x",actions:[{width:5}]}"#,
            r#"{type:"minecraft:multi_action",title:"x",actions:[{label:"a"}],columns:0}"#,
            r#"{type:"minecraft:server_links",title:"x",button_width:2000}"#,
            r#"{type:"minecraft:dialog_list",title:"x"}"#,
            r#"{type:"minecraft:dialog_list",title:"x",dialogs:[{type:"minecraft:notice"}]}"#,
            "5",
        ];
        for inline in refused {
            assert!(dialog(inline).is_err(), "{inline}");
        }
    }

    #[test]
    fn a_component_refuses_an_inline_dialog_without_its_title() {
        let text = |dialog: &str| {
            let snbt =
                format!(r#"{{text:"x",click_event:{{action:show_dialog,dialog:{dialog}}}}}"#);
            decode(&sunrise_core::nbt::parse_snbt(&snbt).unwrap().0)
        };
        assert!(text(r#"{type:"minecraft:notice"}"#).is_err());
        assert_eq!(text(r#"{type:"minecraft:notice",title:"x"}"#), Ok(()));
    }

    #[test]
    fn dialog_item_bodies_decode_persistent_components() {
        let accepted = [
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:"minecraft:stick"}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:stick",components:{"minecraft:max_stack_size":16,"minecraft:custom_name":"Wand"}}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"example:custom_wand",count:2}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:stick",components:{"sample:charge":{charge:42}}}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:stick",components:{"!sample:charge":{}}}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:bundle",components:{"minecraft:bundle_contents":[{id:"minecraft:stick",components:{"sample:charge":{charge:7}}}]}}}}"#,
        ];
        for inline in accepted {
            assert_eq!(dialog(inline), Ok(()), "{inline}");
        }
        let refused = [
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:stick",components:{"minecraft:max_stack_size":0}}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:stick",components:{"minecraft:max_stack_size":100}}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:stick",components:{"minecraft:max_stack_size":"64"}}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:stick",components:{"minecraft:damage":-1}}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:stick",components:{"minecraft:max_damage":0}}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:stick",components:{"minecraft:rarity":"mythic"}}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:stick",components:{"minecraft:not_a_component":{}}}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:stick",components:{"!minecraft:max_stack_size":1}}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:stick",components:{"!sample:charge":1}}}}"#,
            r#"{type:"minecraft:notice",title:"x",body:{type:"minecraft:item",item:{id:"minecraft:bundle",components:{"minecraft:bundle_contents":[{id:"minecraft:stick",components:{"minecraft:max_stack_size":0}}]}}}}"#,
        ];
        for inline in refused {
            assert!(dialog(inline).is_err(), "{inline}");
        }
        for hover in [
            r#"{hover_event:{action:show_item,id:"minecraft:stick",components:{"sample:charge":{charge:42}}}}"#,
            r#"{hover_event:{action:show_item,id:"minecraft:stick",components:{"!sample:charge":{}}}}"#,
        ] {
            assert_eq!(style(hover), Ok(()), "{hover}");
        }
        for hover in [
            r#"{hover_event:{action:show_item,id:"minecraft:stick",components:{"minecraft:max_stack_size":0}}}"#,
            r#"{hover_event:{action:show_item,id:"minecraft:stick",components:{"minecraft:not_a_component":{}}}}"#,
            r#"{hover_event:{action:show_item,id:"minecraft:bundle",components:{"minecraft:bundle_contents":[{id:"minecraft:stick",components:{"minecraft:max_stack_size":0}}]}}}"#,
        ] {
            assert!(style(hover).is_err(), "{hover}");
        }
    }
}
