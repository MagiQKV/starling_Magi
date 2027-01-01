#!/usr/bin/env python3
"""Vanilla tag and id lists are read from data, not written as literals: a shrink-only ratchet."""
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
NAME = "hardcoded_data"
SCRIPT = "check_hardcoded_data"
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




SUFFIX = re.compile(r'ends_with\(\s*"_[a-z]+"\s*\)')
EQUIPMENT = re.compile(r'"entity/equipment/')
MATCHES = re.compile(r"\bmatches!\s*\(")


def matches_calls(code):
    for match in MATCHES.finditer(code):
        depth, i = 1, match.end()
        while i < len(code) and depth:
            depth += {"(": 1, ")": -1}.get(code[i], 0)
            i += 1
        yield match.start(), code[match.end():i]


def scan(manifest):
    table, hits = manifest[NAME], []
    pattern = re.escape(table["annotation"]) + r"\s*minecraft:\S"
    simple = [
        ("id-suffix", SUFFIX, "read the suffix from a vanilla tag"),
        ("equipment-literal", EQUIPMENT, "equipment asset ids come from data"),
    ]
    for source in scope_sources(manifest, table["scope"]):
        hits += source.regex_hits(simple, pattern)
        damage_allowed = any(path in source.rel for path in table["damage_kind_allow"])
        for start, body in matches_calls(source.code):
            line = source.line_of(start)
            if source.annotated(line, pattern):
                continue
            if body.count("Species::") >= table["species_arms"]:
                hits.append((source.rel, f"{source.rel}:{line}", "species-list", "a Species list is a tag: bind it or annotate // tag: minecraft:<tag>"))
            if "DamageKind::" in body and not damage_allowed:
                hits.append((source.rel, f"{source.rel}:{line}", "damage-kind-list", "a DamageKind list is a tag: bind it or annotate // tag: minecraft:<tag>"))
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
