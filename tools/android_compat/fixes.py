"""Compiler-guided fixes for mods made for Starling 0.9.0's (Horizon's) mod API, on Sunrise's.

`horizon_compat` and autoport give a Horizon mod the names and hooks Sunrise dropped. What they can't reach is a
method of Sunrise's own types whose value changed shape: `block.id(host)` was the id and is `Option<&str>` now, a
position that was lent by reference is a value. The compiler says exactly where each one is, with the type it
expected and the one it found, so the fix is chosen by that pair, never by the mod:

    edits = fixes(diagnostics, mod_folder)    # rustc's JSON messages of one `cargo check` of the mod
    apply(edits)                              # then check again, until nothing changes

Only spans inside the mod's own folder are edited, and only by rules that keep the old meaning: a missing id reads
as empty (what Horizon returned for an unregistered key), a value is used where a reference was, and rustc's own
suggestions where rustc marks them MachineApplicable.
"""
import json
import re
from pathlib import Path


def _types(message: str) -> tuple[str, str] | None:
    """(expected, found) from a label (`expected `A`, found `B``) or a note (`expected tuple `a::A`` / `found
    struct `b::B``), with paths dropped (`std::string::String` is `String`)."""
    m = re.search(r"expected (?:[\w ]+? )?`([^`]+)`,?\s*found (?:[\w ]+? )?`([^`]+)`", message)
    if not m:
        return None
    def bare(t):
        return re.sub(r"\b(?:[a-z_][a-z0-9_]*::)+(?=[A-Za-z_])", "", t)
    return bare(m.group(1)), bare(m.group(2))


def _strip_ref(text: str) -> str:
    return text[1:].lstrip() if text.startswith("&") and not text.startswith("&&") else text


def _paren(text: str) -> str:
    """`text` as a receiver: wrapped unless it is already a path, call, field or index chain."""
    return text if re.fullmatch(r"[\w.:()\[\]&<>' ]*?[\w)\]]", text) and " " not in text.strip() else f"({text})"


# (expected, found) -> how the found expression becomes the expected one. `{e}` is the expression's text.
TYPE_RULES = {
    ("&str", "&Option<&str>"): lambda e: f"{_paren(_strip_ref(e))}.unwrap_or_default()",
    ("&str", "Option<&str>"): lambda e: f"{_paren(e)}.unwrap_or_default()",
    ("&str", "&Option<String>"): lambda e: f"{_paren(_strip_ref(e))}.as_deref().unwrap_or_default()",
    ("String", "Option<&str>"): lambda e: f"{_paren(e)}.unwrap_or_default().to_string()",
    ("String", "&Option<&str>"): lambda e: f"{_paren(_strip_ref(e))}.unwrap_or_default().to_string()",
    ("String", "Option<String>"): lambda e: f"{_paren(e)}.unwrap_or_default()",
    ("String", "&str"): lambda e: f"{_paren(e)}.to_string()",
    ("&str", "String"): lambda e: f"&{_paren(e)}",
    ("Option<&str>", "&str"): lambda e: f"Some({e})",
    ("Option<&str>", "&String"): lambda e: f"Some({_strip_ref(e)}.as_str())",
    ("Option<&str>", "String"): lambda e: f"Some({_paren(e)}.as_str())",
    ("Option<String>", "Option<&str>"): lambda e: f"{_paren(e)}.map(str::to_string)",
    ("Option<String>", "Option<Option<&str>>"): lambda e: f"{_paren(e)}.flatten().map(str::to_string)",
    ("Option<&str>", "Option<Option<&str>>"): lambda e: f"{_paren(e)}.flatten()",
    ("[i32; 3]", "Option<[i32; 3]>"): lambda e: f"{_paren(e)}.unwrap_or_default()",
    # Tooltip lines are a text with its colour now (`u32::MAX` keeps the text's own); Horizon's were strings.
    ("(Text, u32)", "String"): lambda e: f"(mod_api::Text::literal({e}), u32::MAX)",
    ("(Text, u32)", "&str"): lambda e: f"(mod_api::Text::literal({e}), u32::MAX)",
    ("(Text, u32)", "&String"): lambda e: f"(mod_api::Text::literal({_paren(_strip_ref(e))}.clone()), u32::MAX)",
    ("&[String]", "&EntityTags<'_>"):
        lambda e: f"&{_paren(_strip_ref(e))}.iter_utf16().map(String::from_utf16_lossy).collect::<Vec<String>>()",
    # A text read made owned (starling_owned) where a borrowed one is read.
    ("Option<&str>", "Option<String>"): lambda e: f"{_paren(e)}.as_deref()",
    ("&str", "Option<String>"): lambda e: f"{_paren(e)}.as_deref().unwrap_or_default()",
    ("Option<&str>", "&Option<String>"): lambda e: f"{_paren(_strip_ref(e))}.as_deref()",
    ("Option<bool>", "bool"): lambda e: f"Some({e})",
    ("bool", "Option<bool>"): lambda e: f"{_paren(e)}.unwrap_or(false)",
    ("Option<&ItemResource>", "&ItemResource"): lambda e: f"Some({e})",
    ("&ItemStack", "&(usize, ItemStack)"): lambda e: f"&{_paren(_strip_ref(e))}.1",
    ("&ItemStack", "&&(usize, ItemStack)"): lambda e: f"&{_paren(_strip_ref(e))}.1",
    ("Result<i32, _>", "i32"): lambda e: f"Ok({e})",
    # Sunrise's `insert` / `extract` say when a handler answered more than asked; Horizon's moved nothing then.
    ("u32", "Result<u32, Overanswered>"): lambda e: f"{_paren(e)}.unwrap_or(0)",
    ("u32", "Result<u32, mod_api::Overanswered>"): lambda e: f"{_paren(e)}.unwrap_or(0)",
    ("[i32; 3]", "&[i32; 3]"): lambda e: f"*{_paren(e)}",
    ("&[i32; 3]", "[i32; 3]"): lambda e: f"&{_paren(e)}",
    # entity-handle-id-incarnation: "entity.id().get() gives the number".
    ("u32", "EntityId"): lambda e: f"{_paren(e)}.get()",
    ("&u32", "&EntityId"): lambda e: f"&{_paren(_strip_ref(e))}.get()",
    ("Option<u32>", "Option<EntityId>"): lambda e: f"{_paren(e)}.map(|id| id.get())",
    ("i32", "EntityId"): lambda e: f"{_paren(e)}.wire()",
}

