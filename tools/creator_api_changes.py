#!/usr/bin/env python3
"""Writes docs/creators/api-changes.md: for each Starling update that moved the Sunrise base, the mod API
changes it brought, read from Sunrise's own change records (crates/sunrise-mod-vocab/changes/), with what
each one became and how to update a mod for it.

Run it from the repository root, with the Sunrise commits named in UPDATES fetched:

    python -X utf8 tools/creator_api_changes.py

It writes docs/creators/api-changes.md (the index) and one page per update in docs/creators/api-changes/.
When an update moves the Sunrise base again, add a line at the top of UPDATES and run it again.
"""

import os
import re
import subprocess
import sys
import tomllib

CHANGES = "crates/sunrise-mod-vocab/changes/"
RECORDS = "https://github.com/starling-client/starling/blob/{rev}/" + CHANGES + "{name}"

# (heading, page name, Sunrise base before the update, Sunrise base after it), newest first.
UPDATES = [
    ("Next Preview (Sunrise sync 3)", "sunrise-sync-3", "ed6772e2118", "40574922ba3"),
    ("Preview 2026.11.28 and later (Sunrise sync 2)", "sunrise-sync-2", "46c00106def", "ed6772e2118"),
]

# A record whose step says nothing has to change (an addition, or a fix that keeps every signature).
NOTHING = re.compile(
    r"^\s*(nothing\b|none\b|no (change|migration|action|code change)s?\b)"
    r"|no (existing )?(mod|caller|mod code|existing mod code|existing code)s? (code )?(needs?|has|have) to change"
    r"|(existing )?(mods?|callers?|code) (need|needs|has|have) no change"
    r"|^\s*additive\b",
    re.I,
)


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True, encoding="utf-8").stdout


def first_sentence(text, limit=260):
    text = " ".join(text.split())
    m = re.match(r"(.+?[.!?])(\s|$)", text)
    s = m.group(1) if m else text
    return s if len(s) <= limit else s[: limit - 1].rstrip() + "…"


def flat(text):
    return re.sub(r"^[-*]\s+", "", " ".join(str(text).split()))


def read_toml(text):
    d = tomllib.loads(text)
    ids = d.get("ids") or []
    return {"ids": [str(i) for i in ids], "why": flat(d.get("why", "")), "migrate": flat(d.get("migrate", ""))}


def read_md(text):
    lines = text.splitlines()
    title = next((l[2:].strip() for l in lines if l.startswith("# ")), "")
    ids = re.findall(r"`([^`]+)`", title)
    # The first paragraph after the title says what changed; a "Migration"/"Upgrade" section, if any, says what to do.
    body, migrate, section = [], [], None
    for l in lines:
        if l.startswith("# "):
            continue
        if l.startswith("#"):
            section = l.lstrip("#").strip().lower()
            continue
        if section and re.search(r"migrat|upgrad|what to do|how to", section):
            migrate.append(l)
        elif section is None:
            body.append(l)
    why = flat(" ".join(body)) or title
    return {"ids": ids or [title], "why": why, "migrate": flat(" ".join(migrate))}


def records(base, head):
    out = git("diff", "--name-status", "--diff-filter=AM", base, head, "--", CHANGES)
    for line in out.splitlines():
        status, path = line.split("\t", 1)
        text = git("show", f"{head}:{path}")
        name = path.rsplit("/", 1)[1]
        r = read_toml(text) if name.endswith(".toml") else read_md(text)
        r.update(name=name, status=status)
        yield r


def kind(r):
    first = r["ids"][0] if r["ids"] else ""
    return first.split(":", 1)[0] if ":" in first else "other"


def sentences(text, n, limit):
    parts = re.findall(r".+?[.!?](?=\s|$)|.+$", " ".join(text.split()))
    s = " ".join(p.strip() for p in parts[:n])
    return s if len(s) <= limit else s[: limit - 1].rstrip() + "…"


def entry(r, head):
    ids = ", ".join(f"`{i}`" for i in r["ids"][:4]) + (f" and {len(r['ids']) - 4} more" if len(r["ids"]) > 4 else "")
    updated = " (record updated)" if r["status"] == "M" else ""
    link = RECORDS.format(rev=head, name=r["name"])
    migrate = sentences(r["migrate"], 2, 320) if r["migrate"] else "See the record."
    return f"- {ids}{updated}: **{migrate}** Why: {first_sentence(r['why'], 200)} ([record]({link}))"


HEADER = "<!-- Written by tools/creator_api_changes.py from {src}. Don't edit by hand. -->\n"


def page(heading, base, head):
    rs = sorted(records(base, head), key=lambda r: (kind(r), r["ids"][0] if r["ids"] else ""))
    act = [r for r in rs if not NOTHING.search(r["migrate"])]
    add = [r for r in rs if NOTHING.search(r["migrate"])]
    out = [HEADER.format(src=CHANGES), f"# Mod API changes: {heading}", ""]
    out += [
        f"Sunrise `{base}` → `{head}`: {len(rs)} change records, {len(act)} that may need a change in a mod and"
        f" {len(add)} additions that need none. How to read this page: [api-changes.md](../api-changes.md).",
        "",
    ]
    if act:
        out += ["## May need a change in your mod", ""] + [entry(r, head) for r in act] + [""]
    if add:
        out += ["## Additions (nothing to change)", ""] + [entry(r, head) for r in add] + [""]
    return "\n".join(out), len(rs), len(act)


def index(rows):
    out = [HEADER.format(src=CHANGES), "# Mod API changes by update", ""]
    out += [
        "What each Starling update changed in the mod API it builds on (Sunrise's), and how to update a mod for",
        "it. Each update has a page with one line per Sunrise change record: the names it touches, **what to do**,",
        "and why it changed.",
        "",
        "## Updating a mod for a new update",
        "",
        "1. Open the update's page below and search it (`Ctrl+F`) for every hook, event, type and handle your mod",
        "   uses. Names are written as `kind:Name`, for example `hook:...`, `event:...`, `type:...`,",
        "   `handle:Type::method`.",
        "2. Lines under **May need a change in your mod** say what to do in bold. Do it, or read the linked record",
        "   when the line says so.",
        "3. Native mods (with Rust code) are rebuilt against the SDK of the update they run on, even when nothing",
        "   they use changed: `cargo sunrise-mod build`, or Compile in the app (see",
        "   [`starling-native-mods.md`](../starling-native-mods.md)). Content-only mods (data and assets) only change",
        "   when a line names something they use.",
        "4. Test it in the new Preview and say in your post in #p-mods which update it was built for.",
        "",
        "## Updates",
        "",
    ]
    for heading, slug, base, head, n, a in rows:
        out.append(f"- [{heading}](api-changes/{slug}.md): Sunrise `{base}` → `{head}`, {n} records, {a} that may need a change.")
    out += [
        "",
        "## Earlier",
        "",
        "The Previews of 23 Nov 2026 were the first on Sunrise (base `46c00106def`). Mods made for Horizon's API",
        "move to Sunrise's as [`starling-native-mods.md`](../starling-native-mods.md) says. Every record, older ones",
        f"included, is in [`{CHANGES}`](../../{CHANGES}).",
        "",
    ]
    return "\n".join(out)


def write(path, text):
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else "docs/creators"
    os.makedirs(f"{out}/api-changes", exist_ok=True)
    rows = []
    for heading, slug, base, head in UPDATES:
        text, n, a = page(heading, base, head)
        write(f"{out}/api-changes/{slug}.md", text)
        rows.append((heading, slug, base, head, n, a))
    write(f"{out}/api-changes.md", index(rows))


if __name__ == "__main__":
    main()
