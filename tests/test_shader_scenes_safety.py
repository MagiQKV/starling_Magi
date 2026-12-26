"""tools/shader_scenes.py's two safety rules: nothing it writes or removes leaves --out through a symbolic link, and
stopping a game ends every process the launch started within a bounded time (real processes, small scripts standing
in for gamescope, Sunrise and sunrise-ctl; no game is started)."""
import argparse
import contextlib
import io
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

from tests import test_shader_scenes as base
from tools import shader_scenes as ss
from tools import shader_scenes_report as rp
from tools import shader_scenes_supervise as sv

FIXED_ID = "0123456789abcdef0123456789abcdef"


def run_main(argv):
    with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as printed:
        return ss.main(argv), printed.getvalue()


def snapshot(root):
    """Every file and link under `root`, links not followed: {relative path: its bytes, or ("link", target)}."""
    tree = {}
    for folder, dirs, files in os.walk(root):
        for name in dirs + files:
            path = Path(folder) / name
            key = str(path.relative_to(root))
            if path.is_symlink():
                tree[key] = ("link", os.readlink(path))
            elif path.is_file():
                tree[key] = path.read_bytes()
    return tree


class Fixture:
    """A fresh pair of output folders: `out`, the run's, and `other`, another run's that a link points into."""

    def __init__(self, test):
        tmp = tempfile.TemporaryDirectory()
        test.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.out, self.other = self.tmp / "out", self.tmp / "other"
        self.out.mkdir()
        self.other.mkdir()

    def other_run(self, side):
        """Another run's pack folder, made by this tool, with a picture in it."""
        folder = ss.fresh_folder(self.other, self.other / side / "none", False)
        (folder / "a.png").write_bytes(b"theirs")
        return folder

    def capture(self, side):
        scene_file = self.tmp / "scenes.json"
        scene_file.write_text(json.dumps(base.scene()))
        resources = self.tmp / "res"
        resources.mkdir(exist_ok=True)
        return run_main(["capture", "--scenes", str(scene_file), "--out", str(self.out), "--side", side, "--pack",
                         "none", "--replace", "--resources", str(resources), "--bin-dir", str(self.tmp / "bin")])

    def publish(self, out, name):
        bins = self.tmp / "bin" if (self.tmp / "bin").exists() else base.CliTests.build(self.tmp)
        with contextlib.redirect_stdout(io.StringIO()):
            ss.publish_world(out, base.CliTests.save(self.tmp / name), ss.parse_scenes(base.scene()), bins)


