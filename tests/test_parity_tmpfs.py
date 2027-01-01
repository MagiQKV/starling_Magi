import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest import mock

from tests.git_fixture import isolated_git_env
from tools import lab, server_pack_e2e

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "tools" / "ci" / "parity-tmpfs.sh"
POSIX = os.name != "nt"
UNIX_SOCKET_LIMIT = 104


@unittest.skipUnless(POSIX, "AF_UNIX path limits and /tmp are POSIX")
class ShortSocketDirTests(unittest.TestCase):
    def test_path_stays_short_with_a_long_tmpdir(self):
        deep = "/tmp/" + "deep-worktree-folder/" * 8
        with mock.patch.dict(os.environ, {"TMPDIR": deep}):
            folder = lab.short_socket_dir("sctl-")
        self.addCleanup(shutil.rmtree, folder, ignore_errors=True)
        socket_path = folder / "c.sock"
        self.assertTrue(folder.is_dir())
        self.assertEqual(folder.parent, Path("/tmp"))
        self.assertLess(len(str(socket_path).encode()), 40)
        self.assertLess(len(str(socket_path).encode()), UNIX_SOCKET_LIMIT)

    def test_each_call_is_a_fresh_folder(self):
        first, second = lab.short_socket_dir(), lab.short_socket_dir()
        self.addCleanup(shutil.rmtree, first, ignore_errors=True)
        self.addCleanup(shutil.rmtree, second, ignore_errors=True)
        self.assertNotEqual(first, second)


class GameSocketTests(unittest.TestCase):
    def launch(self, **kwargs):
        calls = []

        def run(command, **_):
            calls.append(command)
            return subprocess.CompletedProcess(command, 0, stdout=json.dumps({"pid": 1}) + "\n", stderr="")

        with tempfile.TemporaryDirectory() as temp:
            work = Path(temp) / "game"
            with mock.patch.object(server_pack_e2e.subprocess, "run", run), \
                    mock.patch("builtins.print"):
                game = server_pack_e2e.Game(Path(temp) / "bin", Path(temp) / "res", work, **kwargs)
            return game, calls, work

    def test_socket_defaults_to_the_work_folder(self):
        game, calls, work = self.launch()
        self.assertEqual(game.socket, work / "c.sock")
        self.assertEqual(calls[0][calls[0].index("--socket") + 1], str(work / "c.sock"))

    def test_socket_keyword_is_used_for_every_command(self):
        short = Path("/tmp/sctl-x/c.sock")
        game, calls, _ = self.launch(socket=str(short))
        self.assertEqual(game.socket, short)
        self.assertEqual(calls[0][calls[0].index("--socket") + 1], str(short))


