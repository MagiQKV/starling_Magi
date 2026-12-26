"""`tools/developer_sdk.sh` and the temporary directory its build runs with."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from tests.git_fixture import isolated_git_env
from tests.os_support import BASH, needs_runner_shell

ROOT = Path(__file__).resolve().parents[1]


class TemporaryDirectoryTests(unittest.TestCase):
    def run_sdk(self):
        """Run the script in a one-commit checkout, with stub `rustc` (matching the pin) and a stub
        `python3` standing in for the build: it records the TMPDIR the build gets, then fails.
        Return the result, what the build saw, the caller's TMPDIR and what is left beside the SDK
        base."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            checkout = root / "checkout"
            (checkout / "tools/ci").mkdir(parents=True)
            script = (ROOT / "tools/developer_sdk.sh").read_bytes().replace(b"\r\n", b"\n")
            (checkout / "tools/developer_sdk.sh").write_bytes(script)
            (checkout / "tools/ci/rust-version").write_text("0.0.0\n")
            git = ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-C", str(checkout)]
            env = isolated_git_env()
            subprocess.run([*git, "init", "-q"], env=env, check=True)
            subprocess.run([*git, "add", "."], env=env, check=True)
            subprocess.run([*git, "commit", "-q", "-m", "sdk"], env=env, check=True)

            stubs = root / "stubs"
            stubs.mkdir()
            seen = root / "build-saw"
            caller_tmp = root / "caller-tmp"
            caller_tmp.mkdir()
            for name, body in {
                "rustc": 'echo "rustc 0.0.0 (stub)"\n',
                # `python3 tools/prebuilt_game.py build ...`: the first build step.
                "python3": 'printf "%s\\n" "${TMPDIR-unset}" > "$SEEN"\necho "stub build failed" >&2\nexit 3\n',
            }.items():
                path = stubs / name
                path.write_text(f"#!/bin/bash\n{body}")
                path.chmod(0o755)
            out = root / "sdks" / "local"
            env = isolated_git_env(
                PATH=f"{stubs}{os.pathsep}{os.environ['PATH']}",
                TMPDIR=str(caller_tmp),
                SEEN=str(seen),
                CARGO_TARGET_DIR=str(root / "target"),
            )
            result = subprocess.run([BASH, "tools/developer_sdk.sh", str(out)], cwd=checkout,
                                    env=env, text=True, capture_output=True)
            build_saw = seen.read_text().strip() if seen.exists() else None
            left = sorted(p.name for p in out.parent.iterdir()) if out.parent.exists() else []
            return result, build_saw, str(caller_tmp), left

    @needs_runner_shell
    def test_the_build_keeps_the_callers_tmpdir_and_the_scratch_root_goes(self):
        """#6629: a compiler-cache server the build starts outlives the script, so the build must
        not run under a TMPDIR the script deletes; the script's own scratch root still goes."""
        result, build_saw, caller_tmp, left = self.run_sdk()
        self.assertEqual(result.returncode, 3, result.stderr)
        self.assertIn("stub build failed", result.stderr)
        self.assertIsNotNone(build_saw, "the stub build did not run")
        # Compared by name: Git Bash on Windows spells the same folder in its own form.
        self.assertEqual(build_saw.replace("\\", "/").rsplit("/", 1)[-1], Path(caller_tmp).name)
        self.assertNotIn(".developer-sdk.", build_saw)
        self.assertEqual(left, [], "the script's scratch root is removed on exit")


if __name__ == "__main__":
    unittest.main()