class OutputLinkTests(unittest.TestCase):
    """Each linked part of OUT is refused as a setup error (exit 3) before anything is written or removed, and what
    the link points at (another run's output, or any file) is left exactly as it was. Every case has a fixture of
    its own."""

    def test_a_linked_side_folder_is_refused_and_replace_removes_nothing_behind_it(self):
        for side in rp.SIDES:
            with self.subTest(side=side):
                f = Fixture(self)
                theirs = f.other_run(side)
                (f.out / side).symlink_to(f.other / side, target_is_directory=True)
                status, printed = f.capture(side)
                self.assertEqual(status, rp.SETUP_FAILED)
                self.assertIn(f"{f.out / side} is a symbolic link", printed)
                self.assertEqual((theirs / "a.png").read_bytes(), b"theirs")
                self.assertTrue((theirs / rp.RUN_MARK).exists())

    def test_a_linked_pack_folder_is_refused(self):
        f = Fixture(self)
        theirs = f.other_run("base")
        (f.out / "base").mkdir()
        (f.out / "base" / "none").symlink_to(theirs, target_is_directory=True)
        status, printed = f.capture("base")
        self.assertEqual(status, rp.SETUP_FAILED)
        self.assertIn(f"{f.out / 'base' / 'none'} is a symbolic link", printed)
        self.assertEqual((theirs / "a.png").read_bytes(), b"theirs")

    def test_a_linked_run_mark_is_refused(self):
        f = Fixture(self)
        target = f.other / "kept.txt"
        target.write_text("keep")
        folder = f.out / "base" / "none"
        folder.mkdir(parents=True)
        (folder / "a.png").write_bytes(b"ours")
        (folder / rp.RUN_MARK).symlink_to(target)
        with self.assertRaises(SystemExit) as caught:
            ss.fresh_folder(f.out, folder, True)
        self.assertIn(f"{folder / rp.RUN_MARK} is a symbolic link", str(caught.exception))
        self.assertEqual((folder / "a.png").read_bytes(), b"ours")
        self.assertEqual(target.read_text(), "keep")

    def test_each_linked_part_of_the_world_is_refused_before_publishing(self):
        """The world folder, its mark, generations/, the new generation's folder, the pending pointer and
        current.json: a link at any of them is refused, and the file or world it points at is kept."""
        def world_folder(f):
            (f.out / "world").symlink_to(f.other / "world", target_is_directory=True)
            return f.out / "world"

        def mark(f):
            (f.out / "world").mkdir()
            (f.out / "world" / rp.RUN_MARK).symlink_to(f.tmp / "kept.txt")
            return f.out / "world" / rp.RUN_MARK

        def owned_world(f):
            # Seeded with content, so a write before the refusal (a truncated mark) would show.
            (f.out / "world").mkdir()
            (f.out / "world" / rp.RUN_MARK).write_text("ours")
            (f.out / "world" / "notes.txt").write_text("ours")
            return f.out / "world"

        def generations(f):
            link = owned_world(f) / "generations"
            link.symlink_to(f.other / "world" / "generations", target_is_directory=True)
            return link

        def generation(f):
            (owned_world(f) / "generations").mkdir()
            link = f.out / "world" / "generations" / FIXED_ID
            link.symlink_to(f.tmp / "elsewhere", target_is_directory=True)
            return link

        def pending(f):
            link = owned_world(f) / f"current.json.{FIXED_ID}"
            link.symlink_to(f.tmp / "kept.txt")
            return link

        def pointer(f):
            link = owned_world(f) / "current.json"
            link.symlink_to(f.other / "world" / "current.json")
            return link
        for name, make in (("world", world_folder), ("mark", mark), ("generations", generations),
                           ("generation", generation), ("pending pointer", pending), ("current.json", pointer)):
            with self.subTest(link=name):
                f = Fixture(self)
                f.publish(f.other, "theirs")
                (f.tmp / "kept.txt").write_text("keep")
                (f.tmp / "elsewhere").mkdir()
                link = make(f)
                save = base.CliTests.save(f.tmp / "ours")
                before = {name: snapshot(path) for name, path in (("out", f.out), ("other", f.other),
                                                                  ("elsewhere", f.tmp / "elsewhere"))}
                with mock.patch.object(ss.uuid, "uuid4", return_value=mock.Mock(hex=FIXED_ID)), \
                        contextlib.redirect_stdout(io.StringIO()), self.assertRaises(SystemExit) as caught:
                    ss.publish_world(f.out, save, ss.parse_scenes(base.scene()), f.tmp / "bin")
                self.assertIn(f"{link} is a symbolic link", str(caught.exception))
                # Nothing was written anywhere: not in OUT, not in the other run, not behind a link.
                self.assertEqual((f.tmp / "kept.txt").read_text(), "keep")
                self.assertEqual({name: snapshot(path) for name, path in (("out", f.out), ("other", f.other),
                                                                         ("elsewhere", f.tmp / "elsewhere"))},
                                 before)

    def test_a_linked_world_scratch_folder_is_refused(self):
        f = Fixture(self)
        (f.out / "build").symlink_to(f.other, target_is_directory=True)
        args = argparse.Namespace(out=str(f.out), replace=False, resources=str(f.tmp), display="current")
        with self.assertRaises(SystemExit) as caught:
            ss.run_world(args, ss.parse_scenes(base.scene()), base.CliTests.build(f.tmp))
        self.assertIn(f"{f.out / 'build'} is a symbolic link", str(caught.exception))
        self.assertEqual(list(f.other.iterdir()), [])

    def test_a_linked_report_folder_or_report_mark_is_refused(self):
        for linked in ("report", "mark"):
            with self.subTest(link=linked):
                f = Fixture(self)
                report = f.other / "report"
                report.mkdir()
                (report / rp.REPORT_MARK).write_text("keep")
                (report / "report.md").write_text("theirs")
                if linked == "report":
                    link = f.out / "report"
                    link.symlink_to(report, target_is_directory=True)
                else:
                    (f.out / "report").mkdir()
                    link = f.out / "report" / rp.REPORT_MARK
                    link.symlink_to(report / rp.REPORT_MARK)
                scene_file = f.tmp / "scenes.json"
                scene_file.write_text(json.dumps(base.scene()))
                status, printed = run_main(["compare", "--scenes", str(scene_file), "--out", str(f.out), "--jobs",
                                            "1"])
                self.assertEqual(status, rp.SETUP_FAILED)
                self.assertIn(f"{link} is a symbolic link", printed)
                self.assertEqual((report / "report.md").read_text(), "theirs")
                self.assertEqual((report / rp.REPORT_MARK).read_text(), "keep")

    def test_a_path_outside_out_is_refused_and_one_inside_is_kept(self):
        f = Fixture(self)
        with self.assertRaises(SystemExit):
            rp.inside_out(f.out, f.other / "x")
        self.assertEqual(rp.inside_out(f.out, f.out / "base" / "none"), f.out / "base" / "none")

    def test_a_linked_part_followed_by_dotdot_is_refused(self):
        """OUT/hop/../base/none: lexically OUT/base/none, but the system follows the link `hop` before the `..`."""
        f = Fixture(self)
        (f.other / "deep").mkdir()
        theirs = f.other_run("base")
        (f.out / "hop").symlink_to(f.other / "deep", target_is_directory=True)
        with self.assertRaises(SystemExit) as caught:
            ss.fresh_folder(f.out, f.out / "hop" / ".." / "base" / "none", True)
        self.assertIn("`..`", str(caught.exception))
        self.assertEqual((theirs / "a.png").read_bytes(), b"theirs")
        self.assertTrue((theirs / rp.RUN_MARK).exists())

    def test_an_out_named_none_is_a_path_and_is_resolved(self):
        f = Fixture(self)
        (f.tmp / "none").symlink_to(f.out, target_is_directory=True)
        args = ss.absolute_paths(ss.parser().parse_args(["compare", "--out", "none"]), cwd=f.tmp)
        self.assertEqual(args.out, str(f.out.resolve()))
        args = ss.absolute_paths(ss.parser().parse_args(["capture", "--out", "o", "--bin-dir", "b", "--side", "base",
                                                         "--pack", "none"]), cwd=f.tmp)
        self.assertEqual(args.pack, ["none"])


