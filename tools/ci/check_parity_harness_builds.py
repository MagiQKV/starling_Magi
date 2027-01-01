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

`harness_builds` reads, from a harness script alone, the Cargo commands it can run (tools/parity.py's prebuild table).
"""
import ast
import collections
import functools
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
UNKNOWN = "\0?"
BUILD_COMMANDS = {"build", "run", "test", "bench"}
TARGET_FLAGS = {"--example", "--examples", "--bin", "--bins"}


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
        """The list literal each name in scope was last assigned, by (line, column)."""
        found = {}
        for node in ast.walk(scope):
            if isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name) \
                    and isinstance(node.value, (ast.List, ast.Tuple)):
                found.setdefault(node.targets[0].id, []).append((node.lineno, node.col_offset, node.value))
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
                earlier = [item for item in held.get(command.id, ()) if (item[0], item[1]) <= (node.lineno, node.col_offset)]
                command = max(earlier, key=lambda item: (item[0], item[1]))[2] if earlier else None
            if not isinstance(command, (ast.List, ast.Tuple)) or not command.elts:
                continue
            words = {item.value for item in command.elts if isinstance(item, ast.Constant)}
            fixtures = isinstance(command.elts[0], ast.Call) and getattr(command.elts[0].func, "attr", "") == "parity_fixtures"
            if "--list" in words:
                continue
            if fixtures or ({"cargo", "test"} <= words and "--no-run" not in words):
                found.append((node.lineno, "run_logged() runs Rust tests without checking that they ran"))
    return sorted(found)


FUNCTIONS = (ast.FunctionDef, ast.AsyncFunctionDef)
END = (float("inf"), 0)
_SOURCES = {}
_MEMO = {}  # keyed by file stamps and call bindings: a process reads each tools file once


@functools.cache
def _lab():
    try:
        from tools import lab
    except ImportError:
        sys.path.insert(0, str(ROOT))
        from tools import lab
    return lab


def _known(value):
    return isinstance(value, str) and value != UNKNOWN


def _scope_nodes(root):
    """Every node of root's own scope: a module's code outside its functions, or all of a function."""
    queue = collections.deque(ast.iter_child_nodes(root))
    while queue:
        node = queue.popleft()
        yield node
        if not (isinstance(root, ast.Module) and isinstance(node, FUNCTIONS)):
            queue.extend(ast.iter_child_nodes(node))


def _end(node):
    return node.end_lineno, node.end_col_offset


def _assignments(root):
    """(end position, name, value node or None) for each name a scope binds, in source order."""
    entries = []
    for node in _scope_nodes(root):
        if isinstance(node, ast.Assign):
            for target in node.targets:
                if isinstance(target, ast.Name):
                    entries.append((_end(node), target.id, node.value))
                else:
                    entries += [(_end(node), name.id, None) for name in ast.walk(target) if isinstance(name, ast.Name)]
        elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
            entries.append((_end(node), node.target.id, node.value))
        elif isinstance(node, ast.AugAssign) and isinstance(node.target, ast.Name):
            previous = ast.Name(id=node.target.id, ctx=ast.Load(), lineno=node.lineno, col_offset=node.col_offset)
            added = ast.BinOp(left=previous, op=ast.Add(), right=node.value) if isinstance(node.op, ast.Add) else None
            entries.append((_end(node), node.target.id, added))
        elif isinstance(node, (ast.For, ast.comprehension)):
            entries += [(_end(name), name.id, None) for name in ast.walk(node.target) if isinstance(name, ast.Name)]
    return sorted(entries, key=lambda entry: entry[0])


def _latest(entries, name, position):
    return next((entry for entry in reversed(entries) if entry[1] == name and entry[0] <= position), None)


class _Source:
    """One parsed Python file: its functions, imports of other tools modules and assignments."""

    def __init__(self, path, root):
        self.path = path
        try:
            self.relative = path.resolve().relative_to(root.resolve()).as_posix()
        except ValueError:
            self.relative = path.as_posix()
        self.tree = ast.parse(path.read_text(encoding="utf-8"))
        self.module_names, self.function_names, self.profile_default = {}, {}, None
        called, loaded = {}, {}
        for node in ast.walk(self.tree):
            if isinstance(node, ast.Import):
                for name in node.names:
                    self.module_names[name.asname or name.name.split(".")[-1]] = name.name.split(".")[-1]
            elif isinstance(node, ast.ImportFrom):
                module = (node.module or "").split(".")[-1]
                for name in node.names:
                    if module in ("tools", ""):
                        self.module_names[name.asname or name.name] = name.name
                    else:
                        self.function_names[name.asname or name.name] = (module, name.name)
            elif isinstance(node, ast.Call):
                if isinstance(node.func, ast.Name):
                    called[node.func.id] = called.get(node.func.id, 0) + 1
                if getattr(node.func, "attr", "") == "add_argument" and node.args \
                        and isinstance(node.args[0], ast.Constant) and node.args[0].value == "--profile":
                    for keyword in node.keywords:
                        if keyword.arg == "default" and isinstance(keyword.value, ast.Constant):
                            self.profile_default = keyword.value.value
            elif isinstance(node, ast.Name) and isinstance(node.ctx, ast.Load):
                loaded[node.id] = loaded.get(node.id, 0) + 1
        self.defs, self.roots = {}, []
        stack = [(self.tree, False)]
        while stack:
            parent, in_class = stack.pop()
            for child in ast.iter_child_nodes(parent):
                if isinstance(child, FUNCTIONS):
                    if not in_class:
                        self.defs[child.name] = child
                    reached = not in_class and called.get(child.name, 0) and loaded[child.name] == called[child.name]
                    if not reached:
                        self.roots.append(child)
                else:
                    stack.append((child, in_class or isinstance(child, ast.ClassDef)))
        self.roots.sort(key=lambda function: function.lineno)
        self.module_assigns = _assignments(self.tree)
        self._function_assigns = {}

    def assigns(self, function):
        if function not in self._function_assigns:
            self._function_assigns[function] = _assignments(function)
        return self._function_assigns[function]


class _Index:
    """The tools modules a harness can reach, parsed once."""

    def __init__(self, root):
        self.root = root
        self.names = {path.stem for path in (root / "tools").glob("*.py")}

    def load(self, path):
        stat = path.stat()
        key = (str(path), stat.st_mtime_ns, stat.st_size)
        if key not in _SOURCES:
            _SOURCES[key] = _Source(path, self.root)
        return _SOURCES[key]

    def module(self, stem):
        return self.load(self.root / "tools" / f"{stem}.py")


class _Evaluator:
    """Reads the strings and lists a scope's expressions hold; whatever it cannot know is UNKNOWN."""

    def __init__(self, index, source, function, bound, active=None):
        self.index, self.source, self.function, self.bound = index, source, function, bound
        self.active = set() if active is None else active

    def entry(self, name, position):
        if self.function is not None:
            found = _latest(self.source.assigns(self.function), name, position)
            if found or name in self.bound:
                return (found, self) if found else None
            position = END
        found = _latest(self.source.module_assigns, name, position)
        return (found, _Evaluator(self.index, self.source, None, {}, self.active)) if found else None

    def lookup(self, name, position):
        found = self.entry(name, position)
        if found:
            (_, _, node), owner = found
            if node is None or id(node) in self.active:
                return UNKNOWN
            self.active.add(id(node))
            try:
                return owner.value(node)
            finally:
                self.active.discard(id(node))
        if self.function is not None and name in self.bound:
            return self.bound[name]
        return list(_lab().VANILLA_GAME) if name == "VANILLA_GAME" else UNKNOWN

    def items(self, elements):
        found = []
        for element in elements:
            if isinstance(element, ast.Starred):
                value = self.value(element.value)
                found += value if isinstance(value, list) else [UNKNOWN]
            else:
                value = self.value(element)
                found.append(value if _known(value) else UNKNOWN)
        return found

    def truth(self, node):
        value = self.value(node)
        return UNKNOWN if value == UNKNOWN else bool(value)

    def value(self, node):
        if isinstance(node, ast.Constant):
            return node.value if node.value is None or isinstance(node.value, str) else UNKNOWN
        if isinstance(node, ast.Name):
            return self.lookup(node.id, (node.lineno, node.col_offset))
        if isinstance(node, ast.Attribute):
            if node.attr == "VANILLA_GAME":
                return list(_lab().VANILLA_GAME)
            return self.source.profile_default or UNKNOWN if node.attr == "profile" else UNKNOWN
        if isinstance(node, (ast.List, ast.Tuple)):
            return self.items(node.elts)
        if isinstance(node, ast.Dict):
            keys = [self.value(key) if key is not None else UNKNOWN for key in node.keys]
            return dict(zip(keys, map(self.value, node.values))) if all(map(_known, keys)) else UNKNOWN
        if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Add):
            left, right = self.value(node.left), self.value(node.right)
            same = (_known(left) and _known(right)) or (isinstance(left, list) and isinstance(right, list))
            return left + right if same else UNKNOWN
        if isinstance(node, ast.IfExp):
            test = self.truth(node.test)
            if test != UNKNOWN:
                return self.value(node.body if test else node.orelse)
            body, orelse = self.value(node.body), self.value(node.orelse)
            if isinstance(body, list) and isinstance(orelse, list):  # a wrapper in front of cargo builds the same
                short, long = sorted((body, orelse), key=len)
                if short and long[len(long) - len(short):] == short:
                    return short
            return UNKNOWN
        if isinstance(node, ast.UnaryOp) and isinstance(node.op, ast.Not):
            test = self.truth(node.operand)
            return UNKNOWN if test == UNKNOWN else not test
        if isinstance(node, ast.Compare) and len(node.ops) == 1 and isinstance(node.ops[0], (ast.Eq, ast.NotEq)):
            left, right = self.value(node.left), self.value(node.comparators[0])
            if UNKNOWN in (left, right) or not all(isinstance(side, (str, type(None))) for side in (left, right)):
                return UNKNOWN
            return (left == right) == isinstance(node.ops[0], ast.Eq)
        if isinstance(node, ast.JoinedStr):
            parts = [self.value(part.value) if isinstance(part, ast.FormattedValue) else part.value
                     for part in node.values]
            return "".join(parts) if all(map(_known, parts)) else UNKNOWN
        if isinstance(node, ast.Call):
            return self.call(node)
        return UNKNOWN

    def call(self, node):
        func = node.func
        name = func.attr if isinstance(func, ast.Attribute) else getattr(func, "id", "")
        if name == "extras_game":
            return _lab().extras_game()
        if name == "str" and isinstance(func, ast.Name) and len(node.args) == 1:
            argument = self.value(node.args[0])
            return argument if _known(argument) else UNKNOWN
        if not isinstance(func, ast.Attribute):
            return UNKNOWN
        receiver = self.value(func.value)
        arguments = [self.value(argument) for argument in node.args]
        if name in ("removeprefix", "removesuffix") and _known(receiver) and len(arguments) == 1 and _known(arguments[0]):
            return getattr(receiver, name)(arguments[0])
        if name == "get" and isinstance(receiver, dict) and arguments and _known(arguments[0]):
            return receiver.get(arguments[0], arguments[1] if len(arguments) > 1 else None)
        return UNKNOWN

    def script(self, node):
        """The tools module a script path expression names (a literal, `Path(__file__).with_name(..)`, a variable)."""
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            match = re.search(r"(\w+)\.py$", node.value)
            return match.group(1) if match else None
        if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Div):
            return self.script(node.right)
        if isinstance(node, ast.Name):
            found = self.entry(node.id, (node.lineno, node.col_offset))
            if found and found[0][2] is not None and id(found[0][2]) not in self.active:
                self.active.add(id(found[0][2]))
                try:
                    return found[1].script(found[0][2])
                finally:
                    self.active.discard(id(found[0][2]))
            return None
        if isinstance(node, ast.Call):
            func = node.func
            if getattr(func, "attr", "") == "with_name" and node.args:
                return self.script(node.args[0])
            if node.args and getattr(func, "id", getattr(func, "attr", "")) in ("str", "Path", "fspath"):
                return self.script(node.args[0])
            if isinstance(func, ast.Attribute) and func.attr in ("resolve", "absolute"):
                return self.script(func.value)
        return None