# Fields Horizon's types had that Sunrise's compute (starling_compat.rs): (type, field) -> the call that reads it.
FIELD_CALLS = {
    ("RespawnData", "pos"): "starling_respawn_pos()",
}

# Names starling_compat.rs gives every file of an adopted mod: an import of them from `mod_api` that no longer
# resolves is dropped, and the prelude's glob supplies them.
PRELUDE = {"move_resources", "MovementInputEvent"}

# Shapes by pattern, after the exact pairs: (expected, found) regexes -> rule.
SHAPE_RULES = [
    # A write Horizon answered with whether it took, Sunrise with why it didn't.
    ((r"bool", r"Result<\(\), [\w:]+>"), lambda e: f"{_paren(e)}.is_ok()"),
    # A value Horizon handed plain that Sunrise may refuse: the old value or the type's default.
    ((r"String|i32|u32|i64|u64|f32|f64|usize", r"Result<_, _>|Result<\w+, [\w:]+>"),
     lambda e: f"{_paren(e)}.unwrap_or_default()"),
]

# Reads whose text Sunrise lends from the host (Horizon's handed a String): made owned where the host is wanted
# mutably while the text is alive (E0502).
TEXT_READS = {b"id", b"name", b"display_name", b"dimension", b"key", b"custom_name", b"translation_key"}

# Methods Sunrise renamed whose old arity tells them apart: name -> (arguments of the old call, new name).
RENAMED_BY_ARITY = {"insert": (5, "insert_at"), "extract": (5, "extract_at")}

# A method the old type had and Sunrise's value doesn't need: `x.unwrap_or(d)` on what is no longer an Option.
GONE_OPTION_METHODS = {"unwrap_or", "unwrap_or_default", "unwrap_or_else", "unwrap", "as_deref", "copied", "cloned"}
PLAIN = re.compile(r"(?:i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool|usize|isize|String|&str|\[i32; 3\])")


def _span(diag: dict, folder: Path | None = None, root: Path | None = None) -> dict | None:
    """The primary span, or, when it is inside a macro's expansion (`format!` in std), the call that expanded it
    in the mod's own file."""
    span = next((s for s in diag.get("spans", []) if s.get("is_primary")), None)
    while span and folder and not _inside(span, folder, root) and span.get("expansion"):
        span = span["expansion"].get("span")
    return span


def _inside(span: dict, folder: Path, root: Path) -> Path | None:
    path = (root / span["file_name"]).resolve()
    return path if folder.resolve() in path.parents else None


def _close(text: bytes, open_at: int) -> int:
    depth = 0
    for i in range(open_at, len(text)):
        c = text[i:i + 1]
        if c in (b"(", b"[", b"{"):
            depth += 1
        elif c in (b")", b"]", b"}"):
            depth -= 1
            if depth == 0:
                return i + 1
    return -1


def _shorthand(source: bytes, start: int, end: int) -> bool:
    """Whether the identifier at `start..end` is a struct literal's shorthand field (`Path { a, id }`): it sits
    between `{` or `,` and `,` or `}`, and the brace that opens its group follows a type's name."""
    before = source[:start].rstrip()
    after = source[end:].lstrip()
    if not (before.endswith((b"{", b",")) and after.startswith((b",", b"}"))):
        return False
    depth = 0
    for i in range(start - 1, -1, -1):
        c = source[i:i + 1]
        if c in (b")", b"]", b"}"):
            depth += 1
        elif c in (b"(", b"["):
            if depth == 0:
                return False
            depth -= 1
        elif c == b"{":
            if depth == 0:
                head = source[:i].rstrip()
                return bool(re.search(rb"[A-Z]\w*(?:::)?(?:<[^<>]*>)?$", head))
            depth -= 1
    return False