# Stand-ins. Each writes READY/<name> (its pid) once its signal handling is set, so a test acts only on processes
# that are ready.
READY = """import os
def ready(name):
    path = os.path.join(os.environ["READY"], name)
    with open(path + ".tmp", "w") as f:
        f.write(str(os.getpid()))
    os.replace(path + ".tmp", path)
"""
# The game: it ignores SIGTERM.
CHILD = READY + """import signal, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
ready("child")
time.sleep(600)
"""
# gamescope's shape: it forwards SIGTERM to the program it runs and waits for it.
FORWARDING_WRAPPER = READY + """import signal, subprocess, sys
signal.signal(signal.SIGTERM, signal.SIG_IGN)
child = subprocess.Popen(sys.argv[1:])
signal.signal(signal.SIGTERM, lambda *_: child.send_signal(signal.SIGTERM))
ready("wrapper")
sys.exit(child.wait())
"""
# A wrapper that exits at once, leaving the program it started running.
LEAVING_WRAPPER = READY + """import subprocess, sys
subprocess.Popen(sys.argv[1:])
ready("wrapper")
"""
# A wrapper whose program detaches: a new session and a double fork, so its parent is gone before any stop.
DETACHING_WRAPPER = READY + """import os, sys
middle = os.fork()
if middle == 0:
    os.setsid()
    if os.fork() == 0:
        os.execv(sys.argv[1], sys.argv[1:])
    os._exit(0)
os.waitpid(middle, 0)
ready("wrapper")
"""
# sunrise-ctl: `hello` and `wait-ready` answer (an error with ANSWER=error) once the stand-ins WAIT_FOR names are
# ready; `quit` answers
# an error, or with QUIT=hang never answers and ignores SIGTERM.
CTL = READY + """import json, os, signal, sys, time
word = sys.argv[3]
if word == "quit" and os.environ.get("QUIT") == "hang":
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    ready("ctl")
    time.sleep(600)
deadline = time.monotonic() + 60
for name in os.environ["WAIT_FOR"].split(","):
    while not os.path.exists(os.path.join(os.environ["READY"], name)) and time.monotonic() < deadline:
        time.sleep(0.02)
if word == "quit" or os.environ.get("ANSWER") == "error":
    print(json.dumps({"error": "no control socket"}))
else:
    print(json.dumps({}))
"""