def _target(index, source, call):
    func = call.func
    stem = name = None
    if isinstance(func, ast.Name):
        if func.id in source.function_names:
            stem, name = source.function_names[func.id]
        elif func.id in source.defs:
            return source, func.id
    elif isinstance(func, ast.Attribute):
        base, name = func.value, func.attr
        if isinstance(base, ast.Name):
            stem = source.module_names.get(base.id)
        elif isinstance(base, ast.Attribute):
            stem = base.attr
    if stem in index.names:
        target = index.module(stem)
        if name in target.defs:
            return target, name
    return None


def _bind(evaluator, owner, function, call):
    """The values a call gives function's parameters, with the function's own defaults for the rest."""
    parameters = function.args
    names = [argument.arg for argument in (*parameters.posonlyargs, *parameters.args)]
    defaults = _Evaluator(evaluator.index, owner, None, {})
    bound = dict(zip(names[len(names) - len(parameters.defaults):], map(defaults.value, parameters.defaults)))
    bound |= {argument.arg: defaults.value(default)
              for argument, default in zip(parameters.kwonlyargs, parameters.kw_defaults) if default is not None}
    for name, argument in zip(names, call.args):
        if isinstance(argument, ast.Starred):
            break
        bound[name] = evaluator.value(argument)
    bound |= {keyword.arg: evaluator.value(keyword.value) for keyword in call.keywords if keyword.arg}
    return bound


