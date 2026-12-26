#!/usr/bin/env python3
"""verify-static's guard of the parity runner's memory (#4896): no parity harness builds the sunrise-client lib test.

Its one rustc outgrew the 16 GiB parity runner, so a harness runs a sunrise-client fixture from
`lab.parity_fixtures()` (crates/sunrise-parity-fixtures) instead. Fails naming file:line of every
`tools/test_*_parity.py` that has:
- a list or tuple of strings naming `sunrise-client` together with `cargo` and `test`, or with `--lib`, whatever its
  other flags and their order (a command line for Cargo);
- a call of a helper whose name contains `test_binary` with `sunrise-client` as an argument, positional or keyword;
- a list or tuple of data (no `cargo` in it) naming `sunrise-client`, in a harness that passes a helper whose name
  contains `test_binary` any argument it doesn't spell out (`for package in (...): lib_test_binary(build, package)`).

It also fails a harness that runs Rust tests (`cargo test`, or `lab.parity_fixtures()`, not a `--list`) through
`oracle_harness.run_logged`, which checks no test: such a run goes through `oracle_harness.run_tests` (see
`unchecked_test_runs` for the forms it reads).
"""
import ast
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def offenders_in(source):
    """(line, what) for every place in the harness `source` that builds the sunrise-client lib test."""
    found = []
    tree = ast.parse(source)
    def arguments(call):
        return [*call.args, *(keyword.value for keyword in call.keywords)]

    def helper(node):
        return isinstance(node, ast.Call) and "test_binary" in getattr(node.func, "id", getattr(node.func, "attr", ""))
    indirect = any(helper(node) and not all(isinstance(arg, ast.Constant) for arg in arguments(node))
                   for node in ast.walk(tree))
    for node in ast.walk(tree):
        if isinstance(node, (ast.List, ast.Tuple)):
            words = {item.value for item in node.elts if isinstance(item, ast.Constant)}
            if "sunrise-client" in words and ({"cargo", "test"} <= words or "--lib" in words):
                found.append((node.lineno, "a Cargo command builds the sunrise-client lib test"))
            elif "sunrise-client" in words and "cargo" not in words and indirect:
                found.append((node.lineno, "a test-binary helper is given sunrise-client from this list"))
        elif helper(node):
            name = getattr(node.func, "id", getattr(node.func, "attr", ""))
            if any(isinstance(arg, ast.Constant) and arg.value == "sunrise-client" for arg in arguments(node)):
                found.append((node.lineno, f"{name}() builds the sunrise-client lib test"))
    return sorted(found)


def unchecked_test_runs(source):
    """(line, what) for every Rust test run (not a listing) the harness `source` gives oracle_harness.run_logged:
    called through the module under any name (`h.run_logged`, `tools.oracle_harness.run_logged`) or imported from it
    (`from tools.oracle_harness import run_logged`), with the command written in the call or held in a variable
    assigned a list literal in the same function. A command built otherwise (added up, returned by a helper, passed
    in from elsewhere) is out of this check's reach."""
    tree = ast.parse(source)
    modules, functions = set(), set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            modules |= {name.asname or name.name for name in node.names if name.name.endswith("oracle_harness")}
        elif isinstance(node, ast.ImportFrom):
            if (node.module or "").endswith("oracle_harness"):
                functions |= {name.asname or name.name for name in node.names if name.name == "run_logged"}
            modules |= {name.asname or name.name for name in node.names if name.name == "oracle_harness"}

    def dotted(node):
        if isinstance(node, ast.Name):
            return node.id
        if isinstance(node, ast.Attribute) and (base := dotted(node.value)):
            return f"{base}.{node.attr}"
        return None

    def unchecked(call):
        name = dotted(call.func)
        if name is None:
            return False
        if isinstance(call.func, ast.Name):
            return name in functions
        return call.func.attr == "run_logged" and name.rsplit(".", 1)[0] in modules

    def commands(scope):
        """The list literal each name in scope was last assigned, by line."""
        found = {}
        for node in ast.walk(scope):
            if isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name) \
                    and isinstance(node.value, (ast.List, ast.Tuple)):
                found.setdefault(node.targets[0].id, []).append((node.lineno, node.value))
        return found

    found = []
    scopes = [tree, *(node for node in ast.walk(tree) if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)))]
    seen = set()
    for scope in reversed(scopes):  # a function's own assignments before the module's
        held = commands(scope)
        for node in ast.walk(scope):
            if not (isinstance(node, ast.Call) and node.args and unchecked(node)) or id(node) in seen:
                continue
            seen.add(id(node))
            command = node.args[0]
            if isinstance(command, ast.Name):
                earlier = [value for line, value in held.get(command.id, ()) if line <= node.lineno]
                command = earlier[-1] if earlier else None
            if not isinstance(command, (ast.List, ast.Tuple)) or not command.elts:
                continue
            words = {item.value for item in command.elts if isinstance(item, ast.Constant)}
            fixtures = isinstance(command.elts[0], ast.Call) and getattr(command.elts[0].func, "attr", "") == "parity_fixtures"
            if "--list" in words:
                continue
            if fixtures or ({"cargo", "test"} <= words and "--no-run" not in words):
                found.append((node.lineno, "run_logged() runs Rust tests without checking that they ran"))
    return sorted(found)


def main(root=ROOT):
    failed = False
    for path in sorted((root / "tools").glob("test_*_parity.py")):
        source = path.read_text(encoding="utf-8")
        relative = path.relative_to(root).as_posix()
        for line, what in offenders_in(source):
            failed = True
            print(f"{relative}:{line}: {what}; run a fixture from lab.parity_fixtures() instead (#4896)")
        for line, what in unchecked_test_runs(source):
            failed = True
            print(f"{relative}:{line}: {what}; use oracle_harness.run_tests")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