class Launches(unittest.TestCase):
    """Real stand-in launches: readiness, cleanup of the processes the test started, and a Game around them."""
    QUIT, TERM, KILL = 0.3, 0.5, 5.0
    # stop_game's documented bound (quit + term + 3 kills), and a second for the interpreters' start and the polls.
    BOUND = QUIT + TERM + 3 * KILL + 1.0

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.ready = self.tmp / "ready"
        self.ready.mkdir()
        self.env = {**os.environ, "READY": str(self.ready)}
        self.started = []
        waits = mock.patch.multiple(ss, QUIT_WAIT=self.QUIT, TERM_WAIT=self.TERM, KILL_WAIT=self.KILL)
        waits.start()
        self.addCleanup(waits.stop)
        self.addCleanup(self.kill_started)

    def kill_started(self):
        """The processes this test started itself are killed and reaped, whatever the code under test did."""
        for proc in self.started:
            with contextlib.suppress(ProcessLookupError):
                proc.kill()
            proc.wait(timeout=10)

    def script(self, name, text, executable=False):
        path = self.tmp / name
        path.write_text((f"#!{sys.executable}\n" if executable else "") + text)
        path.chmod(0o755)
        return path

    def wait_ready(self, *names):
        """The pids of these stand-ins once each said it is ready."""
        deadline = time.monotonic() + 60
        pids = []
        for name in names:
            while not (self.ready / name).exists():
                self.assertLess(time.monotonic(), deadline, f"the {name} stand-in never got ready")
                time.sleep(0.02)
            pids.append(int((self.ready / name).read_text()))
        return pids

    def game(self, display="headless", **env):
        bins = self.tmp / "bin"
        bins.mkdir()
        self.script("bin/sunrise-client", CHILD, executable=True)
        self.script("bin/sunrise-ctl", CTL, executable=True)
        (self.tmp / "run" / "game").mkdir(parents=True)
        game = ss.Game(argparse.Namespace(resources=str(self.tmp), display=display),
                       ss.parse_scenes(base.scene(load_timeout_seconds=1)), self.tmp / "run", bins,
                       {**self.env, "WAIT_FOR": "child,wrapper", **env}, [])
        real_start, real_stop = ss.start_game, ss.stop_game
        self.stop_took = []

        def start(*a):
            self.started.append(real_start(*a))
            return self.started[-1]

        def stop(*a):
            started_at = time.monotonic()
            try:
                return real_stop(*a)
            finally:
                self.stop_took.append(time.monotonic() - started_at)
        wrapper = self.script("gamescope.py", FORWARDING_WRAPPER)
        patches = [mock.patch.object(ss, "start_game", start), mock.patch.object(ss, "stop_game", stop),
                   mock.patch.object(ss, "display_command", lambda _a, _s, command: [sys.executable, str(wrapper),
                                                                                    *command])]
        for patch in patches:
            patch.start()
            self.addCleanup(patch.stop)
        return game


