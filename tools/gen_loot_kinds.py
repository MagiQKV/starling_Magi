#!/usr/bin/env python3
"""Generate sunrise-world loot/{kinds,schema}.rs (K-P1) from the vanilla 26.3 loot registries."""
import argparse
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_CLIENT = ROOT / ".local/minecraft/26.3/sources/client/net/minecraft"
OUT_DIR = ROOT / "crates/sunrise-world/src/loot"

LOOT = "world/level/storage/loot"
BOOTSTRAPS = {
    "function": (f"{LOOT}/functions/LootItemFunctions.java", f"{LOOT}/functions"),
    "condition": (f"{LOOT}/predicates/LootItemConditionTypes.java", f"{LOOT}/predicates"),
    "entry": (f"{LOOT}/entries/LootPoolEntries.java", f"{LOOT}/entries"),
    "float": (f"{LOOT}/providers/number/floats/ContextFloatProviderTypes.java", f"{LOOT}/providers/number/floats"),
    "int": (f"{LOOT}/providers/number/ints/ContextIntProviderTypes.java", f"{LOOT}/providers/number/ints"),
    "slot": ("world/item/slot/SlotSources.java", "world/item/slot"),
    "level": ("world/item/enchantment/LevelBasedValue.java", "world/item/enchantment"),
    "effect": ("world/item/enchantment/effects/EnchantmentValueEffect.java", "world/item/enchantment/effects"),
}
EXPECTED_COUNTS = {"function": 42, "condition": 20, "entry": 9, "float": 28, "int": 23, "slot": 6, "level": 6, "effect": 6}
ENUM_NAMES = {
    "function": "LootFunctionKind", "condition": "LootConditionKind", "entry": "LootEntryKind",
    "float": "FloatProviderKind", "int": "IntProviderKind", "slot": "SlotSourceKind",
    "level": "LevelBasedValueKind", "effect": "ValueEffectKind",
}
BODY_NAMES = {
    "function": "FunctionBody", "condition": "ConditionBody", "entry": "EntryBody",
    "float": "FloatBody", "int": "IntBody", "slot": "SlotSourceBody",
    "level": "LevelValueBody", "effect": "ValueEffectBody",
}
SCHEMA_FNS = {
    "function": "function", "condition": "condition", "entry": "entry", "float": "float",
    "int": "int", "slot": "slot_source", "level": "level_value", "effect": "value_effect",
}
KEYWORDS = {"type", "ref", "match", "mod", "move", "box", "default", "in", "as", "fn", "loop", "use", "where", "yield"}

FN = f"{LOOT}/functions"
R, OPT = "REQ", "OPT"
EMPTY_LIST, EMPTY_MAP = "EMPTY_LIST", "EMPTY_MAP"


def c(value):
    return ("const", value)


def e(variant):
    return ("variant", variant)


def i(text):
    return ("id", text)


# Field: (json name, type, presence) where presence is R, OPT or a default literal.
COND = ("condition", "cond", OPT)
MODIFIER = ("modifier", "modifier", OPT)
UNIFORM = [("weight", "int", 1), ("quality", "int", 0)]

FUNCTIONS = {
    "set_count": [("count", "int_p", R), ("add", "bool", False)],
    "set_item": [("item", "item", R)],
    "enchant_with_levels": [("levels", "int_p", R), ("options", "set_enchantment", OPT), ("include_additional_cost_component", "bool", False)],
    "enchant_randomly": [("options", "set_enchantment", OPT), ("only_compatible", "bool", True), ("include_additional_cost_component", "bool", False)],
    "set_enchantments": [("enchantments", "map:reg_enchantment:int_p", EMPTY_MAP), ("add", "bool", False)],
    "set_custom_data": [("tag", "json:Nbt", R)],
    "set_components": [("components", "json:ComponentPatch", R)],
    "furnace_smelt": [("use_input_count", "bool", True)],
    "enchanted_count_increase": [("enchantment", "reg_enchantment", R), ("count", "float_p", R), ("limit", "int", 0)],
    "set_damage": [("damage", "float_p", R), ("add", "bool", False)],
    "set_attributes": [("modifiers", "list:rec:AttributeModifier:max", R), ("replace", "bool", True)],
    "set_name": [("name", "json:Text", OPT), ("entity", "enum:EntityTarget", OPT), ("target", "enum:NameTarget", e("CustomName"))],
    "exploration_map": [("destination", "set_structure", R), ("decoration", "reg_map_decoration", i("minecraft:mansion")), ("zoom", "byte", 2), ("search_radius", "int", 50), ("skip_existing_chunks", "bool", True)],
    "set_stew_effect": [("effects", "list:rec:StewEffect:max", EMPTY_LIST)],
    "copy_name": [("source", "arg:entity_or_block", R)],
    "set_contents": [("component", "enum:ContainerComponent", R), ("entries", "entries", R)],
    "modify_contents": [("component", "enum:ContainerComponent", R), ("modifier", "modifier", R)],
    "filtered": [("item_filter", "json:ItemPredicate", R), ("on_pass", "modifier", OPT), ("on_fail", "modifier", OPT)],
    "limit_count": [("limit", "rec:IntLimit", R)],
    "apply_bonus": [("enchantment", "reg_enchantment", R), ("*formula", "flat:bonus", R)],
    "set_loot_table": [("loot_table_id", "id", R), ("seed", "long", 0)],
    "explosion_decay": [],
    "set_lore": [("lore", "list:json:Text:256", R), ("*operation", "flat:list_op:256", R), ("entity", "enum:EntityTarget", OPT)],
    "fill_player_head": [("entity", "enum:EntityTarget", R)],
    "copy_custom_data": [("source", "nbt_provider", R), ("ops", "list:rec:CopyOperation:max", R)],
    "copy_state": [("block", "block", R), ("properties", "list:str:max", R)],
    "set_banner_pattern": [("patterns", "json:BannerPatterns", R), ("append", "bool", R)],
    "set_potion": [("id", "reg_potion", R)],
    "set_random_dyes": [("number_of_dyes", "int_p", R)],
    "set_random_potion": [("options", "set_potion", OPT)],
    "set_instrument": [("options", "set_instrument", R)],
    "sequence": [("functions", "modifiers", R)],
    "copy_components": [("source", "arg:component_source", R), ("include", "list:reg_data_component:max", OPT), ("exclude", "list:reg_data_component:max", OPT)],
    "set_fireworks": [("explosions", "standalone:json:Explosion:256", OPT), ("flight_duration", "int_u8", OPT)],
    "set_firework_explosion": [("shape", "json:FireworkShape", OPT), ("colors", "json:ColorList", OPT), ("fade_colors", "json:ColorList", OPT), ("trail", "bool", OPT), ("twinkle", "bool", OPT)],
    "set_book_cover": [("title", "json:Filterable", OPT), ("author", "str", OPT), ("generation", "int_0_3", OPT)],
    "set_written_book_pages": [("pages", "json:WrittenPages", R), ("*operation", "flat:list_op:max", R)],
    "set_writable_book_pages": [("pages", "json:WritablePages", R), ("*operation", "flat:list_op:100", R)],
    "toggle_tooltips": [("toggles", "map:reg_data_component:bool", R)],
    "set_ominous_bottle_amplifier": [("amplifier", "int_p", R)],
    "set_custom_model_data": [("floats", "standalone:float_p:max", OPT), ("flags", "standalone:bool:max", OPT), ("strings", "standalone:str:max", OPT), ("colors", "standalone:color_p:max", OPT)],
    "discard": [],
}

