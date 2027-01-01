#!/usr/bin/env python3
"""Every map and set is classed ORDER or LOOKUP and std hash collections are banned: a shrink-only ratchet."""
import argparse
import json
import os
import re
import sys
import tomllib
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "tools/ci/practices_manifest.toml"
NAME = "iteration_order"
SCRIPT = "check_iteration_order"
CHAR = re.compile(r"'(?:\\.[^']*|[^\\'])'")
CFG_TEST = re.compile(r"\s*#\[cfg\(test\)\]\s*$")


def strip_comment(line):
    i, in_string = 0, False
    while i < len(line):
        c = line[i]
        if in_string:
            if c == "\\":
                i += 2
                continue
            in_string = c != '"'
        elif c == '"':
            in_string = True
        elif c == "'":
            char = CHAR.match(line, i)
            if char:
                i = char.end()
                continue
        elif line.startswith("//", i):
            return line[:i]
        i += 1
    return line


def test_mask(code):
    mask = [False] * len(code)
    i = 0
    while i < len(code):
        if not CFG_TEST.match(code[i]):
            i += 1
            continue
        j, depth, opened = i, 0, False
        while j < len(code):
            mask[j] = True
            depth += code[j].count("{") - code[j].count("}")
            opened = opened or "{" in code[j]
            if (opened and depth <= 0) or (not opened and j > i and code[j].rstrip().endswith(";")):
                break
            j += 1
        i = j + 1
    return mask


class Source:
    def __init__(self, path):
        self.rel = path.relative_to(ROOT).as_posix()
        self.raw = path.read_text(encoding="utf-8", errors="replace").split("\n")
        stripped = [strip_comment(line) for line in self.raw]
        self.masked = test_mask(stripped)
        self.lines = ["" if gone else line for line, gone in zip(stripped, self.masked)]
        self.code = "\n".join(self.lines)

    def line_of(self, offset):
        return self.code.count("\n", 0, offset) + 1

    def annotated(self, line, pattern):
        found = re.compile(r"//\s*" + pattern)
        above = self.raw[line - 2].lstrip() if line >= 2 else ""
        return bool(found.search(self.raw[line - 1])) or (above.startswith("//") and bool(found.search(above)))

    def regex_hits(self, rules, pattern):
        for rule, regex, why in rules:
            for match in regex.finditer(self.code):
                line = self.line_of(match.start())
                if not pattern or not self.annotated(line, pattern):
                    yield (self.rel, f"{self.rel}:{line}", rule, why)


def load_manifest():
    return tomllib.loads(MANIFEST.read_text(encoding="utf-8"))


def scope_sources(manifest, scope_name):
    scope = manifest["scopes"][scope_name]
    skip = manifest["common"]["test_path_markers"] + scope["exclude"]
    for entry in scope["roots"]:
        base = ROOT / entry
        if not base.exists():
            raise SystemExit(f"{NAME}: manifest root missing: {entry}")
        if base.is_file():
            files = [base]
        else:
            files = []
            for folder, dirs, names in os.walk(base):
                dirs[:] = sorted(d for d in dirs if d != "target")
                files += [Path(folder) / n for n in sorted(names) if n.endswith(".rs")]
        for path in files:
            if not any(marker in "/" + path.relative_to(ROOT).as_posix() for marker in skip):
                yield Source(path)


def section(text, header):
    found = re.search(rf"^\[{re.escape(header)}\]\n(.*?)(?=^\[|\Z)", text, re.S | re.M)
    if not found:
        raise SystemExit(f"{NAME}: [{header}] missing in {MANIFEST.name}")
    return found