@unittest.skipUnless(ss.supervised(), "the launch supervisor needs Linux's /proc and working pidfds")
class ShutdownTests(Launches):
    """stop_game ends the whole launch (the wrapper and everything under it, a detached process included) within its
    bounded waits, whatever the wrapper does with SIGTERM and whether or not the game ignores it."""

    def setUp(self):
        super().setUp()
        self.held = {}
        # Registered last, so it runs first: every process that carries this test's READY folder in its
        # environment (each stand-in inherits it from its start) is killed, through pidfds this test opens.
        self.addCleanup(self.kill_ours)

    def kill_ours(self):
        mark = b"READY=" + str(self.ready).encode() + b"\0"
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            ours = []
            for pid in sv.live_processes():
                try:
                    if mark in (Path("/proc") / str(pid) / "environ").read_bytes():
                        ours.append(pid)
                except OSError:
                    pass
            if not ours:
                break
            for pid in ours:
                with contextlib.suppress(OSError):
                    fd = os.pidfd_open(pid)
                    try:
                        # Checked again once held: the pid still names one of ours.
                        if mark in (Path("/proc") / str(pid) / "environ").read_bytes():
                            signal.pidfd_send_signal(fd, signal.SIGKILL)
                    finally:
                        os.close(fd)
            time.sleep(0.05)
        for fd in filter(None, self.held.values()):
            os.close(fd)

    def wait_ready(self, *names):
        """As Launches', each stand-in also held by a pidfd, for gone()."""
        pids = super().wait_ready(*names)
        for name, pid in zip(names, pids):
            if name not in self.held:
                try:
                    self.held[name] = os.pidfd_open(pid)
                except ProcessLookupError:
                    self.held[name] = None  # it has exited already
        return pids

    def launch(self, wrapper, status=None):
        command = [sys.executable, str(self.script("wrapper.py", wrapper)),
                   str(self.script("child.py", CHILD, executable=True))]
        status = status or self.tmp / "status.jsonl"
        proc = ss.start_game(argparse.Namespace(display="current"), None, command, self.env, self.tmp / "log",
                             self.tmp, status)
        self.started.append(proc)
        return proc, status

    def gone(self, name):
        """Whether the stand-in `name` has exited, read from the pidfd this test holds."""
        fd = self.held[name]
        if fd is None:
            return True
        try:
            signal.pidfd_send_signal(fd, 0)
        except ProcessLookupError:
            return True
        # A zombie still takes signal 0: it has exited when /proc shows it as one or not at all.
        return sv.stat_fields(int((self.ready / name).read_text())) is None

    def stop(self, proc, status):
        started_at = time.monotonic()
        left = ss.stop_game(proc, status, self.QUIT, self.TERM, self.KILL)
        self.assertLess(time.monotonic() - started_at, self.BOUND)
        return left

    def test_a_game_that_ignores_sigterm_under_a_wrapper_that_waits_for_it_is_killed(self):
        proc, status = self.launch(FORWARDING_WRAPPER)
        self.wait_ready("wrapper", "child")
        self.assertEqual(self.stop(proc, status), [])
        self.assertTrue(self.gone("child"))
        self.assertTrue(self.gone("wrapper"))
        # SIGTERM reached the wrapper, which forwarded it and kept waiting: only SIGKILL ended it.
        self.assertEqual(ss.launch_status(status)["wrapper_status"], -signal.SIGKILL)

    def test_a_game_left_behind_by_a_wrapper_that_exited_is_stopped_too(self):
        proc, status = self.launch(LEAVING_WRAPPER)
        self.wait_ready("wrapper", "child")
        self.assertEqual(self.stop(proc, status), [])
        self.assertTrue(self.gone("child"))
        self.assertEqual(ss.launch_status(status)["wrapper_status"], 0)

    def test_a_game_that_detached_with_setsid_and_a_double_fork_is_stopped_too(self):
        proc, status = self.launch(DETACHING_WRAPPER)
        child, = self.wait_ready("child")
        self.wait_ready("wrapper")
        self.assertNotEqual(sv.stat_fields(child)[2], proc.pid)  # it left the launch's process group
        self.assertEqual(self.stop(proc, status), [])
        self.assertTrue(self.gone("child"))

    def test_a_status_file_that_cant_be_written_still_stops_everything_and_says_so(self):
        # A folder where the status file should be: every write to it fails, as on a full disk.
        status = self.tmp / "status-folder"
        status.mkdir()
        proc, status = self.launch(LEAVING_WRAPPER, status=status)
        self.wait_ready("wrapper", "child")
        self.assertEqual(self.stop(proc, status), [ss.NO_RECORD])
        self.assertTrue(self.gone("child"))

    def test_a_game_whose_socket_never_opened_is_stopped_with_its_pid_unknown(self):
        game = self.game(ANSWER="error")
        with self.assertRaises(RuntimeError) as caught:
            game.__enter__()
        self.assertIn("did not open its control socket", str(caught.exception))
        self.wait_ready("child", "wrapper")
        self.assertIsNone(game.client_pid)
        self.assertEqual(len(self.stop_took), 1)
        self.assertLess(self.stop_took[0], self.BOUND)
        self.assertEqual(game.after_cleanup["launch"]["state"], "gone")
        self.assertTrue(self.gone("child"))
        self.assertTrue(self.gone("wrapper"))
        self.assertFalse(game.sock_dir.exists())

    def test_a_quit_that_never_answers_reaches_the_bounded_stop(self):
        game = self.game(QUIT="hang")
        real_popen = subprocess.Popen

        def popen(command, *a, **k):
            started = real_popen(command, *a, **k)
            if "quit" in command:
                # The reply's timeout starts only once the hanging sunrise-ctl is ready.
                self.wait_ready("ctl")
            return started
        with mock.patch.object(ss, "QUIT_REPLY_WAIT", 0.5):
            game.__enter__()
            self.wait_ready("child", "wrapper")
            started_at = time.monotonic()
            with mock.patch.object(ss.subprocess, "Popen", popen):
                game.__exit__(None, None, None)
        # The quit's reply wait, the killed sunrise-ctl's exit (at most KILL_WAIT), then the bounded stop.
        self.assertLess(time.monotonic() - started_at, 0.5 + self.KILL + self.BOUND)
        self.assertEqual(len(self.stop_took), 1)
        self.assertTrue(self.gone("ctl"))
        self.assertTrue(self.gone("child"))
        self.assertTrue(self.gone("wrapper"))
        self.assertEqual(game.after_cleanup["launch"]["state"], "gone")


