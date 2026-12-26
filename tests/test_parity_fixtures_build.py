"""lab.parity_fixtures() builds the parity fixtures' binary and runs only it, never another Cargo artifact."""
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from unittest import mock

from tools import lab


def artifact(name, executable, kind='bin'):
    return json.dumps(dict(reason='compiler-artifact', executable=str(executable), target=dict(name=name, kind=[kind])))


class ParityFixturesBuildTests(unittest.TestCase):
    def setUp(self):
        patcher = mock.patch.object(lab, '_PARITY_FIXTURES', None)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.target = lab.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.target)
        env = mock.patch.dict(os.environ, CARGO_TARGET_DIR=str(self.target))
        env.start()
        self.addCleanup(env.stop)
        self.uplifted = self.target / 'debug' / 'sunrise-parity-fixtures'
        self.uplifted.parent.mkdir()

    def cargo(self, *others):
        """A fake `cargo build` that, as Cargo does, writes the variant it was asked for to the one uplifted path."""
        def run(command, **kwargs):
            features = command[command.index('--features') + 1]
            self.uplifted.unlink(missing_ok=True)
            self.uplifted.write_text(features)
            rows = [*others, artifact('sunrise-parity-fixtures', self.uplifted),
                    json.dumps(dict(reason='build-finished', success=True))]
            return subprocess.CompletedProcess(command, 0, stdout='\n'.join(rows))
        return run

    def test_only_the_fixtures_executable_is_taken(self):
        others = ['', artifact('sunrise-client', self.target / 'sunrise-client'),
                  artifact('build-script-build', self.target / 'build-script'),
                  json.dumps(dict(reason='compiler-artifact', executable=None, target=dict(name='sunrise_client')))]
        with mock.patch.object(lab.subprocess, 'run', side_effect=self.cargo(*others)):
            self.assertEqual(lab.parity_fixtures().read_text(), 'fixtures,client')

    def test_it_builds_once_and_keeps_its_binary_when_another_build_replaces_cargos(self):
        with mock.patch.object(lab.subprocess, 'run', side_effect=self.cargo()) as cargo:
            first = lab.parity_fixtures()
            # Another build of the program (other features) writes Cargo's one path; this build's binary stays.
            self.uplifted.unlink()
            self.uplifted.write_text('fixtures')
            self.assertEqual(lab.parity_fixtures(), first)
            self.assertEqual(first.read_text(), 'fixtures,client')
        self.assertEqual(cargo.call_count, 1)
        command = cargo.call_args.args[0]
        self.assertEqual(command[command.index('-p') + 1], 'sunrise-parity-fixtures')
        self.assertEqual(command[command.index('--bin') + 1], 'sunrise-parity-fixtures')
        self.assertNotIn('test', command[:2])

    def test_no_executable_or_several_is_refused(self):
        for rows in ([artifact('sunrise-client', '/t/sunrise-client')],
                     [artifact('sunrise-parity-fixtures', '/t/a'), artifact('sunrise-parity-fixtures', '/t/b')]):
            built = subprocess.CompletedProcess([], 0, stdout='\n'.join(rows))
            with self.subTest(rows=rows), mock.patch.object(lab.subprocess, 'run', return_value=built):
                with self.assertRaisesRegex(RuntimeError, 'sunrise-parity-fixtures executables'):
                    lab.parity_fixtures()
            self.assertIsNone(lab._PARITY_FIXTURES)


class ParityFixturesManifestTests(unittest.TestCase):
    def test_the_package_follows_the_clients_manifest(self):
        # The optional client variant forwards sunrise-client's defaults.
        from tools.ci import parity_fixtures_manifest
        self.assertEqual(parity_fixtures_manifest.main(['--check']), 0)

    def test_the_thin_binary_gates_gameplay_and_test_platform_dependencies(self):
        import tomllib
        from tools.ci import parity_fixtures_manifest as manifest
        fixtures = tomllib.loads(manifest.render())
        [binary] = fixtures['bin']
        self.assertEqual(binary['path'], 'src/main.rs')
        self.assertEqual(binary['required-features'], ['fixtures'])
        gameplay_deps = {'sunrise-client', 'sunrise-client-gameplay', 'sunrise-gameplay', 'sunrise-gameplay-common'}
        dependencies = fixtures['dependencies']
        self.assertEqual(set(dependencies), gameplay_deps | {'mod_platform'})
        for name, entry in dependencies.items():
            with self.subTest(dependency=name):
                self.assertIs(entry['optional'], True)
                if name in gameplay_deps:
                    self.assertIs(entry['default-features'], False)
        self.assertEqual(dependencies['mod_platform']['package'], 'sunrise-mod-api')
        self.assertEqual(dependencies['mod_platform']['features'], ['engine-test-platform'])
        self.assertEqual(
            set(fixtures['features']['fixtures']),
            {'dep:mod_platform', 'dep:sunrise-gameplay-common', 'dep:sunrise-gameplay',
             'sunrise-gameplay-common/parity-fixtures', 'sunrise-gameplay/parity-fixtures'},
        )
        # The client's fixtures build as the vanilla game does: sound, no extras.
        self.assertEqual(set(fixtures['features']['client']),
                         {'fixtures', 'dep:sunrise-client-gameplay', 'dep:sunrise-client',
                          'sunrise-client-gameplay/parity-fixtures', 'sunrise-client/parity-fixtures',
                          'sunrise-client/audio'})
        self.assertNotIn('default', fixtures['features'])


if __name__ == '__main__':
    unittest.main()