def seed(hits, table):
    counts, old = Counter(h[0] for h in hits), table.get("baseline", {})
    if table["seeded"]:
        raised = sorted(k for k, n in counts.items() if n > old.get(k, 0))
        if raised:
            print(f"{NAME}: refusing to raise a baseline: {', '.join(raised)}")
            return 1
    text = MANIFEST.read_text(encoding="utf-8")
    found = section(text, NAME)
    text = text[:found.start(1)] + found.group(1).replace("seeded = false", "seeded = true", 1) + text[found.end(1):]
    found = section(text, f"{NAME}.baseline")
    body = "".join(f"{json.dumps(key)} = {count}\n" for key, count in sorted(counts.items()))
    tail = "\n" if found.end(1) < len(text) else ""
    text = text[:found.start(1)] + body + tail + text[found.end(1):]
    tomllib.loads(text)
    MANIFEST.write_text(text, encoding="utf-8")
    print(f"{NAME}: baseline written for {len(counts)} entries ({sum(counts.values())} hits)")
    return 0


def check(scan, manifest, args):
    table = manifest[NAME]
    if args.seed:
        return seed(scan(manifest), table)
    if not table["seeded"]:
        print(f"{NAME}: baseline not seeded; run `python3 tools/ci/{SCRIPT}.py --seed` once at W5 start")
        return 1 if args.require_seeded else 0
    hits = scan(manifest)
    baseline, counts, failed = table["baseline"], Counter(h[0] for h in hits), False
    for key in sorted(set(counts) | set(baseline)):
        found, allowed = counts.get(key, 0), baseline.get(key, 0)
        if found > allowed:
            failed = True
            print(f"{key}: {found} hits, baseline {allowed}")
            for hit in hits:
                if hit[0] == key:
                    print(f"  {hit[1]}: [{hit[2]}] {hit[3]}")
        elif found < allowed:
            failed = True
            print(f"{key}: {found} hits, baseline {allowed}: lower it with --seed")
    print(f"{NAME}: {'FAIL' if failed else 'ok'} ({len(hits)} hits)")
    return 1 if failed else 0