@unittest.skipUnless(os.name == "posix", "the stand-ins are scripts run by their #! line")
class UnsupervisedShutdownTests(Launches):
    """Without /proc (not Linux) there is no supervisor: the client --display current started is stopped by itself,
    bounded. Nothing here needs /proc or pidfds: the test cleans up through the Popen it started."""

    def setUp(self):
        super().setUp()
        no_proc = mock.patch.object(sv, "PROC", self.tmp / "no-proc")
        no_proc.start()
        self.addCleanup(no_proc.stop)

    def test_a_game_that_ignores_sigterm_is_killed_within_the_bound(self):
        self.assertFalse(ss.supervised())
        game = self.game(display="current", WAIT_FOR="child")
        with mock.patch.object(ss, "display_command", lambda _a, _s, command: command):
            game.__enter__()
            self.wait_ready("child")
            game.__exit__(None, None, None)
        self.assertIsNone(game.status_path)
        self.assertEqual(len(self.stop_took), 1)
        self.assertLess(self.stop_took[0], self.QUIT + self.TERM + self.KILL + 1.0)
        self.assertEqual(game.proc.returncode, -signal.SIGKILL)
        self.assertEqual(game.after_cleanup, {"sunrise-client": {"pid": game.proc.pid, "status": -signal.SIGKILL}})