# Sunrise's methods that took a new argument, for a mod written before: (method, the new argument's type) -> the
# value that keeps the old behaviour, as the change's record says (crates/sunrise-mod-vocab/changes/*.toml).
NEW_ARGUMENTS = {
    # mipmapped-dynamic-textures: "Pass 1 as mip_levels to create_dynamic_texture and 0 as mip_level to
    # update_dynamic_texture_region."
    ("create_dynamic_texture", "u32"): "1",
    ("update_dynamic_texture_region", "u32"): "0",
    # entity-base-state: "Pass fire_immune (false for vanilla's default) after pickable in declare_general_entity";
    # general-entity-pickable: "Pass false for pickable to keep the old behaviour". Falling Trees 0.5.6, the
    # registry's (26/11), passes 13 arguments to Preview 7's 14 (#preview 02/12).
    ("declare_general_entity", "bool"): "false",
    # level-roll-loot-luck-8284: "Add a last argument to every roll_loot call: 0.0 means no luck".
    ("roll_loot", "f32"): "0.0",
}
# Sunrise's methods whose new argument also changed what they return: the old call takes the old shape from
# `sunrise_compat` (tools/android_compat/sunrise_compat.rs), as (method, new argument's type) -> (the trait's
# method, the trait).
OLD_SHAPES = {
    # level-clip-collision-context: `CollisionContext::Empty`, and the old `Option<ClipHit>`.
    ("clip", "CollisionContext"): ("clip_as_before", "ClipAsBefore"),
}
# Sunrise's methods that lost an argument the old call gives (E0061, "takes 0 arguments but 1"): (method,
# arguments now, arguments then) -> (the trait's method, the trait).
FEWER_ARGUMENTS = {
    ("level", 0, 1): ("level_before", "LevelBefore"),
}
# Methods Sunrise removed (E0599): (type, method) -> (the trait's method, the trait, whether the old call gave no
# host and the new one takes it: `host_near` finds the one in reach).
GONE_METHODS = {
    # player-record-and-body-handles: "Replace player.entity() with player.body(host)?.entity()".
    ("PlayerRef", "entity"): ("entity_before", "EntityBefore", True),
    # in-place-and-in-transaction-refusals-removed.
    ("LevelRef", "in_place"): ("in_place_before", "InPlaceBefore", False),
}
# Fields Sunrise's structs gained, in a literal written before (E0063): (struct, field) -> what keeps the old
# behaviour, as the change's record says.
NEW_FIELDS = {
    # "empty keeps the top-level `Items`".
    ("ModContainer", "items_path"): "Vec::new()",
    # placement-player-rotation-7562: "add `rotation: None` when you construct a player source".
    ("PlacementSource", "rotation"): "None",
}
# Methods Sunrise renamed with the same arguments (E0599): (type, method) -> the new name.
RENAMED = {
    # movement-writes: "Rename velocity -> delta_movement and set_velocity -> set_delta_movement on EntityRef".
    ("EntityRef", "velocity"): "delta_movement",
    ("EntityRef", "set_velocity"): "set_delta_movement",
}
# What a mod called on an entity's id when it was a plain `u32`.
NUMBER_METHODS = {"to_be_bytes", "to_le_bytes", "to_ne_bytes", "to_string", "wrapping_add", "wrapping_mul", "wrapping_sub",
                  "rotate_left", "rotate_right", "rem_euclid", "checked_add", "checked_sub", "is_multiple_of"}
# Functions whose predicate gained the host before its argument (resource-transfer-filter-host: "`|_, r| ...` where it
# ignores the host").
HOST_PREDICATES = {"extract_first", "find_extractable_resource", "move_first", "move_first_stacking",
                   "move_resources", "move_resources_stacking"}
SUNRISE_COMPAT = Path(__file__).with_name("sunrise_compat.rs")


def _missing_argument(diag: dict) -> str:
    """The type of the argument an E0061 says is missing (`argument #4 of type `u32` is missing`), when one is."""
    for s in diag.get("spans", []) + [s for c in diag.get("children", []) for s in c.get("spans", [])]:
        m = re.search(r"argument #\d+ of type `([^`]+)` is missing", s.get("label") or "")
        if m:
            return re.sub(r"^(?:[\w]+::)*", "", m.group(1))
    m = re.search(r"argument #\d+ of type `([^`]+)` is missing", json.dumps(diag))
    return re.sub(r"^(?:[\w]+::)*", "", m.group(1)) if m else ""


# A host as a mod names one: a variable or field, or a getter of a context (`cx.h()`, `cx.host()`).
HOST_PATH = r"[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*(?:\(\))?"
HOST_TYPE = r"(?:Server|Client|Level|LevelWrite)?Host|HostSide|ServerHostAccess|ClientHostAccess"


def _masked(source: bytes) -> bytes:
    """`source` with its comments and strings blanked, each byte in its place, so braces and names in them don't
    count."""
    return re.sub(rb'//[^\n]*|/\*.*?\*/|b?"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\\n])\'',
                  lambda m: re.sub(rb"[^\n]", b" ", m.group(0)), source, flags=re.S)