CONDITIONS = {
    "inverted": [("term", "cond", R)],
    "any_of": [("terms", "conds", R)],
    "all_of": [("terms", "conds", R)],
    "random_chance": [("chance", "float_p", R)],
    "random_chance_with_enchanted_bonus": [("unenchanted_chance", "float_01", R), ("enchanted_chance", "level", R), ("enchantment", "reg_enchantment", R)],
    "entity_properties": [("predicate", "json:EntityPredicate", OPT), ("entity", "enum:EntityTarget", R)],
    "killed_by_player": [],
    "entity_scores": [("scores", "map:str:int_range", R), ("entity", "enum:EntityTarget", R)],
    "match_block": [("*predicate", "flat:block_predicate", R)],
    "match_tool": [("predicate", "json:ItemPredicate", OPT)],
    "table_bonus": [("enchantment", "reg_enchantment", R), ("chances", "list:float:max:ne", R)],
    "survives_explosion": [],
    "damage_source_properties": [("predicate", "json:DamageSourcePredicate", OPT)],
    "location_check": [("predicate", "json:LocationPredicate", OPT), ("*offset", "flat:offsets", R)],
    "weather_check": [("raining", "bool", OPT), ("thundering", "bool", OPT)],
    "time_check": [("clock", "reg_world_clock", R), ("period", "long", OPT), ("value", "int_range", R)],
    "int_value_check": [("value", "int_p", R), ("test", "int_range", R)],
    "float_value_check": [("value", "float_p", R), ("test", "float_range", R)],
    "enchantment_active_check": [("active", "bool", R)],
    "environment_attribute_check": [("attribute", "reg_env_attribute", R), ("value", "json:AttributeValue", R)],
}

ENTRIES = {
    "empty": list(UNIFORM),
    "item": [("name", "item", R)] + UNIFORM,
    "loot_table": [("value", "tables", R), ("expand", "bool", False)] + UNIFORM,
    "dynamic": [("name", "id", R)] + UNIFORM,
    "tag": [("items", "set_item", R), ("expand", "bool", False)] + UNIFORM,
    "slots": [("slot_source", "slot_source", R)] + UNIFORM,
    "alternatives": [("children", "entries", EMPTY_LIST)],
    "sequence": [("children", "entries", EMPTY_LIST)],
    "group": [("children", "entries", EMPTY_LIST)],
}


def unary(kind):
    return [("input", kind, R)]


def binary(kind):
    return [("left", kind, R), ("right", kind, R)]


def provider_fields(p, other):
    fallback = ("fallback", f"{p}_p", c(0 if p == "int" else 0.0))
    return {
        "conditional": [("condition", "cond", R), ("on_true", f"{p}_p", R), ("on_false", f"{p}_p", c(0 if p == "int" else 0.0))],
        "number_dispatcher": [("cases", f"list:rec:{p.capitalize()}Case:max", R), ("default", f"{p}_p", c(0 if p == "int" else 0.0))],
        "storage": [("*access", "flat:stored_number", R), fallback],
        "uniform": [("min", f"{p}_p", R), ("max", f"{p}_p", R)],
        "weighted_list": [("distribution", f"list:rec:Weighted{p.capitalize()}:max:ne", R)],
        "environment_attribute": [("attribute", "reg_env_attribute", R)],
        "avg": [("inputs", f"{p}s_p", R)], "max": [("inputs", f"{p}s_p", R)], "min": [("inputs", f"{p}s_p", R)],
        "add": [("inputs", f"{p}s_p", R)], "mul": [("inputs", f"{p}s_p", R)],
        "sub": binary(f"{p}_p"), "div": binary(f"{p}_p"), "mod": binary(f"{p}_p"),
        "pow": [("base", f"{p}_p", R), ("exponent", f"{p}_p", R)],
        "abs": unary(f"{p}_p"), "negate": unary(f"{p}_p"),
    }


FLOATS = provider_fields("float", "int")
FLOATS.update({
    "ceil": unary("float_p"), "cos": unary("float_p"), "floor": unary("float_p"), "round": unary("float_p"),
    "sin": unary("float_p"), "sqrt": unary("float_p"), "truncate": unary("float_p"),
    "from_int": unary("int_p"), "length": [("inputs", "floats_p", R)],
    "constant": [("value", "float", R)], "enchantment_level": [("amount", "level", R)],
})
INTS = provider_fields("int", "float")
INTS.update({
    "from_float": unary("float_p"), "binomial": [("n", "int_p", R), ("p", "float_p", R)],
    "constant": [("value", "int", R)], "floor_mod": binary("int_p"), "floor_div": binary("int_p"),
    "score": [("target", "score_name", R), ("score", "str", R), ("fallback", "int_p", c(0))],
})

SLOTS = {
    "group": [("terms", "slot_sources", R)],
    "filtered": [("slot_source", "slot_source", R), ("item_filter", "json:ItemPredicate", R)],
    "limit_slots": [("slot_source", "slot_source", R), ("limit", "int_pos", R)],
    "slot_range": [("source", "arg:slot_source", e("Container")), ("slots", "json:SlotRange", R)],
    "contents": [("slot_source", "slot_source", R), ("component", "enum:ContainerComponent", R)],
    "empty": [],
}

LEVELS = {
    "clamped": [("value", "level", R), ("min", "float", R), ("max", "float", R)],
    "fraction": [("numerator", "level", R), ("denominator", "level", R)],
    "levels_squared": [("added", "float", R)],
    "linear": [("base", "float", R), ("per_level_above_first", "float", R)],
    "exponent": [("base", "level", R), ("power", "level", R)],
    "lookup": [("values", "list:float:max", R), ("fallback", "level", R)],
}
EFFECTS = {
    "add": [("value", "level", R)],
    "all_of": [("effects", "list:value_effect:max", R)],
    "multiply": [("factor", "level", R)],
    "remove_binomial": [("chance", "level", R)],
    "exponential": [("base", "level", R), ("exponent", "level", R)],
    "set": [("value", "level", R)],
}
TABLES = {
    "function": FUNCTIONS, "condition": CONDITIONS, "entry": ENTRIES, "float": FLOATS,
    "int": INTS, "slot": SLOTS, "level": LEVELS, "effect": EFFECTS,
}
COMMON = {
    "function": [COND], "condition": [], "entry": [COND, MODIFIER], "float": [], "int": [],
    "slot": [], "level": [], "effect": [],
}

