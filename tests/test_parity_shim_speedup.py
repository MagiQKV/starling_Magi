from pathlib import Path
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from tools import parity_shim

TOOLS = Path(parity_shim.__file__).resolve().parent


class KeptPathTests(unittest.TestCase):
    def test_a_path_under_the_checkout_is_written_relative_to_it(self):
        self.assertEqual(parity_shim.canonicalize_path("/tmp/repo", "/tmp/repo"), "$ROOT")
        self.assertEqual(parity_shim.canonicalize_path("/tmp/repo/build/out.json", "/tmp/repo"),
                         "$ROOT/build/out.json")
        self.assertEqual(parity_shim.canonicalize_path("/tmp/repo-other/out.json", "/tmp/repo"),
                         "/tmp/repo-other/out.json")
        self.assertEqual(parity_shim.canonicalize_path("/tmp/rep", "/tmp/repo"), "/tmp/rep")
        self.assertEqual(parity_shim.canonicalize_path("relative/out.json", "/tmp/repo"), "relative/out.json")

    def test_a_kept_path_is_anchored_in_this_checkout_and_never_leaves_it(self):
        self.assertEqual(parity_shim.resolve_kept_path("$ROOT", "/tmp/repo"), "/tmp/repo")
        self.assertEqual(parity_shim.resolve_kept_path("$ROOT/build/out.json", "/tmp/repo"), "/tmp/repo/build/out.json")
        self.assertEqual(parity_shim.resolve_kept_path("/elsewhere/out.json", "/tmp/repo"), "/elsewhere/out.json")
        for path in ("$ROOT/../repo-other/out.json", "$ROOT/build/../../etc/passwd", "$ROOT/a\0b", "/a\0b",
                     "relative/out.json", "$ROOTED/out.json"):
            with self.subTest(path=path):
                self.assertIsNone(parity_shim.resolve_kept_path(path, "/tmp/repo"))

    def test_the_keep_key_names_the_checkout_only_as_root(self):
        def command(root):
            return {"program": "/jdk/bin/java", "stdin": "null", "cwd": root, "jdk": {"/jdk/release": "r"},
                    "arguments": ["-cp", f"{root}/build{os.pathsep}/jdk/lib", f"-Dout={root}/out",
                                  f"-javaagent:{root}/agent.jar=dir={root}", "-Xmx3G", f"{root}/in.txt"],
                    "environment": {"SUNRISE_ORDER": f"{root}/order.txt{os.pathsep}/elsewhere"}}
        canonical = parity_shim.canonicalize_keep_command(command("/tmp/repo"), "/tmp/repo")
        self.assertEqual(canonical["cwd"], "$ROOT")
        self.assertEqual(canonical["arguments"], ["-cp", f"$ROOT/build{os.pathsep}/jdk/lib", "-Dout=$ROOT/out",
                                                  "-javaagent:$ROOT/agent.jar=dir=/tmp/repo", "-Xmx3G", "$ROOT/in.txt"])
        self.assertEqual(canonical["environment"], {"SUNRISE_ORDER": f"$ROOT/order.txt{os.pathsep}/elsewhere"})
        self.assertEqual((canonical["program"], canonical["stdin"], canonical["jdk"]),
                         ("/jdk/bin/java", "null", {"/jdk/release": "r"}))
        self.assertEqual(parity_shim.canonicalize_keep_inputs({"/tmp/repo/in.txt": "a", "/jdk/release": "b"},
                                                              "/tmp/repo"), {"$ROOT/in.txt": "a", "/jdk/release": "b"})


class CrossCheckoutKeepTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.tmp = Path(os.path.realpath(self.temp.name))
        self.keep = self.tmp / "keep"
        patcher = mock.patch.object(parity_shim, "KEEP", self.keep)
        patcher.start()
        self.addCleanup(patcher.stop)

    def tearDown(self):
        self.temp.cleanup()

    def checkout(self, name):
        root = self.tmp / name
        (root / "work").mkdir(parents=True)
        (root / "work" / "in.txt").write_text("a")
        command = {"program": "/jdk/bin/java", "arguments": [f"{root}/work/in.txt", f"{root}/work/out.txt"],
                   "cwd": str(root), "stdin": "null", "environment": {"SUNRISE_ORDER": f"{root}/work/in.txt"}}
        return root, command, {f"{root}/work/in.txt": "sha-a"}

    def kept_from_a(self, stdout=b"done\n", output=b"result"):
        wt_a, command, inputs = self.checkout("wt_a")
        (wt_a / "work" / "out.txt").write_bytes(output)
        with mock.patch.object(parity_shim, "ROOT", wt_a):
            entry = parity_shim.keep_entry(command, inputs)
            entry.parent.mkdir(parents=True)
            parity_shim.keep(entry, {f"{wt_a}/work/out.txt": [len(output), 0]}, {"stdout": stdout, "stderr": b""})
        return wt_a, entry

    def test_a_run_kept_in_one_checkout_replays_into_another(self):
        wt_a, entry = self.kept_from_a()
        self.assertEqual(json.loads((entry / "run.json").read_text())["outputs"], ["$ROOT/work/out.txt"])
        wt_b, command, inputs = self.checkout("wt_b")
        with mock.patch.object(parity_shim, "ROOT", wt_b):
            self.assertEqual(parity_shim.keep_entry(command, inputs), entry)
            self.assertEqual(parity_shim.restore(entry), ([f"{wt_b}/work/out.txt"], b"done\n", b""))
        self.assertEqual((wt_b / "work" / "out.txt").read_bytes(), b"result")

    def test_a_sibling_folder_sharing_the_checkouts_prefix_is_another_key(self):
        _, entry = self.kept_from_a()
        _, command, inputs = self.checkout("wt_a-other")
        with mock.patch.object(parity_shim, "ROOT", self.tmp / "wt_a"):
            self.assertNotEqual(parity_shim.keep_entry(command, inputs), entry)

    def test_a_run_naming_its_checkout_replays_only_there(self):
        for where in ("stdout", "output"):
            with self.subTest(where=where):
                shutil.rmtree(self.tmp)
                self.tmp.mkdir()
                path = os.fsencode(self.tmp / "wt_a" / "work" / "in.txt")
                wt_a, entry = self.kept_from_a(**{where: b"read " + path})
                self.assertFalse(json.loads((entry / "run.json").read_text())["root_clean"])
                wt_b, _, _ = self.checkout("wt_b")
                with mock.patch.object(parity_shim, "ROOT", wt_b):
                    self.assertIsNone(parity_shim.restore(entry))
                self.assertFalse((wt_b / "work" / "out.txt").exists())
                (wt_a / "work" / "out.txt").unlink()
                with mock.patch.object(parity_shim, "ROOT", wt_a):
                    outputs, _, _ = parity_shim.restore(entry)
                self.assertEqual(outputs, [f"{wt_a}/work/out.txt"])