def host_near(source: bytes, at: int, end: int) -> str | None:
    """The host the code around the call at `at..end` uses, as a `&dyn Host` expression, or None: the first argument
    of the method called on its value, of the calls around it in the same statement, then the enclosing function's
    host parameter or `let` before the call. The compiler checks the pick: a wrong one doesn't compile."""
    code = _masked(source)
    lent = rb"\s*(?:&\s*mut\s*\*|&\s*\*|&\s*mut\s+|&)?\s*(" + HOST_PATH.encode() + rb")\s*[,)]"
    # `.entity().level(host)`: an entity's methods take the host first. Closing parentheses around it are walked out of
    # (`host.living(player.entity())?.with_hand_item(host, ..)`).
    rest = code[end:end + 400]
    chained = re.match(rb"[\s)?]*\.\s*\w+\s*\(" + lent, rest)
    named = re.compile(rb"(?:^|[^\w.])((?:\w+\.)*(?:\w*host|h)(?:\(\))?)(?![\w(])")
    if chained and (named.search(b" " + chained.group(1)) or chained.group(1) in (b"self", b"reads", b"reader", b"server",
                                                                             b"client")):
        return f"&*{chained.group(1).decode()}"
    start = max(code.rfind(c, 0, at) for c in (b";", b"{", b"}")) + 1
    stop = min((i for i in (code.find(c, end) for c in (b";", b"{")) if i >= 0), default=len(code))
    # The innermost enclosing function: its `fn` whose body's braces hold the call.
    fn_at, params = -1, b""
    for m in re.finditer(rb"\bfn\s+\w+", code[:at]):
        open_at = code.find(b"(", m.end())
        # Generics may hold parentheses (`<F: Fn(u8)>`): the parameter list is the one before the body.
        close = _close(code, open_at)
        body = code.find(b"{", close)
        if 0 <= body < at and _close(code, body) > at:
            fn_at, params = m.start(), code[open_at + 1:close - 1]
    if fn_at >= 0:
        # Closures around the call that name a host of their own (`|host, tx|`) shadow the function's.
        closures = re.findall(rb"\|\s*(?:mut\s+)?(host)\b[^|]*\|", code[fn_at:at])
        found = re.search(rb"\b(\w+)\s*:\s*&(?:'\w+\s+)?\s*(?:mut\s+)?\(?\s*(?:dyn\s+|impl\s+)?(?:\w+::)*(?:"
                          + HOST_TYPE.encode() + rb")\b", params)
        if closures and not (found and found.group(1) == b"host"):
            return "&*host"
        if found:
            return f"&*{found.group(1).decode()}"
        # A host by a name in the statement, else the last `let host = ..` or use before it in the function.
        spoken = named.findall(code[start:stop]) or named.findall(code[fn_at:at])
        if spoken:
            return f"&*{spoken[-1].decode()}"
        after = named.search(code[at:_close(code, code.find(b"{", _close(code, code.find(b"(", fn_at))))])
        if after:
            return f"&*{after.group(1).decode()}"
        # A context's own getter (`fn h(&self) -> &dyn ServerHost`) from another of its methods.
        getter = re.search(rb"\bfn\s+(h|host)\s*\(\s*&self\s*\)\s*->\s*&", code)
        if getter and re.match(rb"\s*&(?:mut\s+)?self\b", params):
            return f"&*self.{getter.group(1).decode()}()"
    return None


def raw_id(source: bytes, start: int, end: int) -> int | None:
    """Where an entity's `.id()` that gave the plain number is read, for an error at `start..end` that met an
    `EntityId` where the number was (entity-handle-id-incarnation): the byte after the `.id()` that takes `.get()`.
    In the expression itself, else the nearest before it in the function, a `let id = entity.id();` included."""
    code = _masked(source)
    call = re.compile(rb"\.\s*id\(\)(?!\s*\.\s*(?:get|wire)\b)")
    here = [m.end() for m in call.finditer(code, start, min(len(code), end + 1))]
    if here:
        return here[0]
    line_end = code.find(b"\n", end)
    opened = code.rfind(b"\nfn ", 0, start), code.rfind(b" fn ", 0, start)
    before = [m.end() for m in call.finditer(code, max(0, *opened), start)]
    after = [m.end() for m in call.finditer(code, end, line_end if line_end >= 0 else len(code))]
    # On the error's own line first (`f.entity == entity.id()`), then behind it.
    line = code.rfind(b"\n", 0, start) + 1
    return next((at for at in before[::-1] if at > line), None) or next(iter(after), None) or next(iter(before[::-1]), None)


def lent_first(source: bytes, at: int) -> tuple[int, int, int] | None:
    """For a host lent at `at` inside an argument of a call that also takes the host mutably: that whole argument and
    the start of its statement, so it can be read before the call. None where the statement can't take a `let` before it
    (an `else if`, a match arm, a closure's body)."""
    code = _masked(source)
    depth, i = 0, at
    begin = None
    while i > 0:
        i -= 1
        c = code[i:i + 1]
        if c in (b")", b"]", b"}"):
            depth += 1
        elif c in (b"(", b"[", b"{"):
            if depth:
                depth -= 1
                continue
            if c == b"{":
                return None
            first = re.match(rb"\(\s*(?:&\s*mut\s*\*\s*)?(" + HOST_PATH.encode() + rb")\s*,", code[i:i + 200])
            if first and code[at:at + 200].lstrip(b"&* ").startswith(first.group(1)) and begin is not None:
                break
            begin = None
        elif c == b"," and depth == 0 and begin is None:
            begin = i + 1
    else:
        return None
    # `begin` is the last comma walked over at the call's own level: the argument that holds `at`.
    close, j, depth = _close(code, i), begin, 0
    while j < close - 1:
        c = code[j:j + 1]
        if c in (b"(", b"[", b"{"):
            depth += 1
        elif c in (b")", b"]", b"}"):
            depth -= 1
        elif c == b"," and depth == 0:
            break
        j += 1
    statement = max(code.rfind(c, 0, i) for c in (b";", b"{", b"}")) + 1
    statement += len(code[statement:]) - len(code[statement:].lstrip())
    head = code[statement:i]
    if re.match(rb"else\b", head) or b"=>" in head or b"|" in head or b"&&" in head:
        return None
    begin += len(source[begin:j]) - len(source[begin:j].lstrip())
    return statement, begin, j


def codec_field(source: bytes, start: int) -> tuple[str, int, int] | None:
    """The field of an `AttachmentCodec { encode: .., decode: .. }` literal whose value starts at `start`: its name
    and where the value ends."""
    code = _masked(source)
    field = re.search(rb"\b(encode|decode)\s*:\s*$", code[:start])
    opened = field and code.rfind(b"AttachmentCodec", 0, field.start())
    if not field or opened < 0:
        return None
    brace = code.find(b"{", opened)
    if not 0 <= brace < field.start() or _close(code, brace) <= start:
        return None
    depth, i = 0, start
    if code[start:start + 1] == b"|":
        i = code.find(b"|", start + 1) + 1
    while i < len(code):
        c = code[i:i + 1]
        if c in (b"(", b"[", b"{"):
            depth += 1
        elif c in (b")", b"]", b"}"):
            if not depth:
                break
            depth -= 1
        elif c == b"," and not depth:
            break
        i += 1
    return field.group(1).decode(), start, start + len(source[start:i].rstrip())