class DiagnosticTests(unittest.TestCase):
    def test_a_process_name_that_is_not_utf8_is_read(self):
        with tempfile.TemporaryDirectory() as tmp:
            proc = Path(tmp)
            (proc / "5").mkdir()
            (proc / "5" / "stat").write_bytes(b"5 (\xff\xfe) x) S 1 5 " + b"0 " * 16 + b"77")
            (proc / "6").mkdir()
            (proc / "6" / "stat").write_bytes(b"6 (ok) S 5 5 " + b"0 " * 16 + b"78")
            self.assertEqual(sv.stat_fields(5, proc), ("S", 1, 5, 77))
            self.assertEqual(sv.descendants(1, proc), [5, 6])

    def test_a_process_scan_that_fails_never_stops_the_stop(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = GameCleanup.game(tmp)
            game.proc = mock.Mock(pid=1, poll=mock.Mock(return_value=None))
            game.ctl = mock.Mock(return_value={})
            stopped = []
            with mock.patch.object(ss.Game, "processes", side_effect=UnicodeDecodeError("utf-8", b"\xff", 0, 1, "x")), \
                    mock.patch.object(ss, "stop_game", side_effect=lambda proc, *_: stopped.append(proc)):
                game.__exit__(None, None, None)
            self.assertEqual(stopped, [game.proc])
            self.assertIn("could not be read", game.before_cleanup["processes"]["error"])
            self.assertFalse(game.sock_dir.exists())

    @unittest.skipUnless(sv.pidfds_work(), "needs working pidfds")
    def test_a_pidfd_is_kept_only_for_the_process_that_was_listed(self):
        with tempfile.TemporaryDirectory() as tmp:
            proc = Path(tmp)
            pid = os.getpid()
            (proc / str(pid)).mkdir()

            def started(at):
                (proc / str(pid) / "stat").write_bytes(f"{pid} (game) S 1 1 ".encode() + b"0 " * 16
                                                       + str(at).encode())
            started(200)  # the pid now names a process that started later than the one listed
            self.assertIsNone(sv.hold(pid, 100, proc))
            started(100)
            fd = sv.hold(pid, 100, proc)
            self.assertIsNotNone(fd)
            sv.send(fd, 0)
            os.close(fd)

    def test_the_launch_is_over_only_once_no_child_is_left(self):
        """A /proc scan that lists nothing never ends the stop while a child is left (waitpid's ECHILD decides)."""
        supervisor = sv.Supervisor(os.devnull)
        with mock.patch.object(supervisor, "tree", return_value=[]), \
                mock.patch.object(supervisor, "reap", side_effect=[False, False, True]) as reap:
            self.assertEqual(supervisor.stop(5, 5), [])
        self.assertEqual(reap.call_count, 3)
        with mock.patch.object(supervisor, "tree", return_value=[]), \
                mock.patch.object(supervisor, "reap", return_value=False):
            self.assertIsNone(supervisor.stop(0.1, 0.1))  # a child left that /proc never listed: unknown

    def supervise(self, reaps, pidfds=True):
        """Supervisor.run on a stand-in system (no prctl, spawn or sleep for real): what it returned, whether it
        spawned, and how often it reaped."""
        supervisor = sv.Supervisor(os.devnull)
        libc = mock.Mock(prctl=mock.Mock(return_value=0))
        with mock.patch.object(sv.ctypes, "CDLL", return_value=libc), \
                mock.patch.object(sv, "pidfds_work", return_value=pidfds), \
                mock.patch.object(sv.os, "posix_spawnp", return_value=4242) as spawn, \
                mock.patch.object(sv.signal, "signal"), mock.patch.object(sv.time, "sleep"), \
                mock.patch.object(supervisor, "tree", return_value=[]), \
                mock.patch.object(supervisor, "reap", side_effect=reaps) as reap:
            return supervisor.run(["game"], 1, 1), spawn.called, reap.call_count

    def test_a_launch_ends_by_itself_only_once_no_child_is_left(self):
        self.assertEqual(self.supervise([False, False, True]), (0, True, 3))

    def test_without_working_pidfds_nothing_is_started(self):
        self.assertEqual(self.supervise([True], pidfds=False), (125, False, 0))
        with mock.patch.object(sv, "pidfds_work", return_value=False):
            self.assertFalse(ss.supervised())

    def test_a_sunrise_ctl_that_is_never_reaped_is_waited_for_with_a_deadline(self):
        ctl = mock.Mock(communicate=mock.Mock(side_effect=subprocess.TimeoutExpired("sunrise-ctl", 0.1)))
        with mock.patch.object(ss.subprocess, "Popen", return_value=ctl), \
                self.assertRaises(subprocess.TimeoutExpired):
            ss.Sunrise("ctl", "sock", {})("quit", check=False, timeout=0.1)
        ctl.kill.assert_called_once_with()
        self.assertEqual(ctl.communicate.call_args_list, [mock.call(timeout=0.1), mock.call(timeout=ss.KILL_WAIT)])


class GameCleanup:
    @staticmethod
    def game(tmp):
        args = argparse.Namespace(resources=tmp, display="headless")
        return ss.Game(args, ss.parse_scenes(base.scene()), Path(tmp) / "run", base.CliTests.build(tmp), {}, [])


if __name__ == "__main__":
    unittest.main()