@unittest.skipIf(os.name == "nt", "oracle PATH shimming uses Unix executable symlink semantics")
class ReplayMarkerTests(unittest.TestCase):
    """Runs the shim from two copies of tools/ standing in for two checkouts of the repository."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.tmp = Path(os.path.realpath(self.temp.name))
        self.bin = self.tmp / "jdk" / "bin"
        self.bin.mkdir(parents=True)
        (self.tmp / "jdk" / "release").write_text('JAVA_VERSION="25.0.1"\n')
        fake = self.bin / "java"
        fake.write_text(f"#!{sys.executable}\nimport sys, pathlib\n"
                        "runs = pathlib.Path(__file__).parent / 'runs'\n"
                        "runs.write_text(str(int(runs.read_text()) + 1) if runs.exists() else '1')\n"
                        "pathlib.Path(sys.argv[2]).write_bytes(pathlib.Path(sys.argv[1]).read_bytes())\n"
                        "print('read ' + sys.argv[1] if '--echo-path' in sys.argv[3:] else 'done')\n")
        fake.chmod(0o755)
        python = self.tmp / "python"
        python.mkdir()
        (python / "python3").symlink_to(sys.executable)
        self.python = python
        self.replays = self.tmp / "markers" / "replays.txt"

    def tearDown(self):
        self.temp.cleanup()

    def checkout(self, name):
        root = self.tmp / name
        (root / "tools").mkdir(parents=True)
        for script in ("parity_shim.py", "file_lock.py"):
            shutil.copy(TOOLS / script, root / "tools" / script)
        (root / "shim").mkdir()
        (root / "shim" / "java").symlink_to(root / "tools" / "parity_shim.py")
        (root / "work").mkdir()
        (root / "work" / "in.txt").write_text("a")
        return root

    def oracle(self, root, *options, keep=False):
        env = dict(os.environ, PATH=f"{root / 'shim'}:{self.bin}:{self.python}", PARITY_SHIM_REAL_PATH=str(self.bin),
                   PARITY_SHIM_CACHE=str(root / "cache"), JAVA_HOME=str(self.tmp / "jdk"),
                   PARITY_SHIM_REPLAYS=str(self.replays))
        for name in ("PARITY_ORACLE_KEEP", "PARITY_JAVA_CACHE", "PARITY_SHIM_OUTPUTS", "PARITY_SHIM_DEPTH",
                     *parity_shim.JVM_ENVIRONMENT, *parity_shim.ORACLE_ENVIRONMENT):
            env.pop(name, None)
        if keep:
            env["PARITY_ORACLE_KEEP"] = str(self.tmp / "keep")
        result = subprocess.run(["java", str(root / "work" / "in.txt"), str(root / "work" / "out.txt"), *options],
                                cwd=root, env=env, capture_output=True, stdin=subprocess.DEVNULL, check=True)
        return int((self.bin / "runs").read_text()), result.stdout

    def markers(self):
        return self.replays.read_text().split() if self.replays.exists() else []

    def test_each_replay_is_marked_with_its_tier_and_a_run_is_not(self):
        wt_a = self.checkout("wt_a")
        self.assertEqual(self.oracle(wt_a, keep=True), (1, b"done\n"))
        self.assertEqual(self.markers(), [])
        self.assertEqual(self.oracle(wt_a, keep=True), (1, b"done\n"))
        self.assertEqual(self.markers(), ["local"])
        shutil.rmtree(wt_a / "cache")
        (wt_a / "work" / "out.txt").unlink()
        self.assertEqual(self.oracle(wt_a, keep=True), (1, b"done\n"))
        self.assertEqual(self.markers(), ["local", "keep"])

    def test_another_checkout_replays_from_the_keep_into_its_own_tree(self):
        wt_a, wt_b = self.checkout("wt_a"), self.checkout("wt_b")
        self.assertEqual(self.oracle(wt_a, keep=True), (1, b"done\n"))
        self.assertEqual(self.oracle(wt_b, keep=True), (1, b"done\n"))
        self.assertEqual(self.markers(), ["keep"])
        self.assertEqual((wt_b / "work" / "out.txt").read_text(), "a")

    def test_a_run_that_prints_its_checkout_runs_again_in_another(self):
        wt_a, wt_b = self.checkout("wt_a"), self.checkout("wt_b")
        self.assertEqual(self.oracle(wt_a, "--echo-path", keep=True), (1, f"read {wt_a}/work/in.txt\n".encode()))
        self.assertEqual(self.oracle(wt_b, "--echo-path", keep=True), (2, f"read {wt_b}/work/in.txt\n".encode()))
        self.assertEqual(self.markers(), [])
        shutil.rmtree(wt_a / "cache")
        (wt_a / "work" / "out.txt").unlink()
        self.assertEqual(self.oracle(wt_a, "--echo-path", keep=True), (2, f"read {wt_a}/work/in.txt\n".encode()))
        self.assertEqual(self.markers(), ["keep"])

    def test_a_marker_that_cannot_be_written_does_not_fail_the_run(self):
        self.replays.parent.parent.mkdir(exist_ok=True)
        self.replays.parent.write_text("not a folder")
        wt_a = self.checkout("wt_a")
        self.assertEqual(self.oracle(wt_a), (1, b"done\n"))
        self.assertEqual(self.oracle(wt_a), (1, b"done\n"))


if __name__ == "__main__":
    unittest.main()