def codec_value(name: str, value: str) -> str | None:
    """An `AttachmentCodec`'s function as Sunrise's takes it (attachment-codecs-5085): the context after the value,
    and `encode` answering `Some` compound (Horizon's always wrote one)."""
    if not value.startswith("|"):
        return (f"|value, _| {value}(value).map(Some)" if name == "encode" else f"|saved, _| {value}(saved)")
    close = value.find("|", 1)
    given, body = value[1:close].rstrip().rstrip(","), value[close + 1:].strip()
    if close < 0 or body.startswith("->"):
        return None
    if name == "decode":
        return f"|{given}, _| {body}"
    return (f"|{given}, _| {{\n    let written: Result<mod_api::Compound, mod_api::AttachmentError> = {body};\n"
            "    written.map(Some)\n}")


def sync_codec(source: bytes, start: int, expr: str) -> str | None:
    """`.sync(codec)` given the disk's codec: a sync codec that asks it, whole every time as Horizon's was. Its
    functions capture nothing, so a codec held by a `let` is written in each again."""
    if not re.fullmatch(r"[\w:]+", expr):
        return None
    held = ""
    if not expr.rsplit("::", 1)[-1].isupper():
        code = _masked(source)
        lets = list(re.finditer(rb"\blet\s+" + expr.encode() + rb"\s*=\s*(?:\w+::)*AttachmentCodec\s*\{", code[:start]))
        if not lets:
            return None
        stop = _close(code, lets[-1].end() - 1)
        if code[stop:stop + 1] != b";":
            return None
        held = source[lets[-1].start():stop + 1].decode("utf-8", "replace") + " "
    return (f"mod_api::AttachmentSyncCodec {{ encode: |value, cx, _| {{ {held}({expr}.encode)(value, cx) }}, "
            f"decode: |saved, cx| {{ {held}({expr}.decode)(saved, cx) }} }}")


def _crate_root(path: Path, folder: Path) -> Path | None:
    """The `src/lib.rs` of the crate `path` is in, within the mod's `folder`."""
    for parent in path.parents:
        if (parent / "Cargo.toml").is_file():
            lib = parent / "src" / "lib.rs"
            return lib if lib.is_file() else None
        if parent == folder:
            return None
    return None


