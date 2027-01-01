import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools import test_locator_bar_parity as locator

JDK = {'release': 'test-jdk'}


class FakeServer:
    created = 0

    def __init__(self, command, directory, label):
        type(self).created += 1
        self.directory = directory

    def wait_for(self, pattern, timeout=None):
        world = self.directory / 'world'
        world.mkdir(parents=True, exist_ok=True)
        (world / 'level.dat').write_text('level')
        (world / 'session.lock').write_text('lock')

    def console(self, command):
        pass

    def stop(self):
        pass


class GenerateWorldCacheTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.cache = self.root / 'cache'
        self.build = self.root / 'build'
        self.command = ['java', '-cp', str(self.root / 'missing.jar'), 'net.minecraft.server.Main', 'nogui']
        FakeServer.created = 0
        self.replays = self.root / 'replays.txt'
        self.patches = [
            mock.patch.object(locator, 'Server', FakeServer),
            mock.patch.object(locator, 'free_port', return_value=25565),
            mock.patch.object(locator.datafix_seeds, 'default_java_identity', return_value=JDK),
            mock.patch.object(locator.parity_shim, 'note_replay', wraps=locator.parity_shim.note_replay),
            mock.patch.dict(locator.PROPERTIES, dict(locator.PROPERTIES)),
            mock.patch.dict(os.environ, {'PARITY_WORLD_CACHE': str(self.cache),
                                         'PARITY_SHIM_REPLAYS': str(self.replays)}),
        ]
        for patch in self.patches:
            patch.start()
            self.addCleanup(patch.stop)
        os.environ.pop('PARITY_FRESH', None)
        os.environ.pop('PARITY_JAVA_CACHE', None)
        self.replay = locator.parity_shim.note_replay

    def generate(self):
        return locator.generate_world(self.command, self.build)

    def test_second_call_replays_a_private_copy(self):
        first = self.generate()
        self.assertEqual(FakeServer.created, 1)
        self.replay.assert_not_called()
        second = self.generate()
        self.assertEqual(FakeServer.created, 1)
        self.replay.assert_called_once_with('world-cache')
        self.assertEqual(self.replays.read_text(encoding='utf-8'), 'world-cache\n')
        self.assertEqual(second, self.build / 'generate' / 'world')
        self.assertEqual((second / 'level.dat').read_text(), 'level')
        self.assertFalse((second / 'session.lock').exists())
        self.assertEqual(first, second)

    def test_properties_change_the_key(self):
        self.generate()
        locator.PROPERTIES['view-distance'] = '8'
        self.generate()
        self.assertEqual(FakeServer.created, 2)
        self.replay.assert_not_called()

    def test_classpath_order_changes_the_key(self):
        first, second = self.root / 'a.jar', self.root / 'b.jar'
        first.write_bytes(b'first')
        second.write_bytes(b'second')

        def key(*jars):
            return locator._world_cache_key(['java', '-cp', os.pathsep.join(map(str, jars)), 'net.minecraft.server.Main'], None)

        self.assertEqual(key(first, second), key(first, second))
        self.assertNotEqual(key(first, second), key(second, first))

    def test_the_port_is_not_in_the_key(self):
        self.generate()
        locator.PROPERTIES['server-port'] = '1'
        self.generate()
        self.assertEqual(FakeServer.created, 1)

    def test_fresh_and_java_cache_off_bypass_the_cache(self):
        self.generate()
        for name, value in [('PARITY_FRESH', '1'), ('PARITY_JAVA_CACHE', '0')]:
            with mock.patch.dict(os.environ, {name: value}):
                self.assertIsNone(locator._world_cache_dir())
                before = FakeServer.created
                self.generate()
                self.assertEqual(FakeServer.created, before + 1)
        self.replay.assert_not_called()

    def test_no_cache_folder_generates_every_time(self):
        with mock.patch.dict(os.environ, clear=True):
            self.assertIsNone(locator._world_cache_dir())
            self.generate()
            self.generate()
        self.assertEqual(FakeServer.created, 2)

    def test_shim_cache_holds_worlds_in_a_subfolder(self):
        with mock.patch.dict(os.environ, {'PARITY_SHIM_CACHE': '/shim'}, clear=True):
            self.assertEqual(locator._world_cache_dir(), Path('/shim/worlds'))

    def test_a_caller_changing_its_world_leaves_the_cache_alone(self):
        self.generate()
        world = self.generate()
        (world / 'level.dat').write_text('changed')
        (world / 'extra').write_text('x')
        again = self.generate()
        self.assertEqual((again / 'level.dat').read_text(), 'level')
        self.assertFalse((again / 'extra').exists())
        self.assertEqual(FakeServer.created, 1)

    def test_a_jdk_without_identity_does_not_use_the_cache(self):
        with mock.patch.object(locator.datafix_seeds, 'default_java_identity', side_effect=RuntimeError('none')):
            self.generate()
            self.generate()
        self.assertEqual(FakeServer.created, 2)
        self.assertFalse(self.cache.exists())


if __name__ == '__main__':
    unittest.main()
