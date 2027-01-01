"""The structure oracle harnesses fail, never pass, when the oracle's results or the mod jars are missing."""
import gzip
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tests.fresh_import import fresh_tools


class MissingOracleDataTests(unittest.TestCase):
    def run_main(self, oracle, module, *args):
        env = {'SUNRISE_STRUCTURE_ORACLE': str(oracle), 'SUNRISE_STRUCTURE_JARS': str(oracle / 'jars'),
               'SUNRISE_STRUCTURE_PACK_JARS': str(oracle / 'pack-jars')}
        with mock.patch.dict(os.environ, env):
            layout, blocks = fresh_tools(self, 'test_structure_layout_parity', 'test_structure_blocks_parity')
        harness = {'layout': layout, 'blocks': blocks}[module]
        with mock.patch.object(sys, 'argv', [module, *args]), mock.patch('builtins.print') as printed:
            code = harness.main()
        return code, ' '.join(str(call.args[0]) for call in printed.call_args_list)

    def test_no_saved_starts_fails_both_harnesses(self):
        with tempfile.TemporaryDirectory() as folder:
            oracle = Path(folder)
            for module, profile in (('layout', 'lithostitched'), ('blocks', 'ctov')):
                with self.subTest(module=module):
                    code, output = self.run_main(oracle, module)
                    self.assertEqual(code, 1)
                    self.assertIn('FAIL: no oracle results', output)
                    self.assertIn(str(oracle / profile), output)

    def test_saved_starts_without_the_mod_jars_or_pack_profiles_fail(self):
        with tempfile.TemporaryDirectory() as folder:
            oracle = Path(folder)
            for profile in ('lithostitched-probe', 'ctov'):
                (oracle / profile).mkdir()
                with gzip.open(oracle / profile / 'seed-1.json.gz', 'wt') as out:
                    out.write('{}')
            probe_jar = oracle / 'pack-jars' / 'lithostitched-1.8.1-neoforge-21.1.jar'
            probe_pack = oracle / 'profiles' / 'lithostitched-probe.json'
            ctov_jar = oracle / 'pack-jars' / '[Neoforge]ctov-3.6.3.jar'
            for module, profile, expected in (
                ('layout', 'lithostitched-probe', (str(probe_jar), str(probe_pack))),
                ('blocks', 'ctov', (str(probe_jar), str(ctov_jar))),
            ):
                with self.subTest(module=module):
                    code, output = self.run_main(oracle, module, '--profile', profile)
                    self.assertEqual(code, 1)
                    self.assertIn('FAIL: not found:', output)
                    for path in expected:
                        self.assertIn(path, output)
            # With the mod jar present, a missing pack profile JSON still fails and names only that JSON.
            probe_jar.parent.mkdir()
            probe_jar.write_bytes(b'')
            code, output = self.run_main(oracle, 'layout', '--profile', 'lithostitched-probe')
            self.assertEqual(code, 1)
            self.assertIn(str(probe_pack), output)
            self.assertNotIn(str(probe_jar), output)


if __name__ == '__main__':
    unittest.main()