def _scan(index, source, function, bound, found):
    evaluator = _Evaluator(index, source, function, bound)
    nodes = sorted(_scope_nodes(function or source.tree), key=lambda node: (getattr(node, "lineno", 0), getattr(node, "col_offset", 0)))
    spread = {node.value.id for node in nodes if isinstance(node, ast.Starred) and isinstance(node.value, ast.Name)}
    fragments = {id(node.value) for node in nodes if isinstance(node, ast.Assign) and len(node.targets) == 1
                 and isinstance(node.targets[0], ast.Name) and node.targets[0].id in spread}
    for node in nodes:
        if id(node) in fragments:
            continue
        if isinstance(node, (ast.List, ast.Tuple)) and node.elts:
            argv = evaluator.items(node.elts)
            if argv[:1] == ["cargo"]:
                found.append((f"{source.relative}:{node.lineno}", tuple(argv)))
            elif isinstance(node.elts[0], ast.Attribute) and node.elts[0].attr == "executable" and len(node.elts) > 1:
                child = evaluator.script(node.elts[1])
                if child in index.names:
                    found += _commands(index, index.module(child), None, {})
        elif isinstance(node, ast.Call):
            target = _target(index, source, node)
            if target:
                found += _commands(index, target[0], target[1], _bind(evaluator, target[0], target[0].defs[target[1]], node))