RECORDS = {
    "AttributeModifier": (f"{FN}/SetAttributesFunction.java", [("id", "id", R), ("attribute", "reg_attribute", R), ("operation", "enum:AttributeOperation", R), ("amount", "float_p", R), ("slot", "json:SlotGroups", R)]),
    "StewEffect": (f"{FN}/SetStewEffectFunction.java", [("type", "reg_mob_effect", R), ("duration", "int_p", R)]),
    "CopyOperation": (f"{FN}/CopyCustomDataFunction.java", [("source", "nbt_path", R), ("target", "nbt_path", R), ("op", "enum:MergeStrategy", R)]),
    "IntLimit": (f"{LOOT}/IntLimit.java", [("min", "int_p", OPT), ("max", "int_p", OPT)]),
    "FloatCase": (f"{LOOT}/providers/number/DispatcherProvider.java", [("condition", "cond", R), ("value", "float_p", R)]),
    "IntCase": (f"{LOOT}/providers/number/DispatcherProvider.java", [("condition", "cond", R), ("value", "int_p", R)]),
    "WeightedFloat": ("util/random/Weighted.java", [("data", "float_p", R), ("weight", "int_nn", R)]),
    "WeightedInt": ("util/random/Weighted.java", [("data", "int_p", R), ("weight", "int_nn", R)]),
}

ENUMS = {
    "EntityTarget": (False, [("This", "this"), ("Attacker", "attacker"), ("DirectAttacker", "direct_attacker"), ("AttackingPlayer", "attacking_player"), ("TargetEntity", "target_entity"), ("InteractingEntity", "interacting_entity")]),
    "ContextArg": (False, [("This", "this"), ("Attacker", "attacker"), ("DirectAttacker", "direct_attacker"), ("AttackingPlayer", "attacking_player"), ("TargetEntity", "target_entity"), ("InteractingEntity", "interacting_entity"), ("BlockEntity", "block_entity"), ("Tool", "tool"), ("Container", "container")]),
    "NameTarget": (False, [("CustomName", "custom_name"), ("ItemName", "item_name")]),
    "MergeStrategy": (False, [("Replace", "replace"), ("Append", "append"), ("Merge", "merge")]),
    "AttributeOperation": (False, [("AddValue", "add_value"), ("AddMultipliedBase", "add_multiplied_base"), ("AddMultipliedTotal", "add_multiplied_total")]),
    "ListMode": (False, [("ReplaceAll", "replace_all"), ("ReplaceSection", "replace_section"), ("Insert", "insert"), ("Append", "append")]),
    "EnchantmentTarget": (False, [("Attacker", "attacker"), ("DamagingEntity", "damaging_entity"), ("Victim", "victim")]),
    "ContainerComponent": (True, [("Container", "container"), ("BundleContents", "bundle_contents"), ("ChargedProjectiles", "charged_projectiles")]),
    "BonusFormulaKind": (True, [("BinomialWithBonusCount", "binomial_with_bonus_count"), ("UniformBonusCount", "uniform_bonus_count"), ("OreDrops", "ore_drops")]),
}
ARG_SETS = {
    "entity_or_block": ["this", "attacker", "direct_attacker", "attacking_player", "target_entity", "interacting_entity", "block_entity"],
    "component_source": ["this", "attacker", "direct_attacker", "attacking_player", "target_entity", "interacting_entity", "block_entity", "tool"],
    "slot_source": ["this", "attacker", "direct_attacker", "attacking_player", "target_entity", "interacting_entity", "block_entity", "container"],
    "block_entity": ["block_entity"],
}
REGISTRY_KINDS = {
    "item": ("Item", "Some(RowRegistry::ITEM)"), "block": ("Block", "Some(RowRegistry::BLOCK)"),
    "enchantment": ("Enchantment", "None"), "potion": ("Potion", "None"), "mob_effect": ("MobEffect", "None"),
    "attribute": ("Attribute", "None"), "map_decoration": ("MapDecorationType", "None"),
    "env_attribute": ("EnvironmentAttribute", "None"), "data_component": ("DataComponentType", "None"),
    "world_clock": ("WorldClock", "None"), "structure": ("Structure", "None"), "instrument": ("Instrument", "None"),
}

# Simple types: name -> (schema Ty expression, Rust type, binder method + extra args).
SIMPLE = {
    "bool": ("Ty::Bool", "bool", "b_bool", ""),
    "byte": ("Ty::Byte", "i8", "b_byte", ""),
    "int": ("Ty::Int", "i32", "b_int", ""),
    "int_nn": ("Ty::IntRange { min: 0, max: i32::MAX }", "i32", "b_int_in", ", 0, i32::MAX"),
    "int_pos": ("Ty::IntRange { min: 1, max: i32::MAX }", "i32", "b_int_in", ", 1, i32::MAX"),
    "int_u8": ("Ty::IntRange { min: 0, max: 255 }", "i32", "b_int_in", ", 0, 255"),
    "int_0_3": ("Ty::IntRange { min: 0, max: 3 }", "i32", "b_int_in", ", 0, 3"),
    "long": ("Ty::Long", "i64", "b_long", ""),
    "float": ("Ty::Float", "f32", "b_float", ""),
    "float_01": ("Ty::FloatRange { min: 0.0, max: 1.0 }", "f32", "b_float_in", ", 0.0, 1.0"),
    "str": ("Ty::Str { max: None }", "Box<str>", "b_str", ", None"),
    "id": ("Ty::Id", "Identifier", "b_id", ""),
    "item": ("Ty::Item", "ItemRow", "b_item", ""),
    "block": ("Ty::Block", "BlockRow", "b_block", ""),
    "int_p": ("Ty::IntProvider", "IntId", "b_int_provider", ""),
    "float_p": ("Ty::FloatProvider", "FloatId", "b_float_provider", ""),
    "color_p": ("Ty::ColorProvider", "IntId", "b_color_provider", ""),
    "ints_p": ("Ty::IntProviderSet", "Box<[IntId]>", "b_int_providers", ""),
    "floats_p": ("Ty::FloatProviderSet", "Box<[FloatId]>", "b_float_providers", ""),
    "cond": ("Ty::Condition", "ConditionId", "b_condition", ""),
    "conds": ("Ty::ConditionSet", "Box<[ConditionId]>", "b_conditions", ""),
    "modifier": ("Ty::Modifier", "FunctionId", "b_modifier", ""),
    "modifiers": ("Ty::ModifierSet", "Box<[FunctionId]>", "b_modifiers", ""),
    "tables": ("Ty::TableSet", "Box<[TableId]>", "b_tables", ""),
    "entries": ("Ty::EntryList", "Box<[EntryId]>", "b_entries", ""),
    "slot_source": ("Ty::SlotSource", "SlotSourceId", "b_slot_source", ""),
    "slot_sources": ("Ty::SlotSourceSet", "Box<[SlotSourceId]>", "b_slot_sources", ""),
    "level": ("Ty::LevelValue", "LevelValueId", "b_level_value", ""),
    "value_effect": ("Ty::ValueEffect", "ValueEffectId", "b_value_effect", ""),
    "int_range": ("Ty::IntRangePredicate", "IntRange", "b_int_range", ""),
    "float_range": ("Ty::FloatRangePredicate", "FloatRange", "b_float_range", ""),
    "nbt_provider": ("Ty::NbtProvider", "NbtProvider", "b_nbt_provider", ""),
    "score_name": ("Ty::ScoreName", "ScoreName", "b_score_name", ""),
    "nbt_path": ("Ty::NbtPath", "NbtPath", "b_nbt_path", ""),
}
FLAT_NAMES = {"list_op": {"mode", "offset", "size"}, "stored_number": {"storage", "path"}, "offsets": {"offsetX", "offsetY", "offsetZ"}, "bonus": {"formula", "parameters", "extra", "probability", "bonusMultiplier"}, "block_predicate": set()}
FLAT = {
    "bonus": ("Ty::BonusFormula", "BonusFormula", "b_bonus_formula", ""),
    "offsets": ("Ty::Offsets", "BlockOffset", "b_offsets", ""),
    "stored_number": ("Ty::StoredNumber", "StoredNumber", "b_stored_number", ""),
    "block_predicate": ("Ty::BlockPredicate", "Value", "b_block_predicate", ""),
}
USED_OPAQUE = set()
USED_REGISTRIES = set()


