"""Shared plumbing for single-oracle differential harnesses.

A harness supplies a Java oracle (compiled against the pinned client jar and its
libraries), a Rust example probe, and a text input; both programs write one
result line per input line and the outputs must be byte-identical."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, test_rust_parity as base, test_model_baking_parity as baking
from tools.integration_env import run_game


class NothingRan(AssertionError):
    """A Rust side that ran no test, or not every test it names, or didn't write what it was meant to: a harness
    that compares nothing must fail, never pass (a filter cargo matches to no test still exits 0)."""


# libtest's report, read by block: `running N tests` opens a suite and `test result: ...` closes it, and a test
# process a test starts (run_fresh_cases) prints its own suite inside the open one, between `---- <name>: <case> child
# output ----` and `... child output end ----` (a child killed mid-report leaves its suite open: the end line closes
# it). In a suite, a test ends with a whole line `test <path> ... ok` (FAILED, `ignored[, reason]`, `bench: ...`);
# with one test thread libtest writes `test <path> ... ` when the test starts and the outcome alone on a line after
# the test's own output (`--nocapture`), the last such line before the next test or the summary. Anything else,
# inside a suite or out of one, is no test's outcome; colour codes are dropped first.
_ANSI = re.compile(r'\x1b\[[0-9;?]*[A-Za-z]')
_SUITE = re.compile(r'running (\d+) tests?')
_OUTCOME = r'(ok|FAILED|ignored(?:, .*)?)'
_ENDED = re.compile(rf'test (\S+) \.\.\. {_OUTCOME}')
_BENCH = re.compile(r'test (\S+) \.\.\. bench: .*')
_STARTED = re.compile(r'test (\S+) \.\.\.(?: .*)?')
_BARE = re.compile(_OUTCOME)
_SUMMARY = re.compile(r'test result: (ok|FAILED)\. (\d+) passed; (\d+) failed\b.*')
_CHILD = re.compile(r'---- .+ child output ----')
_CHILD_END = re.compile(r'---- .+ child output end ----')
# libtest's options that take a value: what follows them is no filter.
_VALUED = {'--skip', '--test-threads', '--format', '--color', '--logfile', '-Z', '--shuffle-seed', '--report-time'}
# `cargo test`'s own options that take a value (its one positional argument, before `--`, is a test filter).
_CARGO_VALUED = {'-p', '--package', '--features', '-F', '--profile', '--target-dir', '--manifest-path', '-j', '--jobs',
                 '--message-format', '--bin', '--test', '--example', '--bench', '--exclude', '--config', '-Z',
                 '--target', '--color'}


def is_cargo(command):
    return Path(str(command[0])).stem == 'cargo'


def test_filters(command):
    """The test filters `command` passes to libtest, and whether it asks for exact names."""
    args = [str(c) for c in command[1:]]
    filters, skip = [], False
    if is_cargo(command):
        cut = args.index('--') if '--' in args else len(args)
        for arg in args[1:cut]:
            if skip:
                skip = False
            elif arg in _CARGO_VALUED:
                skip = True
            elif not arg.startswith('-'):
                filters.append(arg)
        args = args[cut + 1:]
    for arg in args:
        if skip:
            skip = False
        elif arg in _VALUED:
            skip = True
        elif not arg.startswith('-'):
            filters.append(arg)
    return filters, '--exact' in args


def test_results(log_text):
    """The command's own suites in `log_text`, not those of test processes nested in them: the outcome of each test
    they ran (ok, FAILED, ignored or bench) and their summaries, as (status, passed, failed, tests reported ok)."""
    results, summaries, open_suites, children = {}, [], [], []

    def finish(suite):
        if suite['pending']:
            name, outcome = suite['pending']
            suite['results'][name] = outcome or 'unfinished'
            suite['pending'] = None
    for line in log_text.splitlines():
        line = _ANSI.sub('', line).rstrip()
        if _CHILD_END.fullmatch(line):
            if children:
                del open_suites[children.pop():]
        elif _CHILD.fullmatch(line):
            children.append(len(open_suites))
        elif _SUITE.fullmatch(line):
            open_suites.append({'results': {}, 'pending': None})
        elif not open_suites:
            continue
        elif match := _SUMMARY.fullmatch(line):
            suite = open_suites.pop()
            finish(suite)
            if not open_suites:
                results.update(suite['results'])
                reported = sum(outcome == 'ok' for outcome in suite['results'].values())
                summaries.append((match[1], int(match[2]), int(match[3]), reported))
        elif match := _ENDED.fullmatch(line):
            suite = open_suites[-1]
            finish(suite)
            suite['results'][match[1]] = match[2].split(',')[0]
        elif match := _BENCH.fullmatch(line):
            suite = open_suites[-1]
            finish(suite)
            suite['results'][match[1]] = 'bench'
        elif match := _STARTED.fullmatch(line):
            suite = open_suites[-1]
            finish(suite)
            suite['pending'] = (match[1], None)
        elif open_suites[-1]['pending'] and (match := _BARE.fullmatch(line)):
            open_suites[-1]['pending'] = (open_suites[-1]['pending'][0], match[1].split(',')[0])
    return results, summaries


def require_tests_ran(command, log_text):
    """Raise NothingRan unless the Rust tests `command` names all passed (`test_results`): every suite of the command
    completed ok and together they passed at least one test, and each filter names a test that passed (with
    `--exact` by its whole name, and the suites passed at least as many tests as it names)."""
    shown = ' '.join(str(c) for c in command)
    results, summaries = test_results(log_text)
    if not summaries:
        raise NothingRan(f'{shown}: no test suite completed')
    if any(status != 'ok' for status, _, _, _ in summaries):
        raise NothingRan(f'{shown}: a test suite failed')
    # More tests reported ok than the summary passed: a test's own output (`--nocapture`) printed a report line.
    if any(reported > passed for _, passed, _, reported in summaries):
        raise NothingRan(f'{shown}: a suite reports more tests ok than its summary passed')
    passed = sum(count for _, count, _, _ in summaries)
    if passed == 0:
        raise NothingRan(f'{shown}: no Rust test ran (the filter matches no test in what it runs)')
    passed_tests = {test for test, outcome in results.items() if outcome == 'ok'}
    filters, exact = test_filters(command)
    missing = [f for f in filters if (f not in passed_tests if exact else not any(f in test for test in passed_tests))]
    if missing:
        raise NothingRan(f'{shown}: these filters ran no test that passed: {", ".join(missing)}')
    if exact and passed < len(set(filters)):
        raise NothingRan(f'{shown}: the suites passed {passed} tests of the {len(set(filters))} it names')


def run_logged(command, build, name, timeout=900, outputs=(), **kwargs):
    """Run `command` with its output in `build/name.log`; raise on a non-zero exit. Each path in `outputs` (relative
    to the child's working directory) is deleted before the run and must be a file afterwards: one the run didn't
    write raises NothingRan. Returns the log's text."""
    path = build / (name + '.log')
    kwargs.setdefault('cwd', lab.ROOT)
    outputs = [Path(kwargs['cwd'], o) for o in outputs]
    for output in outputs:
        output.unlink(missing_ok=True)
    with path.open('w') as log:
        runner = run_game if Path(command[0]).name == 'sunrise-client' else subprocess.run
        result = runner([str(c) for c in command], timeout=timeout, stdout=log, stderr=subprocess.STDOUT, **kwargs)
    if result.returncode:
        # The log stays in the build folder, which CI doesn't keep: a failed cargo build says why here, in the
        # harness's own output. Only cargo's: its text is compiler output, never a program's (vanilla) data.
        if is_cargo(command):
            print(cargo_failure(path.read_text(errors='replace')), file=sys.stderr, flush=True)
        raise subprocess.CalledProcessError(result.returncode, result.args)
    for output in outputs:
        if output.is_symlink() or not output.is_file():
            raise NothingRan(f'{name}: {output} was not written by this run')
    return path.read_text(errors='replace')


def run_tests(command, build, name, timeout=900, outputs=(), **kwargs):
    """`run_logged` for a run of Rust tests (`cargo test`, a lib test binary, or `lab.parity_fixtures()`), which must
    also prove the tests it names passed (`require_tests_ran`). Returns the log's text."""
    args = [str(c) for c in command[1:]]
    if '--list' in args or '--no-run' in args:
        raise ValueError(f'{name}: run_tests runs tests; a listing or a build goes through run_logged')
    filters, exact = test_filters(command)
    if '--nocapture' in args and len(filters) > 1 and not exact:
        # A test's own output could then name another test that matches; one filter, or exact names, keeps it apart.
        raise ValueError(f'{name}: with --nocapture, give one filter or --exact names')
    text = run_logged(command, build, name, timeout=timeout, outputs=outputs, **kwargs)
    require_tests_ran(command, text)
    return text


def lib_test_binary(build, package, env=None):
    """Build `package`'s lib test binary (`cargo test --no-run`) and return its path, to run it from another folder."""
    log = run_logged(['cargo', 'test', '--locked', '-p', package, '--lib', '--no-run', '--message-format=json'],
                     build, f'compile-{package}', timeout=7200, env=env)
    target = package.replace('-', '_')
    binaries = []
    for line in log.splitlines():
        row = json.loads(line) if line.startswith('{') else {}
        if (row.get('reason') == 'compiler-artifact' and row.get('executable') and row['target']['name'] == target
                and 'lib' in row['target']['kind'] and row.get('profile', {}).get('test')):
            binaries.append(Path(row['executable']))
    if len(binaries) != 1:
        raise AssertionError(f'expected one {target} lib test binary, found {binaries}')
    return binaries[0]


def cargo_failure(log, tail=30):
    """What a failed cargo run's log says: its rendered compiler errors and the last `tail` lines of its own text."""
    errors, text = [], []
    for line in log.splitlines():
        if not line.startswith('{'):
            text.append(line)
            continue
        record = json.loads(line)
        if record.get('reason') == 'compiler-message' and record['message']['level'] == 'error':
            errors.append(record['message']['rendered'].rstrip())
    return '\n'.join(['cargo failed:', *errors, *text[-tail:]])


def javac_test_command(java_major, classpath, classes, *sources):
    """Find dependencies of Java test sources without changing the caller's classpath or runner."""
    return ['javac', '--release', str(java_major), '-proc:none',
            '-sourcepath', lab.ROOT / 'mods/sunrise/src/test/java',
            '-cp', classpath, '-d', classes, *sources]


def compile_oracle(build, oracle_name, jars, libraries, java_major):
    oracle = lab.ROOT / 'mods/sunrise/src/test/java/dev/sunriselab/parity' / (oracle_name + '.java')
    classes = build / 'classes'
    classes.mkdir(parents=True, exist_ok=True)
    dependencies = os.pathsep.join(map(str, [jars['client'], *libraries]))
    run_logged(javac_test_command(java_major, dependencies, classes, oracle),
               build, 'compile-java-' + oracle_name)
    return classes, dependencies, oracle


def build_probe(build, example):
    """Build the sunrise-client probe binary; returns the command that runs probe `example`."""
    run_logged(['cargo', 'build', '--locked', '-p', 'sunrise-client-lib', '--example', 'client_probe'],
               build, 'compile-rust-' + example, env=dict(os.environ, CARGO_BUILD_JOBS='3'))
    import json
    metadata = json.loads(subprocess.check_output(
        ['cargo', 'metadata', '--locked', '--no-deps', '--format-version', '1'], cwd=lab.ROOT))
    return [Path(metadata['target_directory']) / 'debug/examples/client_probe', example]


def java_run(build, classes, dependencies, main_class, args, name, jvm=()):
    run_logged(['java', '-Xmx2g', '-Djava.awt.headless=true', *jvm, '-cp', str(classes) + os.pathsep + dependencies,
                'dev.sunriselab.parity.' + main_class, *args], build, name)


def compare(client_out, rust_out, expected_lines):
    matched = base.compare(client_out, rust_out)
    if matched != expected_lines:
        raise AssertionError(f'Incomplete output: {matched} of {expected_lines} lines')
    return matched


def differential(name, oracle, probe, make_input, scope, sources=(), expected_lines=None):
    """Compile the oracle and probe, run both on one input and require identical output."""
    import platform
    lock, jars, libraries = base.verify_artifacts()
    libraries = baking.client_libraries()
    build = lab.LOCAL / name
    build.mkdir(exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    oracle_path = lab.ROOT / 'mods/sunrise/src/test/java/dev/sunriselab/parity' / (oracle + '.java')
    all_sources = [Path(__file__).resolve(), lab.ROOT / 'tools/oracle_harness.py', lab.ROOT / 'tools/test_rust_parity.py',
                   lab.ROOT / 'tools/lab.py', oracle_path, lab.ROOT / 'Cargo.toml', lab.ROOT / 'Cargo.lock',
                   lab.ROOT / 'crates/sunrise-client/Cargo.toml', lab.ROOT / 'crates/sunrise-client/src/lib.rs',
                   lab.ROOT / f'crates/sunrise-client/examples/probe/{probe}.rs', *map(Path, sources)]
    tested = base.source_hashes(all_sources)
    input_path, units = make_input(build)
    input_hash = lab.digest(input_path, 'sha256') if input_path.is_file() else None
    classes, dependencies, _ = compile_oracle(build, oracle, jars, libraries, lock['minecraft']['java_major'])
    command = build_probe(build, probe)
    run_logged([*command, input_path, build / 'rust.txt'], build, 'rust')
    java_run(build, classes, dependencies, oracle, [input_path, build / 'client.txt'], 'client')
    try:
        matched = base.compare(build / 'client.txt', build / 'rust.txt')
    except AssertionError as error:
        raise AssertionError(str(error) + explain(build, str(error))) from None
    if expected_lines is not None and matched != expected_lines:
        raise AssertionError(f'Incomplete output: {matched} of {expected_lines} lines')
    base.ensure_sources_unchanged(all_sources, tested)
    if input_hash is not None and input_hash != lab.digest(input_path, 'sha256'):
        raise AssertionError('Input fixtures changed')
    lab.write_json(report, dict(
        schema=1, minecraft=lock['minecraft']['version'], manifest_sha1=lock['minecraft']['manifest_sha1'],
        platform=platform.platform(), rustc=subprocess.check_output(['rustc', '--version'], text=True).strip(),
        java=subprocess.check_output(['java', '--version'], text=True).splitlines()[0], units=units,
        sources_sha256=tested, input_sha256=input_hash, client_jar_sha256=lab.digest(jars['client'], 'sha256'),
        matched_output_lines=matched, output_sha256=lab.digest(build / 'rust.txt', 'sha256'), scope=scope))
    print(f'{units:,} {name} cases match the pinned client ({matched:,} output lines): {report}', flush=True)
    return matched


def explain(build, message):
    """Summarise differing sections ("== name" blocks) of multi-case outputs."""
    def sections(path):
        out, name = {}, None
        for line in path.read_text(encoding='utf-8', errors='replace').splitlines():
            if line.startswith('== '):
                name = line[3:]
                out[name] = []
            elif name is not None:
                out[name].append(line)
        return out
    left, right = sections(build / 'client.txt'), sections(build / 'rust.txt')
    report, count = '', 0
    for name in left:
        if left[name] != right.get(name):
            count += 1
            if count <= 25:
                case = build / 'cases' / name
                text = case.read_text(encoding='utf-8', errors='replace') if case.is_file() else ''
                a, b = left[name], right.get(name, [])
                diffs = [(x, y) for x, y in zip(a, b) if x != y][:4]
                if len(a) != len(b):
                    diffs.append((f'<{len(a)} lines>', f'<{len(b)} lines>'))
                report += f"\n  case {name}: {text[:300]!r}\n    differences (vanilla, rust): {diffs}"
    return f'\n{count} differing cases.' + report