def fixes(diagnostics: list[dict], folder: Path, root: Path) -> list[tuple[Path, int, int, str]]:
    """The edits (file, byte start, byte end, new text) for `diagnostics` inside `folder`."""
    edits = []
    texts = {}

    def text_of(path: Path) -> bytes:
        if path not in texts:
            texts[path] = path.read_bytes()
        return texts[path]

    shaped = []
    for diag in diagnostics:
        code = (diag.get("code") or {}).get("code")
        if code not in ("E0061", "E0277", "E0599"):
            continue
        span = _span(diag, folder, root)
        path = span and _inside(span, folder, root)
        if not path:
            continue
        source, start, end = text_of(path), span["byte_start"], span["byte_end"]
        name = source[start:end].decode("utf-8", "replace")
        shape = host = call = None
        whole = "{}"
        if code == "E0277":
            # `let entity: EntityRef = player.into();`, the player's old `entity()` by another name.
            call = re.match(rb"\s*\(\s*\)", source[end:])
            if name != "into" or not call or not re.search(
                    r"`(?:\w+::)*EntityRef: (?:\w+::)*From<(?:\w+::)*PlayerRef>`", diag["message"]):
                continue
            shape = GONE_METHODS[("PlayerRef", "entity")][:2]
            host = host_near(source, start, end + call.end())
            if not host:
                continue
        elif name == "entity" and re.search(r"named `entity` found for struct `(?:\w+::)*PlayerRef`", diag["message"]) \
                and (path_form := re.search(rb"(?:\w+::)*PlayerRef::$", source[:start])):
            # `player.map(PlayerRef::entity)`: the function by its path.
            shape = GONE_METHODS[("PlayerRef", "entity")][:2]
            host = host_near(source, path_form.start(), end)
            if not host or source[end:].lstrip().startswith(b"("):
                continue
            start, call, whole = path_form.start(), re.match(rb"", source[end:]), "|player| player.{}"
        elif code == "E0061":
            shape = OLD_SHAPES.get((name, _missing_argument(diag)))
            m = re.search(r"takes (\d+) arguments? but (\d+) arguments? (?:were|was) supplied", diag["message"])
            if not shape and m:
                shape = FEWER_ARGUMENTS.get((name, int(m.group(1)), int(m.group(2))))
        else:
            m = re.search(r"no method named `(\w+)` found for (?:mutable )?(?:struct|reference) `(?:&(?:mut )?)*"
                          r"(?:[\w]+::)*(\w+)`", diag["message"])
            gone = GONE_METHODS.get((m.group(2), m.group(1))) if m and m.group(1) == name else None
            if gone:
                shape = gone[:2]
                call = re.match(rb"\s*\(\s*\)", source[end:])
                if gone[2]:
                    host = call and host_near(source, start, end + call.end())
                    if not host:
                        continue
        lib = _crate_root(path, folder)
        if not shape or not lib:
            continue
        method, trait = shape
        if host:
            edits.append((path, start, end + call.end(), whole.format(f"{method}({host})")))
        else:
            edits.append((path, start, end, method))
        edits.append((path, len(text_of(path)), len(text_of(path)),
                      f"\n#[allow(unused_imports)]\nuse crate::sunrise_compat::{trait} as _;\n"))
        if not (lib.parent / "sunrise_compat.rs").exists():
            (lib.parent / "sunrise_compat.rs").write_bytes(SUNRISE_COMPAT.read_bytes())
        if b"mod sunrise_compat;" not in text_of(lib):
            edits.append((lib, len(text_of(lib)), len(text_of(lib)), "\n#[doc(hidden)]\nmod sunrise_compat;\n"))
        shaped.append((path, span["byte_start"]))

    for diag in diagnostics:
        code = (diag.get("code") or {}).get("code", "")
        span = _span(diag, folder, root)
        if not span:
            continue
        path = _inside(span, folder, root)
        if not path:
            continue
        start, end = span["byte_start"], span["byte_end"]
        if any(p == path for p, _ in shaped):
            # A call of this file took its old shape this round: what else the compiler said here (the old
            # return type met, `?` on it) is asked again on the next build, against the old shape.
            continue
        source = text_of(path)
        expr = source[start:end].decode("utf-8", "replace")
        if code in ("E0308", "E0593"):
            at = next((s["byte_start"] for s in diag["spans"] if (s.get("label") or "").startswith("takes 1 argument")
                       and _inside(s, folder, root) == path), start)
            field = codec_field(source, at)
            value = field and codec_value(field[0], source[field[1]:field[2]].decode("utf-8", "replace"))
            if value and ("CodecContext" in json.dumps(diag) or code == "E0593"):
                edits.append((path, field[1], field[2], value))
                continue
            if code == "E0308" and re.search(r"AttachmentSyncCodec<.*found.*AttachmentCodec<", json.dumps(diag)):
                value = sync_codec(source, start, expr)
                if value:
                    edits.append((path, start, end, value))
                continue
        # rustc's own fix, where it is sure of it.
        sure = [s for child in diag.get("children", []) for s in child.get("spans", [])
                if s.get("suggestion_applicability") == "MachineApplicable" and s.get("suggested_replacement") is not None
                and _inside(s, folder, root)]
        if sure:
            for s in sure:
                edits.append((_inside(s, folder, root), s["byte_start"], s["byte_end"], s["suggested_replacement"]))
            continue
        if code == "E0308":
            # The label first (rustc's short display, `&str`), then the message, then a note (`&'static str`,
            # lifetimes and paths spelled out), for a span that followed a macro to its call.
            label = span.get("label") or next((s.get("label") or "" for s in diag["spans"] if s.get("is_primary")), "")
            pair = _types(label) or _types(diag["message"]) or next(
                (_types(c["message"]) for c in diag.get("children", []) if _types(c["message"])), None)
            if pair:
                pair = tuple(re.sub(r"&'static ", "&", t) for t in pair)
            rule = TYPE_RULES.get(pair) if pair else None
            if not rule and pair:
                rule = next((r for (want, got), r in SHAPE_RULES if re.fullmatch(want, pair[0])
                             and re.fullmatch(got, pair[1])), None)
            if not rule and pair == ("Option<RegistryName>", "&str"):
                # `kind.id(keys) != name`: the id is compared as text, as Horizon's was.
                other = next((s for s in diag["spans"] if not s.get("is_primary")
                              and "expected because" in (s.get("label") or "")), None)
                if other and _inside(other, folder, root) == path:
                    lhs = source[other["byte_start"]:other["byte_end"]].decode("utf-8", "replace")
                    edits.append((path, other["byte_start"], other["byte_end"], f"{_paren(lhs)}.as_deref()"))
                    edits.append((path, start, end, f"Some({expr})"))
                continue
            if not rule and pair and "EntityId" in "".join(pair):
                at = raw_id(source, start, end)
                if at:
                    edits.append((path, at, at, ".get()"))
                continue
            if rule:
                new = rule(expr)
                if re.fullmatch(r"[A-Za-z_]\w*", expr) and _shorthand(source, start, end):
                    # `Foo { id }`: the field keeps its name, the value is converted.
                    new = f"{expr}: {new}"
                edits.append((path, start, end, new))
        elif code == "E0658" and "str_as_str" in diag["message"] and expr == "as_str":
            # `.as_str()` on what is a `&str` now (Horizon handed a String): the value itself.
            dot = source.rfind(b".", 0, start)
            stop = _close(source, end) if source[end:end + 1] == b"(" else -1
            if dot >= 0 and stop > 0 and not source[dot + 1:start].strip():
                edits.append((path, dot, stop, ""))
        elif code == "E0631" and re.fullmatch(r"[\w:]+", expr):
            # `.map(str::to_owned)` over Sunrise's `RegistryName` (which derefs to `str`): the function on its text.
            note = " ".join(c["message"] for c in diag.get("children", [])) + diag["message"]
            if re.search(r"expected function signature `fn\((?:[\w:]+::)?RegistryName\) -> _`", note) \
                    and "found function signature `fn(&str) -> _`" in note:
                edits.append((path, start, end, f"|name| {expr}(&name)"))
        elif code == "E0061" and "expected `Text`, found `(Text, u32)`" in json.dumps(diag):
            # A tooltip's `lines.push((text, colour))`: Sunrise's takes the two as arguments.
            arg = next((s for c in diag.get("children", []) for s in c.get("spans", [])
                        if _inside(s, folder, root) == path and source[s["byte_start"]:s["byte_start"] + 1] == b"("), None)
            if arg:
                inner = source[arg["byte_start"] + 1:arg["byte_end"] - 1].decode("utf-8", "replace")
                edits.append((path, arg["byte_start"], arg["byte_end"], inner))
        elif code == "E0502":
            # `let name = player.name(host).unwrap_or_default();` borrowed the host where Horizon's gave a String,
            # and the host is wanted mutably later: the value is kept as its own.
            borrowed = next((s for s in diag["spans"] if "immutable borrow occurs" in (s.get("label") or "")), None)
            if borrowed and _inside(borrowed, folder, root) == path:
                # The read itself, or a closure that makes it (`player.map(|player| player.entity())`).
                used = next((s for s in diag["spans"] if "due to use of" in (s.get("label") or "")), borrowed)
                read = source.find(b"entity_before(", used["byte_start"] - len(b"entity_before(&"), used["byte_end"])
                if read >= 0:
                    # `entity.leash_to(host, player.entity())` lends the host to the entity's read inside a call that
                    # has it: the argument is read just before.
                    found = lent_first(source, read + len(b"entity_before("))
                    if found:
                        statement, begin, stop = found
                        kept = f"starling_read_{begin}"
                        value = source[begin:stop].decode("utf-8", "replace").rstrip()
                        edits.append((path, begin, stop, kept))
                        edits.append((path, statement, statement, f"let {kept} = {value};\n"))
                    continue
                # The host lent to a text read (`x.id(host)`, `player.name(host)`): Sunrise's text borrows the
                # host where Horizon's was owned, so the read is made owned right there (starling_owned).
                open_at = source.rfind(b"(", 0, borrowed["byte_start"])
                call = re.search(rb"\.(\w+)\s*$", source[:open_at]) if open_at >= 0 else None
                if call and call.group(1) in TEXT_READS and not source[open_at + 1:borrowed["byte_start"]].strip(b" &*"):
                    close = _close(source, open_at)
                    if close > 0 and not source[close:].startswith(b".starling_owned()"):
                        edits.append((path, close, close, ".starling_owned()"))
                        continue
                line_end = source.find(b";", borrowed["byte_end"])
                stmt_start = source.rfind(b"let ", 0, borrowed["byte_start"])
                newline = source.rfind(b"\n", 0, borrowed["byte_start"])
                if line_end > 0 and stmt_start >= 0 and stmt_start > newline:
                    init = source[stmt_start:line_end]
                    if re.search(rb"\.unwrap_or(?:_default\(\)|\(\"\"\))\s*$", init):
                        edits.append((path, line_end, line_end, ".to_owned()"))
        elif code == "E0061" and (expr, _missing_argument(diag)) in NEW_ARGUMENTS:
            value = NEW_ARGUMENTS[(expr, _missing_argument(diag))]
            for s in (s for c in diag.get("children", []) for s in c.get("spans", [])):
                new = s.get("suggested_replacement")
                if new and _inside(s, folder, root) == path and new.count("/* ") == 1:
                    edits.append((path, s["byte_start"], s["byte_end"], re.sub(r"/\* [^*]+ \*/", value, new)))
                    break
        elif code in ("E0061", "E0050"):
            # Horizon's per-index `insert(host, tx, index, resource, amount)` is Sunrise's `insert_at` (its
            # `insert` is the old `insert_any`): a call with the old arity, or a handler's method with the old
            # parameters, takes the new name.
            if code == "E0061":
                m = re.search(r"takes (\d+) arguments? but (\d+) arguments? (?:were|was) supplied", diag["message"])
                name, given, at = expr, int(m.group(2)) if m else -1, (start, end)
            else:
                m = re.search(r"method `(\w+)` has (\d+) parameters?", diag["message"])
                name, given = (m.group(1), int(m.group(2)) - 1) if m else ("", -1)
                fn = source.rfind(f"fn {name}".encode(), 0, start + 1)
                at = (fn + 3, fn + 3 + len(name)) if fn >= 0 else None
            if name in RENAMED_BY_ARITY and at and given == RENAMED_BY_ARITY[name][0]:
                edits.append((path, *at, RENAMED_BY_ARITY[name][1]))
        elif code == "E0609":
            m = re.search(r"no field `(\w+)` on type `&?(?:mut )?(?:[\w:]+::)?(\w+)", diag["message"])
            call = FIELD_CALLS.get((m.group(2), m.group(1))) if m else None
            if call and expr == m.group(1):
                edits.append((path, start, end, call))
        elif code == "E0432":
            m = re.search(r"unresolved import `(?:mod_api::)?(\w+)`", diag["message"])
            if m and m.group(1) in PRELUDE:
                if expr.startswith("mod_api::"):
                    # `use mod_api::name;`: the prelude's copy, by its own path.
                    edits.append((path, start, end, f"crate::starling_compat::{m.group(1)}"))
                elif expr == m.group(1):
                    # One name of a `use mod_api::{..}` list: out, with the comma after it (or before it).
                    after = len(source[end:]) - len(source[end:].lstrip())
                    if source[end + after:end + after + 1] == b",":
                        edits.append((path, start, end + after + 1, ""))
                    else:
                        before = source[:start].rstrip()
                        if before.endswith(b","):
                            edits.append((path, len(before) - 1, end, ""))
                        else:
                            edits.append((path, start, end, "self as _"))
        elif code == "E0659":
            # `Name` is ambiguous between two glob imports, `mod_api::*` and one of the mod's own: Sunrise's API
            # grew a name the mod already had. The mod was written before, so it meant its own, and an explicit
            # import of it beside its glob settles the module. Nothing when neither or both globs are mod_api's.
            m = re.search(r"`(\w+)` is ambiguous", diag["message"])
            globs = []
            for child in diag.get("children", []):
                for s in child.get("spans", []):
                    at = _inside(s, folder, root)
                    if at:
                        glob = text_of(at)[s["byte_start"]:s["byte_end"]].decode("utf-8", "replace")
                        if glob.endswith("::*"):
                            globs.append((at, s["byte_start"], glob[:-3]))
            api = [g for g in globs if g[2] == "mod_api" or g[2].startswith("mod_api::")]
            own = [g for g in globs if g not in api]
            if m and len(api) == 1 and len(own) == 1:
                at, glob_start, prefix = own[0]
                data = text_of(at)
                line = data.rfind(b"\n", 0, glob_start) + 1
                head = re.fullmatch(rb"(\s*)((?:pub(?:\([\w:]+\))?\s+)?)use\s+", data[line:glob_start])
                if head:
                    indent, vis = head.group(1).decode(), head.group(2).decode()
                    edits.append((at, line, line, f"{indent}{vis}use {prefix}::{m.group(1)};\n"))
        elif code == "E0063":
            # A struct's literal without a field it gained: the field in, first.
            m = re.search(r"missing fields? (.+) in initializer of `(?:\w+::)*(\w+)", diag["message"])
            opened = re.match(rb"\s*\{", source[end:])
            missing = re.findall(r"`(\w+)`", m.group(1)) if m else []
            if opened and missing and all((m.group(2), f) in NEW_FIELDS for f in missing):
                given = "".join(f" {f}: {NEW_FIELDS[(m.group(2), f)]}," for f in missing)
                edits.append((path, end + opened.end(), end + opened.end(), given))
        elif code == "E0593" and re.search(r"expected to take 2 arguments, but it takes 1", diag["message"]):
            # The closure is the span that "takes 1 argument"; the helper it is given to is in the main one.
            closure = next((s for s in diag["spans"] if (s.get("label") or "").startswith("takes 1 argument")), None)
            if closure and _inside(closure, folder, root) == path and re.match(
                    rf"(?:\w+::)*(?:{'|'.join(HOST_PREDICATES)})\b|\|", expr):
                at = closure["byte_start"]
                opening = source.find(b"|", at, closure["byte_end"])
                called = re.findall(rb"\b(\w+)\s*\(", source[max(0, at - 300):at])
                if opening >= 0 and any(name.decode() in HOST_PREDICATES for name in called):
                    edits.append((path, opening + 1, opening + 1, "_, "))
        elif code in ("E0277", "E0605") and "EntityId" in diag["message"]:
            at = raw_id(source, start, end)
            if at:
                edits.append((path, at, at, ".get()"))
        elif code == "E0614" and expr.startswith("*"):
            # `*pos` where `pos` is a value now.
            edits.append((path, start, end, expr[1:]))
        elif code == "E0599":
            m = re.search(r"no method named `(\w+)` found for (?:type|reference|mutable reference|struct|enum) `([^`]+)`",
                          diag["message"])
            if m and re.fullmatch(r"&?(?:\w+::)*EntityId", m.group(2)) and m.group(1) in NUMBER_METHODS:
                # A number's method on what is an `EntityId` now.
                dot = source.rfind(b".", 0, start)
                edits.append((path, dot, dot, ".get()"))
                continue
            kind = re.sub(r"^(?:&(?:mut )?)*(?:\w+::)*", "", m.group(2)) if m else ""
            if m and m.group(1) == expr and (kind, expr) in RENAMED:
                edits.append((path, start, end, RENAMED[(kind, expr)]))
                continue
            if expr in ("is_none_or", "is_some_and") and re.search(r"found for reference `&(?:\w+::)*ItemStack`",
                                                                  diag["message"]):
                # should-cause-reequip-animation-slot: `event.old` is the stack itself, no longer an `Option`.
                read = re.search(rb"\b\w+\.old\s*\.\s*$", source[:start])
                if read:
                    stop = read.start() + len(read.group(0).rstrip().rstrip(b".").rstrip())
                    edits.append((path, read.start(), stop, f"Some({source[read.start():stop].decode()})"))
                continue
            if m and m.group(1) == "get" and m.group(2) == "u32" and source[start - 1:end + 2] == b".get()":
                # Its `.id()` took the `.get()` in the same round (`raw_id`).
                edits.append((path, start - 1, end + 2, ""))
                continue
            if m and m.group(1) in GONE_OPTION_METHODS and PLAIN.fullmatch(m.group(2).lstrip("&")):
                # The span is the method's name: drop `.name(...)` (its arguments were the old default).
                dot = source.rfind(b".", 0, start)
                after = source[end:end + 1]
                stop = _close(source, end) if after == b"(" else end
                if dot >= 0 and stop > 0 and not source[dot + 1:start].strip():
                    edits.append((path, dot, stop, ""))
    return edits