def pascal(name):
    return "".join(part.capitalize() for part in name.split("_"))


def rust_name(name):
    name = name.lstrip("*")
    return f"r#{name}" if name in KEYWORDS else name


class Type:
    """One resolved field type: schema expression, Rust type and decode call builder."""

    def __init__(self, text, depth=0):
        self.text = text
        self.depth = depth
        parts = text.split(":")
        head = parts[0]
        self.flat = False
        if head in SIMPLE:
            self.ty, self.rust, self.method, self.args = SIMPLE[head]
            self.build = lambda r, v, p: f"{r}.{self.method}({v}, {p}{self.args})?"
        elif head.startswith("reg_") or head.startswith("set_"):
            reg = head.split("_", 1)[1]
            kind = REGISTRY_KINDS[reg][0]
            USED_REGISTRIES.add(kind)
            if head.startswith("reg_"):
                self.ty, self.rust = f"Ty::Registry(RegistryKind::{kind})", "Identifier"
                self.build = lambda r, v, p, kind=kind: f"{r}.b_registry({v}, {p}, RegistryKind::{kind})?"
            else:
                self.ty, self.rust = f"Ty::HolderSet(RegistryKind::{kind})", "HolderSetRef"
                self.build = lambda r, v, p, kind=kind: f"{r}.b_holder_set({v}, {p}, RegistryKind::{kind})?"
        elif head == "json":
            kind = parts[1]
            USED_OPAQUE.add(kind)
            self.ty, self.rust, method = f"Ty::Opaque(OpaqueKind::{kind})", "Value", "b_json"
            if kind == "ComponentPatch":
                self.rust, method = "Box<[(Identifier, ComponentEdit)]>", "b_component_patch"
            self.build = lambda r, v, p: f"{r}.{method}({v}, {p})?"
        elif head == "enum":
            name = parts[1]
            self.ty, self.rust = f"Ty::Enum(\"{name}\")", name
            self.build = lambda r, v, p, name=name: f"{r}.b_enum::<{name}>({v}, {p})?"
        elif head == "arg":
            name = parts[1]
            self.ty, self.rust = f"Ty::ContextArg(ArgSet::{pascal(name)})", "ContextArg"
            self.build = lambda r, v, p, name=name: f"{r}.b_context_arg({v}, {p}, ArgSet::{pascal(name)})?"
        elif head == "rec":
            name = parts[1]
            self.ty, self.rust = f"Ty::Record(\"{name}\")", name
            self.build = lambda r, v, p, name=name: f"{r}.b_rec_{snake(name)}({v}, {p})?"
        elif head == "list":
            inner_parts = parts[1:]
            cap = inner_parts[-1]
            non_empty = False
            if cap == "ne":
                non_empty = True
                inner_parts = inner_parts[:-1]
                cap = inner_parts[-1]
            inner_text = ":".join(inner_parts[:-1])
            self.inner = Type(inner_text, depth + 1)
            cap_expr = "usize::MAX" if cap == "max" else cap
            self.ty = f"Ty::List {{ elem: &{self.inner.ty}, max: {cap_expr}, non_empty: {str(non_empty).lower()} }}"
            self.rust = f"Box<[{self.inner.rust}]>"
            self.build = lambda r, v, p: self._list(r, v, p, cap_expr, non_empty)
        elif head == "map":
            self.key, self.val = Type(parts[1], depth + 1), Type(":".join(parts[2:]), depth + 1)
            self.ty = f"Ty::Map {{ key: &{self.key.ty}, value: &{self.val.ty} }}"
            self.rust = f"Box<[({self.key.rust}, {self.val.rust})]>"
            self.build = lambda r, v, p: (
                f"{r}.b_map({v}, {p}, |s, v, p| {_ok(self.key.build('s', 'v', 'p'))}, "
                f"|s, v, p| {_ok(self.val.build('s', 'v', 'p'))})?"
            )
        elif head == "standalone":
            cap = parts[-1]
            self.inner = Type(":".join(parts[1:-1]), depth + 1)
            cap_expr = "usize::MAX" if cap == "max" else cap
            self.ty = f"Ty::StandAlone {{ elem: &{self.inner.ty}, max: {cap_expr} }}"
            self.rust = f"StandAlone<{self.inner.rust}>"
            self.build = lambda r, v, p: (
                f"{r}.b_standalone({v}, {p}, {cap_expr}, |s, v, p| {_ok(self.inner.build('s', 'v', 'p'))})?"
            )
        elif head == "flat" and parts[1] == "list_op":
            cap = parts[2]
            cap_expr = "usize::MAX" if cap == "max" else cap
            self.flat = True
            self.ty, self.rust = f"Ty::ListOp {{ max: {cap_expr} }}", "ListOp"
            self.build = lambda r, v, p: f"{r}.b_list_op(obj, p, {cap_expr})?"
        elif head == "flat" and parts[1] in FLAT:
            self.flat = True
            self.ty, self.rust, self.method, self.args = FLAT[parts[1]]
            arg = "obj" if parts[1] == "block_predicate" else "obj, p"
            self.build = lambda r, v, p, arg=arg: f"{r}.{self.method}({arg})?"
        else:
            sys.exit(f"gen_loot_kinds: unknown field type {text!r}")

    def _list(self, r, v, p, cap_expr, non_empty):
        inner = self.inner.build("s", "v", "p")
        return f"{r}.b_list({v}, {p}, {cap_expr}, {str(non_empty).lower()}, |s, v, p| {_ok(inner)})?"