def _commands(index, source, entry, bound):
    """(where, argv) of every Cargo command source's module, or its function `entry` with these arguments, can run."""
    key = (str(source.path), entry, tuple(sorted((name, repr(value)) for name, value in bound.items())))
    if key in _MEMO:
        return _MEMO[key]
    _MEMO[key] = ()
    found = []
    if entry is None:
        _scan(index, source, None, {}, found)
        for function in source.roots:
            _scan(index, source, function, {}, found)
    else:
        _scan(index, source, source.defs[entry], bound, found)
    _MEMO[key] = result = tuple(dict.fromkeys(found))
    return result


def harness_builds(script, root=ROOT):
    """(builds, unresolved): the Cargo command lines (cut at `--`) a harness script can run, read from its source and
    the tools modules it calls, and `path:line` of each build or run command that cannot be read statically."""
    root = Path(root)
    path = Path(script)
    index = _Index(root)
    source = index.load(path if path.is_absolute() else root / path)
    builds, unresolved = [], []
    for where, argv in _commands(index, source, None, {}):
        cut = list(argv[:argv.index("--")] if "--" in argv else argv)
        for position in reversed(range(len(cut) - 1)):
            if cut[position] in ("-j", "--jobs") and cut[position + 1] == UNKNOWN:  # job count builds nothing else
                del cut[position:position + 2]
        if len(cut) < 2 or (cut[1] != UNKNOWN and cut[1] not in BUILD_COMMANDS):
            continue
        if UNKNOWN not in cut:
            if cut not in builds:
                builds.append(cut)
        elif cut[1] in ("build", "run", UNKNOWN) or TARGET_FLAGS & set(cut):
            if where not in unresolved:
                unresolved.append(where)
    return builds, sorted(unresolved, key=lambda where: (where.rpartition(":")[0], int(where.rpartition(":")[2])))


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
