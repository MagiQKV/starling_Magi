#!/usr/bin/env python3
"""Compare level environment reads with both pinned vanilla jars."""
import json
import os
from pathlib import Path
import re
import tempfile
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, oracle_harness as harness, test_rust_parity as base, integration_env


def read_rows(path):
    """Decode nonempty JSONL fixture or outcome records in their original order."""
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def passed_resource_tests(text):
    """Count passed tests, requiring the vanilla-vector test to have passed."""
    result = re.search(r'^test result: ok\. ([1-9][0-9]*) passed; 0 failed;', text, re.MULTILINE)
    assert result and re.search(
        r'^test \S+::level_environment_reads_match_vanilla_vectors \.\.\. ok$', text, re.MULTILINE), text
    return int(result.group(1))


def main():
    """Compare both authenticated vanilla references and run the public Game regressions."""
    lock, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / 'level-environment-reads'
    build.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    fixture = lab.ROOT / 'tests/fixtures/level_environment_reads.jsonl'
    golden = fixture.with_name('level_environment_reads_expected.jsonl')
    source_paths = [Path(__file__), fixture, golden,
        lab.ROOT / 'mods/sunrise/src/test/java/dev/sunriselab/parity/VanillaLevelEnvironmentReadsOracle.java',
        lab.ROOT / 'mods/sunrise/src/test/java/dev/sunriselab/parity/ParityData.java',
        lab.ROOT / 'Cargo.toml', lab.ROOT / 'Cargo.lock',
        lab.ROOT / 'tools/oracle_harness.py', lab.ROOT / 'tools/test_rust_parity.py',
        lab.ROOT / 'tools/lab.py', lab.ROOT / 'tools/integration_env.py']
    # Include all Rust inputs, including dynamically included host implementations.
    source_paths += sorted((lab.ROOT / 'crates').rglob('*.rs'))
    hashes = base.source_hashes(source_paths)
    fixed = read_rows(fixture)
    rows = fixed
    inputs = build / 'inputs.jsonl'
    inputs.write_text(''.join(json.dumps(row) + '\n' for row in rows))
    input_hash = lab.digest(inputs, 'sha256')
    classes, _, _ = harness.compile_oracle(build, 'VanillaLevelEnvironmentReadsOracle',
        jars, libraries, lock['minecraft']['java_major'])
    expected = None
    for side in ('server', 'client'):
        output = build / (side + '-expected.jsonl')
        dependencies = os.pathsep.join(map(str, [jars[side], *libraries]))
        harness.java_run(build, classes, dependencies, 'VanillaLevelEnvironmentReadsOracle',
                         [inputs, output], side)
        values = read_rows(output)
        assert len(values) == len(rows), (side, len(values), len(rows))
        assert values[:len(fixed)] == read_rows(golden), f'{side}: committed outcomes differ from vanilla'
        if expected is not None:
            assert values == expected, 'Vanilla client/server outcomes differ'
        expected = values
    executable = lab.parity_fixtures()
    with tempfile.TemporaryDirectory(prefix='sunrise-level-reads-') as scratch:
        env = integration_env.game_environment(os.environ, scratch)
        for key in ('XDG_CACHE_HOME', 'SUNRISE_LAUNCHER_TRASH', 'SUNRISE_LAUNCHER_CLIPBOARD',
                    'SUNRISE_LAUNCHER_DESKTOP', 'TMPDIR'):
            directory = Path(scratch) / key
            directory.mkdir()
            env[key] = str(directory)
        env.update(SUNRISE_TEST_RESOURCES=str(lab.RESOURCES),
                   SUNRISE_LEVEL_READ_CASES=str(inputs),
                   SUNRISE_LEVEL_READ_EXPECTED=str(build / 'server-expected.jsonl'))
        text = harness.run_tests([executable, 'environment_read_tests', '--ignored', '--test-threads=1'],
                                 build, 'rust', cwd=scratch, env=env)
        resource_tests = passed_resource_tests(text)
    base.ensure_sources_unchanged(source_paths, hashes)
    assert lab.digest(inputs, 'sha256') == input_hash, 'Inputs changed during validation'
    lab.write_json(report, dict(schema=1, minecraft=lock['minecraft']['version'],
        sources_sha256=hashes, input_sha256=input_hash, cases=len(rows),
        fixed_cases=len(fixed), resource_tests=resource_tests,
        jars_sha256={side: lab.digest(jars[side], 'sha256') for side in ('server', 'client')},
        expected_sha256=lab.digest(build / 'server-expected.jsonl', 'sha256'),
        rust_test_executable_sha256=lab.digest(Path(executable), 'sha256'),
        scope='Six LevelRef reads through a resource-backed Game against real client/server '
              'biome zoom, closest-biome search, collision floors, dimension metadata and Level '
              'sky update/get calls. Further Game regressions cover edited cells, parked '
              'levels, client login, stale handles and no resident chunk loading. '
              'Does not run a server tick loop, draw a GUI.'))
    print(f'{len(rows)} level environment cases match both vanilla jars: {report}', flush=True)


if __name__ == '__main__':
    main()