def _ok(expr):
    return expr[:-1] if expr.endswith("?") else f"Ok({expr})"


def snake(name):
    return re.sub(r"(?<!^)(?=[A-Z])", "_", name).lower()


def default_expr(ty, default):
    """Rust expression for a vanilla optionalFieldOf default, typed to the field."""
    if default is EMPTY_LIST or default == EMPTY_LIST:
        return "Box::new([])"
    if default == EMPTY_MAP:
        return "Box::new([])"
    if isinstance(default, bool):
        return "true" if default else "false"
    if isinstance(default, tuple):
        tag, value = default
        if tag == "const":
            return "self.const_int(0)" if isinstance(value, int) else "self.const_float(0.0)"
        if tag == "variant":
            return f"{ty.rust}::{value}"
        if tag == "id":
            return f'Identifier::parse("{value}").expect("literal identifier")'
    if isinstance(default, int):
        return str(default)
    sys.exit(f"gen_loot_kinds: unsupported default {default!r}")


def default_schema(ty, default):
    if default == R:
        return "Presence::Required"
    if default == OPT:
        return "Presence::Optional"
    if default == EMPTY_LIST or default == EMPTY_MAP:
        return "Presence::Default(DefaultValue::Empty)"
    if isinstance(default, bool):
        return f"Presence::Default(DefaultValue::Bool({str(default).lower()}))"
    if isinstance(default, tuple):
        tag, value = default
        if tag == "const":
            return f"Presence::Default(DefaultValue::ConstInt({value}))" if isinstance(value, int) else f"Presence::Default(DefaultValue::ConstFloat({value!r}))"
        if tag == "variant":
            return f'Presence::Default(DefaultValue::Variant("{value}"))'
        if tag == "id":
            return f'Presence::Default(DefaultValue::Id("{value}"))'
    if isinstance(default, int):
        return f"Presence::Default(DefaultValue::Int({default}))"
    sys.exit(f"gen_loot_kinds: unsupported default {default!r}")


# ---------- vanilla evidence ----------

NAME_RE = re.compile(r'(?:fieldOf|optionalFieldOf|lenientOptionalFieldOf|dispatchMap)\("(\w+)"')
NUM = f"{LOOT}/providers/number"
HELPERS = {
    "function": [("commonFields(", {"condition"}, [f"{FN}/LootItemConditionalFunction.java"]), ("ListOperation.codec(", {"mode", "offset", "size"}, [f"{FN}/ListOperation.java"]), ("ListOperation.UNLIMITED_CODEC", {"mode", "offset", "size"}, [f"{FN}/ListOperation.java"]), ("ListOperation.StandAlone.codec(", {"values", "mode", "offset", "size"}, [f"{FN}/ListOperation.java"])],
    "condition": [("createCodec(", {"terms"}, [f"{LOOT}/predicates/CompositeLootItemCondition.java"])],
    "entry": [("uniformFields(", {"weight", "quality", "condition", "modifier"}, [f"{LOOT}/entries/UniformContainerBase.java", f"{LOOT}/entries/LootPoolEntryContainer.java"]), ("expandableFields(", {"expand", "weight", "quality", "condition", "modifier"}, [f"{LOOT}/entries/ExpandableContainerBase.java", f"{LOOT}/entries/UniformContainerBase.java", f"{LOOT}/entries/LootPoolEntryContainer.java"]), ("createCodec(", {"children", "condition", "modifier"}, [f"{LOOT}/entries/CompositeEntryBase.java", f"{LOOT}/entries/LootPoolEntryContainer.java"])],
    "float": [], "int": [], "level": [], "effect": [],
    "slot": [("commonFields(", {"slot_source"}, ["world/item/slot/TransformedSlotSource.java"]), ("createCodec(", {"terms"}, ["world/item/slot/CompositeSlotSource.java"])],
}
PROVIDER_HELPERS = [
    ("UnaryProvider.codec(", {"input"}, [f"{NUM}/UnaryProvider.java"]), ("BinaryProvider.mapCodec(", {"left", "right"}, [f"{NUM}/BinaryProvider.java"]),
    ("AggregateProvider.mapCodec(", {"inputs"}, [f"{NUM}/AggregateProvider.java"]), ("ConditionalProvider.mapCodec(", {"condition", "on_true", "on_false"}, [f"{NUM}/ConditionalProvider.java"]),
    ("DispatcherProvider.mapCodec(", {"cases", "default"}, [f"{NUM}/DispatcherProvider.java"]), ("DistributionProvider.mapCodec(", {"distribution"}, [f"{NUM}/DistributionProvider.java"]),
    ("RangeProvider.mapCodec(", {"min", "max"}, [f"{NUM}/RangeProvider.java"]), ("PowerProvider.mapCodec(", {"base", "exponent"}, [f"{NUM}/PowerProvider.java"]),
    ("EnvironmentAttributeProvider.mapCodec(", {"attribute"}, [f"{NUM}/EnvironmentAttributeProvider.java"]),
    ("StoredNumberAccess.MAP_CODEC", {"storage", "path"}, [f"{NUM}/StoredNumberAccess.java"]),
]
EXTRA_NAMES = {"apply_bonus": {"formula", "parameters"}}


def read(path):
    if not path.is_file():
        sys.exit(f"gen_loot_kinds: missing vanilla source {path}")
    return path.read_text()


def bootstrap(root, family):
    bootstrap_file, folder = BOOTSTRAPS[family]
    text = read(root / bootstrap_file)
    regs = re.findall(r'Registry\.register\(registry, "(\w+)", ([\w.]+)\.(?:MAP_)?CODEC\)', text)
    if len(regs) != EXPECTED_COUNTS[family]:
        sys.exit(f"gen_loot_kinds: {family} bootstrap has {len(regs)} kinds, expected {EXPECTED_COUNTS[family]}")
    return regs, folder


def class_file(root, family, folder, cls):
    if family == "level":
        return root / BOOTSTRAPS["level"][0]
    if family == "effect" and "." in cls:
        return root / folder / "AllOf.java"
    return root / folder / f"{cls.split('.')[0]}.java"