USE_STATEMENT = re.compile(r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?use\s+([^;]*);")
USE_TOKEN = re.compile(r"::|[{},*]|[A-Za-z_]\w*")
ITERATORS = r"(?:iter|iter_mut|keys|values|values_mut|into_iter|into_keys|into_values|drain|retain)"
MARKER_ORDER = r"ORDER:\s*\S"
MARKER_LOOKUP = r"LOOKUP\b"
MARKER_FREE = r"ORDER-FREE:\s*\S"
RANK = {"order": 0, "unclassified": 1, "lookup": 2}


def type_pattern(names):
    return "|".join(names)


def parse_use_tree(tokens, pos, prefix):
    """One use tree from tokens[pos:] under prefix: ([(path, alias)] leaves, next position)."""
    path = list(prefix)
    while pos < len(tokens):
        token = tokens[pos]
        if token == "::":
            pos += 1
        elif token == "{":
            leaves, pos = [], pos + 1
            while pos < len(tokens) and tokens[pos] != "}":
                found, pos = parse_use_tree(tokens, pos, path)
                leaves += found
                if pos < len(tokens) and tokens[pos] == ",":
                    pos += 1
            return leaves, pos + 1
        elif token == "*":
            return [(path + ["*"], None)], pos + 1
        elif token == "as":
            return [(path, tokens[pos + 1] if pos + 1 < len(tokens) else None)], pos + 2
        elif token in (",", "}"):
            break
        else:
            path.append(token)
            pos += 1
    return [(path, None)], pos


def std_imports(source, std_types):
    """Local names bound to a std hash collection or a std::collections module, and the lines of every use statement."""
    types, modules, lines = set(), set(), set()
    for statement in USE_STATEMENT.finditer(source.code):
        lines.update(range(source.line_of(statement.start()), source.line_of(statement.end()) + 1))
        leaves, _ = parse_use_tree(USE_TOKEN.findall(statement.group(1)), 0, [])
        for path, alias in leaves:
            if path and path[-1] == "self":
                path = path[:-1]
            if path[:2] != ["std", "collections"]:
                continue
            leaf, local = path[-1], alias or path[-1]
            if leaf == "*":
                types.update(std_types)
            elif local == "_":
                continue
            elif leaf in std_types:
                types.add(local)
            elif leaf[0].islower():
                modules.add(local)
    return types, modules, lines


def declarations(source, any_type, use_lines):
    field = re.compile(rf"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:static\s+|const\s+)?(?:mut\s+)?([A-Za-z_]\w*)\s*:\s*(?!&)[^=;{{]*?\b({any_type})\b(?!\s*::)")
    typed = re.compile(rf"\blet\s+(?:mut\s+)?([a-z_]\w*)\s*:\s*(?!&)[^=;]*\b({any_type})\b")
    built = re.compile(rf"\blet\s+(?:mut\s+)?([a-z_]\w*)\b[^:=;]*=\s*[^;]*?\b({any_type})\b(?=\s*(?:::|<|\())")
    for number, text in enumerate(source.lines, 1):
        if number in use_lines or "fn " in text or "->" in text:
            continue
        found = field.match(text) or typed.search(text) or built.search(text)
        if found:
            yield number, found.group(1), found.group(2)


def scan_file(source, cfg):
    hits = []
    std, modules, use_lines = std_imports(source, cfg["std_types"])
    std_type = type_pattern(cfg["std_types"])
    qualified = re.compile(rf"(?<![\w:])(?:std::collections|{type_pattern(sorted(modules) or ['(?!)'])})::(?:\w+::)?(?:{std_type})\b")
    observed = re.compile(rf"^(?:{type_pattern(cfg['observed_types'])})$")
    lookup = re.compile(rf"^(?:{type_pattern(cfg['lookup_types'])})$")
    any_type = type_pattern(cfg["observed_types"] + cfg["lookup_types"])
    for number, text in enumerate(source.lines, 1):
        if number in use_lines:
            continue
        banned = any(re.search(rf"(?<![\w:]){t}\b", text) for t in std) or qualified.search(text)
        if banned:
            hits.append((source.rel, f"{source.rel}:{number}", "std-collection", "std hash collections are banned: use a Java port (ORDER) or Fx (LOOKUP)"))
    classes = {}
    for number, name, kind in declarations(source, any_type, use_lines):
        if source.annotated(number, MARKER_ORDER):
            marker = "order"
            if not observed.match(kind):
                hits.append((source.rel, f"{source.rel}:{number}", "class-mismatch", f"{name}: ORDER needs a vanilla-order port, not {kind}"))
        elif source.annotated(number, MARKER_LOOKUP):
            marker = "lookup"
            if not lookup.match(kind):
                hits.append((source.rel, f"{source.rel}:{number}", "class-mismatch", f"{name}: LOOKUP needs an Fx or BTree type, not {kind}"))
        else:
            marker = "unclassified"
            hits.append((source.rel, f"{source.rel}:{number}", "unclassified", f"{name}: mark the declaration // ORDER: <vanilla Class.field> or // LOOKUP"))
        classes[name] = max(marker, classes.get(name, marker), key=RANK.get)
    for name, marker in classes.items():
        if marker == "order":
            continue
        loop = re.compile(rf"\bfor\b[^\n{{]*\bin\b[^\n{{]*\b{re.escape(name)}\b")
        call = re.compile(rf"\b{re.escape(name)}\s*\.\s*{ITERATORS}\s*\(")
        for number, text in enumerate(source.lines, 1):
            if (loop.search(text) or call.search(text)) and not source.annotated(number, MARKER_FREE):
                hits.append((source.rel, f"{source.rel}:{number}", f"{marker}-iteration", f"{name} is iterated: ORDER it or add // ORDER-FREE: <why>"))
    return hits


def scan(manifest):
    hits = []
    for source in scope_sources(manifest, manifest[NAME]["scope"]):
        hits += scan_file(source, manifest["collections"])
    return hits


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", action="store_true", help="write the baseline: first seeding, or lower it")
    parser.add_argument("--require-seeded", action="store_true", help="fail while the baseline is not seeded")
    args = parser.parse_args(argv)
    manifest = load_manifest()
    return check(scan, manifest, args)


if __name__ == "__main__":
    sys.exit(main())