def apply(edits: list[tuple[Path, int, int, str]]) -> int:
    """Writes the edits, latest first per file, skipping any that overlaps another; how many were made."""
    made = 0
    by_file = {}
    for path, start, end, new in edits:
        by_file.setdefault(path, []).append((start, end, new))
    for path, items in by_file.items():
        data = path.read_bytes()
        last = len(data) + 1
        for start, end, new in sorted(set(items), key=lambda e: (-e[0], -e[1])):
            if end > last:
                continue
            data = data[:start] + new.encode("utf-8") + data[end:]
            last = start
            made += 1
        path.write_bytes(data)
    return made


def from_cargo(stdout: str, package: str) -> list[dict]:
    """The error messages of `package` in `cargo ... --message-format=json` output."""
    out = []
    for line in stdout.splitlines():
        if not line.startswith("{"):
            continue
        msg = json.loads(line)
        # `path+file:///…#smod-x@0.1.0` (cargo 1.77 on) or `smod-x 0.1.0 (path+file:///…)`.
        if msg.get("reason") == "compiler-message" and msg["message"]["level"] == "error" \
                and re.search(rf"(?:^|[#/ ]){re.escape(package)}(?:[@# ]|$)", msg.get("package_id", "")):
            out.append(msg["message"])
    return out