def java_names(root, family, kind, cls, folder):
    text = read(class_file(root, family, folder, cls))
    names = set(NAME_RE.findall(text))
    helpers = HELPERS[family] + (PROVIDER_HELPERS if family in ("float", "int") else [])
    for token, expansion, helper_files in helpers:
        if token not in text or (family == "condition" and "extends CompositeLootItemCondition" not in text):
            continue
        helper_text = "".join(read(root / f) for f in helper_files)
        for name in expansion:
            if f'"{name}"' not in helper_text:
                sys.exit(f"gen_loot_kinds: helper {helper_files[0]} no longer names field {name!r}")
        names |= expansion
    if family == "level":
        names = level_names(text, cls)
    return names | EXTRA_NAMES.get(kind, set())


def level_names(text, cls):
    simple = cls.split(".")[1]
    match = re.search(rf"record {simple}\(.*?\n   \}}\n", text, re.S)
    return set(NAME_RE.findall(match.group(0))) if match else set()


def declared_names(family, kind, fields, class_name):
    names = set()
    for name, type_text, _ in fields:
        if not name.startswith("*"):
            names.add(name)
        names |= nested_names(Type(type_text), class_name)
    return names


def nested_names(ty, class_name):
    names = set()
    parts = ty.text.split(":")
    head = parts[0]
    if head == "rec":
        source, fields = RECORDS[parts[1]]
        if Path(source).name == class_name:
            for fname, ftype, _ in fields:
                names.add(fname)
                names |= nested_names(Type(ftype), class_name)
    if hasattr(ty, "inner"):
        names |= nested_names(ty.inner, class_name)
        if head == "standalone":
            names |= {"values", "mode", "offset", "size"}
    if hasattr(ty, "key"):
        names |= nested_names(ty.key, class_name) | nested_names(ty.val, class_name)
    if head == "flat":
        names |= FLAT_NAMES.get(parts[1], set())
    return names


def check_evidence(root, family, regs, folder):
    table = TABLES[family]
    ids = [kind for kind, _ in regs]
    if set(ids) != set(table):
        sys.exit(f"gen_loot_kinds: {family} kind table differs from the vanilla bootstrap\n  vanilla-only {sorted(set(ids) - set(table))}\n  table-only   {sorted(set(table) - set(ids))}")
    table = TABLES[family] = {kind: table[kind] for kind in ids}
    common = {name for name, _, _ in COMMON[family]}
    for kind, cls in regs:
        found = java_names(root, family, kind, cls, folder)
        class_name = class_file(root, family, folder, cls).name
        declared = declared_names(family, kind, table[kind], class_name) | common
        missing, extra = declared - found, found - declared
        if missing or extra:
            sys.exit(f"gen_loot_kinds: {family} {kind} ({cls}) fields differ from vanilla: declared-not-found {sorted(missing)}, found-not-declared {sorted(extra)}")
    for name, (path, fields) in RECORDS.items():
        text = read(root / path)
        for fname, _, _ in fields:
            if f'"{fname}"' not in text:
                sys.exit(f"gen_loot_kinds: record {name} field {fname!r} not found in {path}")


def structure_evidence(root):
    for rel, names in [
        (f"{LOOT}/LootTable.java", ["type", "random_sequence", "pools", "modifier"]),
        (f"{LOOT}/LootPool.java", ["entries", "condition", "modifier", "rolls", "bonus_rolls"]),
        (f"{LOOT}/providers/nbt/StorageNbtProvider.java", ["source"]),
        (f"{LOOT}/providers/nbt/ContextNbtProvider.java", ["target"]),
        (f"{LOOT}/providers/score/FixedScoreboardNameProvider.java", ["name"]),
        (f"{LOOT}/providers/score/ContextScoreboardNameProvider.java", ["target"]),
        (f"{LOOT}/IntRangePredicate.java", ["min", "max"]),
        (f"{LOOT}/FloatRangePredicate.java", ["min", "max"]),
        ("world/item/enchantment/ConditionalEffect.java", ["effect", "requirements"]),
        ("world/item/enchantment/TargetedConditionalEffect.java", ["enchanted", "affected", "effect", "requirements"]),
    ]:
        text = read(root / rel)
        for name in names:
            if f'"{name}"' not in text:
                sys.exit(f"gen_loot_kinds: {rel} no longer names field {name!r}")


def value_effect_components(root):
    text = read(root / "world/item/enchantment/EnchantmentEffectComponents.java")
    found = []
    for block in re.split(r"\n   DataComponentType<", text)[1:]:
        match = re.search(r'register\(\s*"(\w+)"', block)
        if not match or "EnchantmentValueEffect.CODEC" not in block:
            continue
        if "TargetedConditionalEffect.equipmentDropsCodec" in block:
            shape = "Targeted"
        elif "ConditionalEffect.codec(EnchantmentValueEffect.CODEC)" in block:
            shape = "Conditional"
        else:
            shape = "Direct"
        found.append((match.group(1), shape))
    if len(found) != 19:
        sys.exit(f"gen_loot_kinds: found {len(found)} value-effect enchantment components, expected 19")
    return found


# ---------- emit ----------


def emit_enum(name, variants, doc_ids=True, ns=False):
    ids = [(v, ("minecraft:" if ns else "") + i_) for v, i_ in variants]
    out = ["#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]", f"pub enum {name} {{"]
    out += [f"    {v}," for v, _ in ids]
    out += ["}", f"impl {name} {{", f"    pub const ALL: [Self; {len(ids)}] = ["]
    out += [f"        Self::{v}," for v, _ in ids]
    out += ["    ];", "    pub const fn id(self) -> &'static str {", "        match self {"]
    out += [f'            Self::{v} => "{i_}",' for v, i_ in ids]
    out += ["        }", "    }", "    pub fn from_id(id: &str) -> Option<Self> {", "        match id {"]
    out += [f'            "{i_}" => Some(Self::{v}),' for v, i_ in ids]
    out += ["            _ => None,", "        }", "    }", "}"]
    if name in ("EntityTarget", "NameTarget", "MergeStrategy", "AttributeOperation", "ListMode", "EnchantmentTarget", "ContainerComponent", "BonusFormulaKind", "ContextArg"):
        out += [f"impl StrEnum for {name} {{", f'    const NAME: &\'static str = "{name}";', f"    const NAMESPACED: bool = {str(ns).lower()};", "    fn from_id(id: &str) -> Option<Self> {", f"        {name}::from_id(id)", "    }", "}"]
    return out