@unittest.skipUnless(POSIX and shutil.which("bash"), "needs bash")
class ParityTmpfsScriptTests(unittest.TestCase):
    def setUp(self):
        self.temp = Path(tempfile.mkdtemp(prefix="hz-tmpfs-test-"))
        self.addCleanup(shutil.rmtree, self.temp, ignore_errors=True)
        self.repo = self.temp / "repo"
        self.repo.mkdir()
        self.base = self.temp / "shm"
        self.env = dict(os.environ,
                        PARITY_TMPFS_BASE=str(self.base),
                        PARITY_TMPFS_MIN_GIB="0",
                        PARITY_TMPFS_MIN_MEM_GIB="0",
                        PARITY_TMPFS_SKIP_MOUNT_CHECK="1")

    def run_script(self, *args, env=None):
        return subprocess.run(["bash", str(SCRIPT), *args], cwd=self.repo, env=env or self.env,
                              capture_output=True, text=True, timeout=60)

    def make_local(self):
        local = self.repo / ".local"
        shared = self.temp / "shared"
        (shared / "client").mkdir(parents=True)
        (shared / "client" / "marker").write_text("prepared")
        local.mkdir()
        (local / "minecraft").mkdir()
        (local / "minecraft" / "jar").write_text("vanilla")
        (local / "sunrise-client").symlink_to(shared / "client")
        (local / "parity-target").mkdir()
        (local / "witness").mkdir()
        (local / "witness" / "w.json").write_text("{}")
        (local / "old-scratch").mkdir()
        return local

    def test_full_lifecycle_keeps_persistent_entries_on_disk(self):
        local = self.make_local()
        disk = self.repo / ".local-disk"

        done = self.run_script("on")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertTrue(local.is_symlink())
        tmpfs = Path(os.readlink(local))
        self.assertEqual(tmpfs.parent, self.base)
        self.assertEqual(len(tmpfs.name), 12)
        for name in ("minecraft", "sunrise-client", "parity-target", "parity-runner", "witness"):
            self.assertTrue((local / name).exists(), name)
            self.assertEqual((local / name).resolve().parent, disk.resolve() if name != "sunrise-client"
                             else (self.temp / "shared").resolve(), name)
        self.assertEqual((local / "minecraft" / "jar").read_text(), "vanilla")
        self.assertFalse((local / "old-scratch").exists())
        self.assertTrue((disk / "old-scratch").is_dir())

        (local / "new-scratch").mkdir()
        (local / "new-scratch" / "f").write_text("x")
        (local / "parity-target" / "built").write_text("y")
        self.assertTrue((tmpfs / "new-scratch" / "f").is_file())
        self.assertTrue((disk / "parity-target" / "built").is_file())

        status = self.run_script("status")
        self.assertEqual(status.returncode, 0, status.stderr)
        self.assertIn("tmpfs-backed", status.stdout)
        self.assertNotIn("disk-backed", status.stdout)
        self.assertIn(str(tmpfs), status.stdout)

        again = self.run_script("on")
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertEqual(Path(os.readlink(local)), tmpfs)

        cleaned = self.run_script("clean")
        self.assertEqual(cleaned.returncode, 0, cleaned.stderr)
        self.assertFalse((local / "new-scratch").exists())
        self.assertTrue((local / "minecraft" / "jar").is_file())
        self.assertTrue((local / "witness" / "w.json").is_file())
        self.assertTrue((local / "parity-target" / "built").is_file())
        self.assertTrue((local / "sunrise-client" / "marker").is_file())

        off = self.run_script("off")
        self.assertEqual(off.returncode, 0, off.stderr)
        self.assertFalse(local.is_symlink())
        self.assertFalse(disk.exists())
        self.assertFalse(tmpfs.exists())
        self.assertTrue((local / "old-scratch").is_dir())
        self.assertTrue((local / "parity-target" / "built").is_file())
        self.assertTrue((local / "minecraft" / "jar").is_file())
        self.assertIn("disk-backed", self.run_script("status").stdout)

    def test_on_without_a_local_folder_creates_one(self):
        done = self.run_script("on")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertTrue((self.repo / ".local").is_symlink())
        self.assertTrue((self.repo / ".local-disk" / "parity-runner").is_dir())
        self.assertEqual(self.run_script("off").returncode, 0)
        self.assertTrue((self.repo / ".local").is_dir())
        self.assertFalse((self.repo / ".local").is_symlink())

    @unittest.skipUnless(shutil.which("git"), "needs git")
    def test_the_repository_ignores_the_local_symlink_and_the_disk_folder(self):
        self.make_local()
        shutil.copy(ROOT / ".gitignore", self.repo / ".gitignore")
        self.assertEqual(self.run_script("on").returncode, 0)
        self.assertTrue((self.repo / ".local").is_symlink())
        env = isolated_git_env()
        subprocess.run(["git", "init", "-q"], cwd=self.repo, env=env, check=True)
        for path in (".local", ".local-disk/minecraft/jar", ".local-disk/parity-runner/state"):
            ignored = subprocess.run(["git", "check-ignore", "-q", path], cwd=self.repo, env=env)
            self.assertEqual(ignored.returncode, 0, path)
        listed = subprocess.run(["git", "ls-files", "--others", "--exclude-standard"], cwd=self.repo, env=env,
                                capture_output=True, text=True, check=True)
        self.assertEqual(listed.stdout.split(), [".gitignore"])

    def test_clean_and_off_leave_a_disk_local_alone(self):
        local = self.make_local()
        for command in ("clean", "off"):
            done = self.run_script(command)
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertIn("not tmpfs-backed", done.stdout)
            self.assertTrue((local / "old-scratch").is_dir())
            self.assertTrue((local / "minecraft" / "jar").is_file())

    def test_unknown_command_is_refused(self):
        self.assertEqual(self.run_script("bogus").returncode, 2)

    def assert_refused(self, env, reason):
        local = self.make_local()
        refused = self.run_script("on", env=env)
        self.assertEqual(refused.returncode, 1, refused.stdout)
        self.assertIn(reason, refused.stderr)
        self.assertFalse(local.is_symlink())
        self.assertFalse((self.repo / ".local-disk").exists())
        self.assertTrue((local / "old-scratch").is_dir())
        soft = self.run_script("on", "--soft", env=env)
        self.assertEqual(soft.returncode, 0, soft.stderr)
        self.assertIn(reason, soft.stderr)
        self.assertIn("--soft", soft.stderr)
        self.assertFalse(local.is_symlink())
        self.assertFalse((self.repo / ".local-disk").exists())
        self.assertTrue((local / "minecraft" / "jar").is_file())
        self.assertFalse(self.base.exists())

    def test_refuses_when_free_space_is_short(self):
        self.assert_refused(dict(self.env, PARITY_TMPFS_MIN_GIB="1000000000"), "PARITY_TMPFS_MIN_GIB")

    @unittest.skipUnless(Path("/proc/meminfo").exists(), "needs /proc/meminfo")
    def test_refuses_when_available_memory_is_short(self):
        self.assert_refused(dict(self.env, PARITY_TMPFS_MIN_MEM_GIB="1000000000"), "PARITY_TMPFS_MIN_MEM_GIB")

    def fake_df(self, fstype):
        real = shutil.which("df")
        fake = self.temp / "fakebin"
        fake.mkdir(exist_ok=True)
        script = fake / "df"
        script.write_text(
            '#!/bin/sh\n'
            'if [ "$1" = -PT ]; then\n'
            '  echo "Filesystem Type 1024-blocks Used Available Capacity Mounted on"\n'
            f'  echo "fake {fstype} 100 1 99 1% /fake"\n'
            'else\n'
            f'  exec {real} "$@"\n'
            'fi\n')
        script.chmod(0o755)
        return dict(self.env, PATH=f"{fake}{os.pathsep}{os.environ['PATH']}", PARITY_TMPFS_SKIP_MOUNT_CHECK="0")

    def test_refuses_when_base_is_not_tmpfs(self):
        self.assert_refused(self.fake_df("ext4"), "not tmpfs")

    def test_accepts_a_tmpfs_mount_without_the_skip(self):
        local = self.make_local()
        done = self.run_script("on", env=self.fake_df("tmpfs"))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertTrue(local.is_symlink())

    def test_refuses_when_local_and_local_disk_both_exist(self):
        self.make_local()
        (self.repo / ".local-disk").mkdir()
        refused = self.run_script("on")
        self.assertEqual(refused.returncode, 1)
        self.assertIn(".local-disk", refused.stderr)
        self.assertFalse((self.repo / ".local").is_symlink())


if __name__ == "__main__":
    unittest.main()
