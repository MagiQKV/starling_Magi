"""Discover recursive public vocabulary types, including indirect cycles.

Uses the shared Rust lexer so comments, strings and test-only
items cannot introduce phantom types. Run directly to print the inventory.
"""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools.rust_tokens import code_tokens



def recursive_types(root=ROOT / "crates/sunrise-mod-vocab/src", extra_paths=()):
    declarations = {}
    public = set()
    external_json = set()
    for path in sorted([*Path(root).rglob("*.rs"), *extra_paths]):
        ts = [value for value, _ in code_tokens(path.read_text())]
        # Handwritten external JSON codecs are recursive even though their
        # declarations live in a dependency, not the public vocabulary source.
        external_json.update("serde_json::" + name for name in re.findall(
            r"impl (?:crate : : wire : : )?Wire for serde_json : : (\w+)", " ".join(ts)))
        for i, kind in enumerate(ts[:-2]):
            exported = i > 0 and ts[i - 1] == "pub"
            # A private wrapper can close a cycle without becoming a public entry.
            if kind not in ("struct", "enum") and not (kind == "type" and exported):
                continue
            name = ts[i + 1]
            # A macro metavariable (`$name`) declares no type of its own.
            if name == "$":
                continue
            if exported:
                public.add(name)
            j = i + 2
            angle = 0
            while j < len(ts):
                if not angle and ts[j] in ("{", "(", ";", "="):
                    break
                angle += (ts[j] == "<") - (ts[j] == ">")
                j += 1
            if j == len(ts) or ts[j] == ";":
                continue
            start = j
            if ts[j] == "=":
                while j < len(ts) and ts[j] != ";":
                    j += 1
            else:
                closing = "}" if ts[j] == "{" else ")"
                opening = ts[j]
                depth = 1
                j += 1
                while j < len(ts) and depth:
                    depth += (ts[j] == opening) - (ts[j] == closing)
                    j += 1
            parts = ts[start:j]
            # Variant names and named-field labels are not type references.
            excluded = set()
            depth = 0
            for k, token in enumerate(parts):
                if token == "{" or token == "(":
                    depth += 1
                elif token == "}" or token == ")":
                    depth -= 1
                elif kind == "enum" and depth == 1 and (k == 1 or parts[k - 1] == ","):
                    excluded.add(k)
                if k + 1 < len(parts) and parts[k + 1] == ":" and (k + 2 == len(parts) or parts[k + 2] != ":"):
                    excluded.add(k)
                # External qualified types with coincidentally identical names.
                if k >= 3 and parts[k - 2:k] == [":", ":"] and parts[k - 3] in ("runtime", "std", "sunrise_mod_runtime"):
                    excluded.add(k)
            body = {v for k, v in enumerate(parts) if k not in excluded}
            if "Self" in body:
                body.add(name)
            declarations.setdefault(name, set()).update(body)
    graph = {name: refs & declarations.keys() for name, refs in declarations.items()}
    result = []
    for name in sorted(public & graph.keys()):
        pending, seen = list(graph[name]), set()
        while pending:
            current = pending.pop()
            if current == name:
                result.append(name)
                break
            if current not in seen:
                seen.add(current)
                pending.extend(graph[current])
    return sorted(set(result) | external_json)


if __name__ == "__main__":
    print("\n".join(recursive_types(extra_paths=[ROOT / "crates/sunrise-core/src/nbt.rs"])))