def emit_kind_enum(family, regs, extra=None):
    name = ENUM_NAMES[family]
    ids = [(pascal(kind), f"minecraft:{kind}") for kind, _ in regs]
    out = ["#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]", f"pub enum {name} {{"]
    if extra:
        out.append(f"    {extra[0]},")
    out += [f"    {v}," for v, _ in ids]
    all_variants = ([(extra[0], extra[1])] if extra else []) + ids
    out += ["}", f"impl {name} {{", f"    pub const ALL: [Self; {len(all_variants)}] = ["]
    out += [f"        Self::{v}," for v, _ in all_variants]
    out += ["    ];"]
    if extra:
        out += [f"    pub const REGISTERED: [Self; {len(ids)}] = ["] + [f"        Self::{v}," for v, _ in ids] + ["    ];"]
    out += ["    pub const fn id(self) -> &'static str {", "        match self {"]
    out += [f'            Self::{v} => "{i_}",' for v, i_ in all_variants]
    out += ["        }", "    }", "    pub fn from_id(id: &str) -> Option<Self> {", "        match id {"]
    out += [f'            "{i_}" => Some(Self::{v}),' for v, i_ in ids]
    out += ["            _ => None,", "        }", "    }", "}"]
    return out


def gen_kinds(all_regs):
    out = ["//! Generated by tools/gen_loot_kinds.py from the vanilla 26.3 loot registries; do not edit.", "use super::bind::StrEnum;", "use crate::rows::RowRegistry;", ""]
    for family in BOOTSTRAPS:
        extra = ("Constant", "minecraft:constant") if family == "level" else None
        out += emit_kind_enum(family, all_regs[family], extra) + [""]
    for name, (ns, variants) in ENUMS.items():
        out += emit_enum(name, variants, ns=ns) + [""]
    out += ["#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]", "pub enum RegistryKind {"]
    out += [f"    {k}," for k in sorted(USED_REGISTRIES)]
    out += ["}", "impl RegistryKind {", "    pub const fn row_registry(self) -> Option<RowRegistry> {", "        match self {"]
    by_kind = {v[0]: v[1] for v in REGISTRY_KINDS.values()}
    out += [f"            Self::{k} => {by_kind[k]}," for k in sorted(USED_REGISTRIES)]
    out += ["        }", "    }", "}", ""]
    out += ["#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]", "pub enum OpaqueKind {"]
    out += [f"    {k}," for k in sorted(USED_OPAQUE)] + ["}", ""]
    out += ["#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]", "pub enum ArgSet {"]
    out += [f"    {pascal(k)}," for k in ARG_SETS]
    out += ["}", "impl ArgSet {", "    pub const fn members(self) -> &'static [ContextArg] {", "        match self {"]
    for k, members in ARG_SETS.items():
        variants = ", ".join(f"ContextArg::{pascal(m)}" for m in members)
        out.append(f"            Self::{pascal(k)} => &[{variants}],")
    out += ["        }", "    }", "}"]
    return "\n".join(out) + "\n"


def schema_fields(family, kind, fields):
    items = []
    for name, type_text, default in COMMON[family] + fields:
        ty = Type(type_text)
        items.append(f'        FieldSchema {{ name: "{name}", ty: {ty.ty}, presence: {default_schema(ty, default)} }},')
    return items


def body_fields(family, fields):
    out = []
    for name, type_text, default in fields:
        ty = Type(type_text)
        rust = f"Option<{ty.rust}>" if default == OPT else ty.rust
        out.append((rust_name(name if not name.startswith("*") else name[1:]), rust))
    return out


def decode_field(name, type_text, default):
    ty = Type(type_text)
    field = rust_name(name if not name.startswith("*") else name[1:])
    if ty.flat:
        return f"{field}: {ty.build('self', 'obj', 'p')}"
    path = f'&at(p, "{name}")'
    if default == R:
        return f'{field}: {ty.build("self", f"req(obj, {chr(34)}{name}{chr(34)}, p)?", path)}'
    inner = ty.build("self", "v", path)
    if default == OPT:
        return f'{field}: match opt(obj, "{name}") {{ Some(v) => Some({inner}), None => None }}'
    return f'{field}: match opt(obj, "{name}") {{ Some(v) => {inner}, None => {default_expr(ty, default)} }}'


def gen_schema(all_regs, components):
    out = ["//! Generated by tools/gen_loot_kinds.py from the vanilla 26.3 loot registries; do not edit.",
           "use super::access::HolderSetRef;", "use super::bind::{BindError, Binder, Obj, at, opt, req};",
           "use super::kinds::*;", "use super::tree::*;", "use crate::rows::{BlockRow, ItemRow};",
           "use serde_json::Value;", "use sunrise_core::identifier::Identifier;", ""]
    out += SCHEMA_TYPES.split("\n")
    for family, regs in all_regs.items():
        enum = ENUM_NAMES[family]
        fn = SCHEMA_FNS[family]
        table = TABLES[family]
        out += [f"pub const {fn.upper()}_COMMON: &[FieldSchema] = &[" ] + schema_fields(family, None, []) + ["];"]
        for kind, _ in regs:
            fields = table[kind]
            out += [f"static {fn.upper()}_{kind.upper()}: Schema = Schema {{ fields: &["] + schema_fields(family, kind, fields) + ["] };"]
        out += [f"impl KindSchema for {enum} {{", "    fn schema(self) -> &'static Schema {", "        match self {"]
        if family == "level":
            out += [f"            Self::Constant => &{fn.upper()}_CONSTANT,"]
        out += [f"            Self::{pascal(kind)} => &{fn.upper()}_{kind.upper()}," for kind, _ in regs]
        out += ["        }", "    }", "}", ""]
    out += ['static LEVEL_VALUE_CONSTANT: Schema = Schema { fields: &[FieldSchema { name: "value", ty: Ty::Float, presence: Presence::Required }] };', ""]
    out += ["pub const TABLE_SCHEMA: Schema = Schema { fields: &["]
    out += ['    FieldSchema { name: "type", ty: Ty::ParamSetName, presence: Presence::Lenient },',
            '    FieldSchema { name: "random_sequence", ty: Ty::Id, presence: Presence::Optional },',
            '    FieldSchema { name: "pools", ty: Ty::PoolList, presence: Presence::Default(DefaultValue::Empty) },',
            '    FieldSchema { name: "modifier", ty: Ty::Modifier, presence: Presence::Optional },', "] };"]
    out += ["pub const POOL_SCHEMA: Schema = Schema { fields: &["]
    out += ['    FieldSchema { name: "entries", ty: Ty::EntryList, presence: Presence::Required },',
            '    FieldSchema { name: "condition", ty: Ty::Condition, presence: Presence::Optional },',
            '    FieldSchema { name: "modifier", ty: Ty::Modifier, presence: Presence::Optional },',
            '    FieldSchema { name: "rolls", ty: Ty::IntProvider, presence: Presence::Required },',
            '    FieldSchema { name: "bonus_rolls", ty: Ty::FloatProvider, presence: Presence::Default(DefaultValue::ConstFloat(0.0)) },', "] };", ""]
    out += [f"pub const VALUE_EFFECT_COMPONENTS: [(&str, ValueEffectShape); {len(components)}] = ["]
    out += [f'    ("minecraft:{n}", ValueEffectShape::{s}),' for n, s in components] + ["];", ""]
    for name, (_, fields) in RECORDS.items():
        out += ["#[derive(Debug)]", f"pub struct {name} {{"]
        for rname, rust in body_fields("record", fields):
            out.append(f"    pub {rname}: {rust},")
        out += ["}", ""]
    for family, regs in all_regs.items():
        body = BODY_NAMES[family]
        enum = ENUM_NAMES[family]
        table = TABLES[family]
        out += ["#[derive(Debug)]", f"pub enum {body} {{"]
        if family == "level":
            out.append("    Constant { value: f32 },")
        for kind, _ in regs:
            fields = body_fields(family, table[kind])
            if fields:
                out.append(f"    {pascal(kind)} {{ " + ", ".join(f"{n}: {t}" for n, t in fields) + " },")
            else:
                out.append(f"    {pascal(kind)},")
        if family in ("function", "condition"):
            out.append(f"    Registered(Registered{'Function' if family == 'function' else 'Condition'}),")
        out += ["}", f"impl {body} {{", f"    pub fn kind(&self) -> Option<{enum}> {{", "        match self {"]
        if family == "level":
            out.append(f"            Self::Constant {{ .. }} => Some({enum}::Constant),")
        for kind, _ in regs:
            pat = f"Self::{pascal(kind)}" + (" { .. }" if body_fields(family, table[kind]) else "")
            out.append(f"            {pat} => Some({enum}::{pascal(kind)}),")
        if family in ("function", "condition"):
            out.append("            Self::Registered(_) => None,")
        out += ["        }", "    }", "}", ""]
    out += ["impl Binder<'_> {"]
    for family, regs in all_regs.items():
        body = BODY_NAMES[family]
        enum = ENUM_NAMES[family]
        table = TABLES[family]
        out += [f"    pub(super) fn bind_{family}_body(&mut self, kind: {enum}, obj: &Obj, p: &str) -> Result<{body}, BindError> {{", "        Ok(match kind {"]
        if family == "level":
            out.append(f"            {enum}::Constant => {body}::Constant {{ value: self.b_float(req(obj, \"value\", p)?, &at(p, \"value\"))? }},")
        for kind, _ in regs:
            fields = table[kind]
            variant = pascal(kind)
            if fields:
                decoded = ", ".join(decode_field(*f) for f in fields)
                out.append(f"            {enum}::{variant} => {body}::{variant} {{ {decoded} }},")
            else:
                out.append(f"            {enum}::{variant} => {body}::{variant},")
        out += ["        })", "    }", ""]
    for name, (_, fields) in RECORDS.items():
        out += [f"    pub(super) fn b_rec_{snake(name)}(&mut self, v: &Value, p: &str) -> Result<{name}, BindError> {{", "        let obj = self.b_obj(v, p)?;"]
        decoded = ", ".join(decode_field(*f) for f in fields)
        out += [f"        Ok({name} {{ {decoded} }})", "    }", ""]
    out += ["}"]
    return "\n".join(out) + "\n"


SCHEMA_TYPES = """pub trait KindSchema: Copy {
    fn schema(self) -> &'static Schema;
}
pub fn schema<K: KindSchema>(kind: K) -> &'static Schema {
    kind.schema()
}
#[derive(Debug)]
pub struct Schema {
    pub fields: &'static [FieldSchema],
}
#[derive(Debug)]
pub struct FieldSchema {
    pub name: &'static str,
    pub ty: Ty,
    pub presence: Presence,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Presence {
    Required,
    Optional,
    Lenient,
    Default(DefaultValue),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DefaultValue {
    Bool(bool),
    Int(i32),
    ConstInt(i32),
    ConstFloat(f32),
    Id(&'static str),
    Variant(&'static str),
    Empty,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueEffectShape {
    Conditional,
    Targeted,
    Direct,
}
#[derive(Debug)]
pub enum Ty {
    Bool,
    Byte,
    Int,
    IntRange { min: i32, max: i32 },
    Long,
    Float,
    FloatRange { min: f32, max: f32 },
    Str { max: Option<usize> },
    Id,
    Item,
    Block,
    Registry(RegistryKind),
    HolderSet(RegistryKind),
    IntProvider,
    FloatProvider,
    ColorProvider,
    IntProviderSet,
    FloatProviderSet,
    Condition,
    ConditionSet,
    Modifier,
    ModifierSet,
    TableSet,
    EntryList,
    PoolList,
    SlotSource,
    SlotSourceSet,
    LevelValue,
    ValueEffect,
    ParamSetName,
    ContextArg(ArgSet),
    Enum(&'static str),
    IntRangePredicate,
    FloatRangePredicate,
    NbtProvider,
    ScoreName,
    NbtPath,
    Opaque(OpaqueKind),
    List { elem: &'static Ty, max: usize, non_empty: bool },
    Map { key: &'static Ty, value: &'static Ty },
    StandAlone { elem: &'static Ty, max: usize },
    Record(&'static str),
    ListOp { max: usize },
    BonusFormula,
    Offsets,
    StoredNumber,
    BlockPredicate,
}
"""


def rustfmt(source):
    result = subprocess.run(["rustfmt", "--edition", "2024", "--emit", "stdout"], input=source, capture_output=True, text=True)
    if result.returncode != 0:
        sys.exit(f"gen_loot_kinds: rustfmt failed: {result.stderr}")
    text = result.stdout
    # rustfmt --emit stdout prefixes the file name on some versions; keep only the source
    return text.split("\n", 2)[2] if text.startswith("<stdin>") else text


def main():
    parser = argparse.ArgumentParser(description="Generate K-P1 loot kinds and schema from Minecraft 26.3 sources.")
    parser.add_argument("--client", type=Path, default=DEFAULT_CLIENT)
    parser.add_argument("--out", type=Path, default=OUT_DIR)
    parser.add_argument("--check", action="store_true", help="fail when the checked-in files differ")
    args = parser.parse_args()
    root = args.client
    all_regs = {}
    for family in BOOTSTRAPS:
        regs, folder = bootstrap(root, family)
        check_evidence(root, family, regs, folder)
        all_regs[family] = regs
    structure_evidence(root)
    components = value_effect_components(root)
    schema_src = gen_schema(all_regs, components)
    kinds_src = gen_kinds(all_regs)
    outputs = {"schema.rs": rustfmt(schema_src), "kinds.rs": rustfmt(kinds_src)}
    for name, text in outputs.items():
        path = args.out / name
        if args.check:
            if not path.is_file() or path.read_text() != text:
                sys.exit(f"gen_loot_kinds: {path} is stale; run tools/gen_loot_kinds.py")
        else:
            path.write_text(text)
    counts = ", ".join(f"{ENUM_NAMES[f]} {len(all_regs[f])}" for f in BOOTSTRAPS)
    print(f"gen_loot_kinds: {counts}, value-effect components {len(components)}")


if __name__ == "__main__":
    main()
