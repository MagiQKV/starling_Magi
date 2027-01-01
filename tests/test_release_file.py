import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tests.os_support import BASH, POSIX_BASH  # noqa: E402
from tools import release_file  # noqa: E402

VERSION_RS = '''//! What Minecraft 9.9 states about itself.

/// `WorldVersion.id()`.
pub const VERSION_ID: &str = "9.9";
/// `WorldVersion.name()`.
pub const VANILLA_VERSION: &str = "9.9 Pre-Release 1";
/// `SharedConstants.getProtocolVersion()`.
pub const PROTOCOL_VERSION: i32 = 801;
/// The Java major version the game runs on.
pub const JAVA_VERSION: u32 = 27;
'''
COMMIT = "0123456789abcdef0123456789abcdef01234567"


class ReleaseFileTest(unittest.TestCase):
    def test_the_file_names_the_build_the_game_and_the_contract(self):
        files = {release_file.VERSION_RS: VERSION_RS, release_file.RUST_VERSION: "1.99.1\n"}
        self.assertEqual(release_file.facts(files.__getitem__, "dev", "2026-11-16", COMMIT), {
            "contract": 1,
            "launcher_min": "1.0.0",
            "channel": "dev",
            "build": "dev-9.9-2026-11-16-0123456",
            "commit": COMMIT,
            "version_id": "9.9",
            "vanilla": "9.9 Pre-Release 1",
            "protocol": 801,
            "java_major": 27,
            "rust": "1.99.1",
        })
        self.assertEqual(
            release_file.facts(self._files_for("26.3").__getitem__, "dev", "2026-11-16", COMMIT)["build"],
            "dev-2026-11-16-0123456",
        )

    def test_bad_inputs_are_refused(self):
        files = {release_file.VERSION_RS: VERSION_RS, release_file.RUST_VERSION: "1.99.1"}
        for channel, date, commit in [("release", "2026-11-16", COMMIT), ("nightly", "16.11.2026", COMMIT),
                                      ("nightly", "2026-11-16", COMMIT[:7])]:
            with self.subTest(channel=channel, date=date, commit=commit), self.assertRaises(SystemExit):
                release_file.facts(files.__getitem__, channel, date, commit)
        files[release_file.VERSION_RS] = "pub const VERSION_ID: &str = \"9.9\";\n"
        with self.assertRaises(SystemExit):
            release_file.facts(files.__getitem__, "nightly", "2026-11-16", COMMIT)

    def test_this_checkout_writes_a_file_from_its_own_commit(self):
        head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, check=True, capture_output=True,
                              text=True).stdout.strip()
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "sunrise-release.json"
            release_file.main(["write", "--channel", "nightly", "--date", "2026-11-16", "--commit", head, str(out)])
            written = json.loads(out.read_text())
        self.assertEqual(written["commit"], head)
        self.assertEqual(written["build"], f"nightly-2026-11-16-{head[:7]}")
        self.assertEqual(written["rust"], (ROOT / "tools/ci/rust-version").read_text().strip())
        self.assertRegex(written["version_id"], r"^\d+\.\d+")
        self.assertIsInstance(written["protocol"], int)
        self.assertNotIn("branch", written)

    def _files_for(self, version_id: str) -> dict[str, str]:
        return {
            release_file.VERSION_RS: (
                f'pub const VERSION_ID: &str = "{version_id}";\n'
                f'pub const VANILLA_VERSION: &str = "{version_id}";\n'
                "pub const PROTOCOL_VERSION: i32 = 801;\n"
                "pub const JAVA_VERSION: u32 = 27;\n"
            ),
            release_file.RUST_VERSION: "1.99.1\n",
        }

    def test_stable_versions_and_release_branches(self):
        for mc in ("26.3", "26.4", "26.4.1"):
            tag = f"{mc}-0.1.0"
            branch = f"release/{mc}"
            with self.subTest(mc=mc):
                doc = release_file.facts(self._files_for(mc).__getitem__, "stable", "2026-12-20", COMMIT, tag, branch=branch)
                self.assertEqual(doc["contract"], 1)
                self.assertEqual(doc["channel"], "stable")
                self.assertEqual(doc["build"], tag)
                self.assertEqual(doc["version_id"], mc)
                self.assertEqual(doc["branch"], branch)
                no_branch = release_file.facts(self._files_for(mc).__getitem__, "stable", "2026-12-20", COMMIT, tag)
                self.assertNotIn("branch", no_branch)
        for mc, tag in (("26.3", "26.4-0.1.0"), ("26.4", "26.4.1-0.1.0"), ("26.3", "26.03-0.1.0"), ("26.3", "26.3-٠.1.0")):
            with self.subTest(mc=mc, tag=tag), self.assertRaises(SystemExit):
                release_file.facts(self._files_for(mc).__getitem__, "stable", "2026-12-20", COMMIT, tag)

    def test_legacy_and_versioned_nightly_and_dev_builds(self):
        short = COMMIT[:7]
        date = "2026-12-20"
        for channel in ("nightly", "dev"):
            with self.subTest(channel=channel, form="legacy-implicit"):
                doc = release_file.facts(self._files_for("26.3").__getitem__, channel, date, COMMIT)
                self.assertEqual(doc["contract"], 1)
                self.assertEqual(doc["build"], f"{channel}-{date}-{short}")
                self.assertNotIn("branch", doc)
            with self.subTest(channel=channel, form="legacy-explicit"):
                legacy = f"{channel}-{date}-{short}"
                doc = release_file.facts(self._files_for("26.3").__getitem__, channel, date, COMMIT, legacy, branch="main")
                self.assertEqual(doc["contract"], 1)
                self.assertEqual(doc["build"], legacy)
                self.assertEqual(doc["branch"], "main")
            for mc in ("26.3", "26.4", "26.4.1"):
                build = f"{channel}-{mc}-{date}-{short}"
                branch = f"{channel}/{mc}"
                with self.subTest(channel=channel, mc=mc):
                    doc = release_file.facts(self._files_for(mc).__getitem__, channel, date, COMMIT, build, branch=branch)
                    self.assertEqual(doc["contract"], 1)
                    self.assertEqual(doc["build"], build)
                    self.assertEqual(doc["version_id"], mc)
                    self.assertEqual(doc["branch"], branch)
                if mc != "26.3":
                    with self.subTest(channel=channel, mc=mc, form="versioned-implicit"):
                        doc = release_file.facts(self._files_for(mc).__getitem__, channel, date, COMMIT)
                        self.assertEqual(doc["build"], build)

    def test_mismatched_versioned_builds_and_branches_are_refused(self):
        short = COMMIT[:7]
        date = "2026-12-20"
        bad_builds = [
            ("nightly", "26.3", f"nightly-26.4-{date}-{short}"),
            ("nightly", "26.4", f"nightly-26.3-{date}-{short}"),
            ("nightly", "26.4", f"nightly-26.4-2026-12-19-{short}"),
            ("nightly", "26.4", f"nightly-26.4-{date}-abcdef0"),
            ("nightly", "26.4", f"dev-26.4-{date}-{short}"),
            ("dev", "26.4.1", f"nightly-26.4.1-{date}-{short}"),
            ("dev", "26.4", f"dev-26.4.0-{date}-{short}"),
            ("dev", "26.4", f"dev-26.04-{date}-{short}"),
            ("nightly", "26.3", f"nightly-26.3-2026-12-20-{short[:6]}"),
            ("nightly", "26.4", f"nightly-{date}-{short}"),
            ("nightly", "26.4.1", f"nightly-{date}-{short}"),
            ("dev", "26.4", f"dev-{date}-{short}"),
            ("dev", "26.4.1", f"dev-{date}-{short}"),
        ]
        for channel, mc, build in bad_builds:
            with self.subTest(channel=channel, mc=mc, build=build), self.assertRaises(SystemExit):
                release_file.facts(self._files_for(mc).__getitem__, channel, date, COMMIT, build)
        for bad_mc in ("026.4", "26.4.1.2", "bad"):
            for channel, build in (("nightly", ""), ("dev", ""), ("stable", f"{bad_mc}-0.1.0")):
                with self.subTest(bad_mc=bad_mc, channel=channel), self.assertRaises(SystemExit):
                    release_file.facts(self._files_for(bad_mc).__getitem__, channel, date, COMMIT, build)
        bad_branches = [
            ("nightly", "26.4", "", ""),
            ("nightly", "26.4", "", "dev/26.4"),
            ("dev", "26.4", "", "nightly/26.4"),
            ("nightly", "26.4", "", "nightly/26.3"),
            ("dev", "26.4.1", "", "dev/26.4"),
            ("stable", "26.4", "26.4-0.1.0", "main"),
            ("stable", "26.4", "26.4-0.1.0", "release/26.3"),
            ("dev", "26.4", "", "refs/heads/dev/26.4"),
            ("nightly", "26.4", "", "release/26.4"),
            ("nightly", "26.4", "", "nightly/26.04"),
        ]
        for channel, mc, build, branch in bad_branches:
            with self.subTest(channel=channel, mc=mc, branch=branch), self.assertRaises(SystemExit):
                release_file.facts(self._files_for(mc).__getitem__, channel, date, COMMIT, build, branch=branch)
        with self.subTest(date="unicode-digit"), self.assertRaises(SystemExit):
            release_file.facts(self._files_for("26.3").__getitem__, "nightly", "2026-12-2٠", COMMIT)

    def test_cli_write_passes_branch_and_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "sunrise-release.json"
            with mock.patch.object(release_file, "git_reader", return_value=self._files_for("26.4.1").__getitem__):
                release_file.main([
                    "write", "--channel", "dev", "--build", f"dev-26.4.1-2026-12-20-{COMMIT[:7]}",
                    "--branch", "dev/26.4.1", "--date", "2026-12-20", "--commit", COMMIT, str(out),
                ])
            written = json.loads(out.read_text())
        self.assertEqual(written["contract"], 1)
        self.assertEqual(written["build"], f"dev-26.4.1-2026-12-20-{COMMIT[:7]}")
        self.assertEqual(written["branch"], "dev/26.4.1")
        self.assertEqual(written["version_id"], "26.4.1")
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "sunrise-release.json"
            with mock.patch.object(release_file, "git_reader", return_value=self._files_for("26.4.1").__getitem__):
                with self.assertRaises(SystemExit):
                    release_file.main([
                        "write", "--channel", "dev", "--branch", "", "--date", "2026-12-20", "--commit", COMMIT, str(out),
                    ])


@unittest.skipUnless(POSIX_BASH and shutil.which("openssl") and shutil.which("sha256sum"),
                     "sign_release.sh checks require bash, OpenSSL, and sha256sum")
class SignReleaseScriptTest(unittest.TestCase):
    def _run_sign(self, tag: str, also_for: str, folder: Path) -> subprocess.CompletedProcess:
        artifact = folder / "artifact.tar.gz"
        if not artifact.exists():
            artifact.write_bytes(b"payload")
        env = dict(os.environ, EPHEMERAL="yes", ALSO_FOR=also_for, RELEASE_SIGNING_KEY="", RELEASE_SIGNING_KEY_NEXT="")
        return subprocess.run(
            [BASH, str(ROOT / "tools/ci/sign_release.sh"), tag, str(artifact)],
            env=env, capture_output=True, text=True, timeout=30,
        )

    def test_accepts_all_eight_channel_formats_and_stable_tags(self):
        date, short = "2026-12-20", "0c02067"
        accepted = [
            ("nightly", f"nightly-{date}-{short}"),
            ("nightly-26.3", f"nightly-26.3-{date}-{short}"),
            ("nightly-26.4", f"nightly-26.4-{date}-{short}"),
            ("nightly-26.4.1", f"nightly-26.4.1-{date}-{short}"),
            ("dev", f"dev-{date}-{short}"),
            ("dev-26.3", f"dev-26.3-{date}-{short}"),
            ("dev-26.4", f"dev-26.4-{date}-{short}"),
            ("dev-26.4.1", f"dev-26.4.1-{date}-{short}"),
            ("26.3-0.1.0", "26.3-0.1.0"),
            ("26.4-0.1.0", "26.4-0.1.0"),
            ("26.4.1-0.1.0", "26.4.1-0.1.0"),
        ]
        for tag, also_for in accepted:
            with self.subTest(tag=tag, also_for=also_for), tempfile.TemporaryDirectory() as tmp:
                dist = Path(tmp)
                res = self._run_sign(tag, also_for, dist)
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertTrue((dist / "SHA256SUMS.sig").stat().st_size)
                self.assertTrue((dist / "SHA256SUMS.v2.sig").stat().st_size)

    def test_rejects_mismatched_unescaped_dot_and_leading_zero_tags(self):
        date, short = "2026-12-20", "0c02067"
        rejected = [
            ("nightly", f"dev-{date}-{short}"),
            ("dev", f"nightly-{date}-{short}"),
            ("nightly-26.4", f"dev-26.4-{date}-{short}"),
            ("nightly-26.4", f"nightly-26.3-{date}-{short}"),
            ("nightly-26.4", f"nightly-{date}-{short}"),
            ("nightly", f"nightly-26.4-{date}-{short}"),
            ("nightly-26.4", f"nightly-26x4-{date}-{short}"),
            ("dev-26.4.1", f"dev-26x4x1-{date}-{short}"),
            ("26.4-0.1.0", "26.4-0.1.1"),
        ]
        for tag, also_for in rejected:
            with self.subTest(tag=tag, also_for=also_for), tempfile.TemporaryDirectory() as tmp:
                res = self._run_sign(tag, also_for, Path(tmp))
                self.assertNotEqual(res.returncode, 0, f"unexpectedly accepted tag={tag} also_for={also_for}")
                self.assertIn("nor a stable tag's own", res.stderr)
        bad_primary = [
            ("nightly-026.4", f"nightly-026.4-{date}-{short}"),
            ("nightly-26.04", f"nightly-26.04-{date}-{short}"),
            ("dev-26.4.01", f"dev-26.4.01-{date}-{short}"),
            ("026.4-0.1.0", "026.4-0.1.0"),
            ("26.04-0.1.0", "26.04-0.1.0"),
        ]
        for tag, also_for in bad_primary:
            with self.subTest(tag=tag, also_for=also_for), tempfile.TemporaryDirectory() as tmp:
                res = self._run_sign(tag, also_for, Path(tmp))
                self.assertNotEqual(res.returncode, 0, f"unexpectedly accepted tag={tag} also_for={also_for}")
                self.assertIn("not a valid Sunrise release tag", res.stderr)

    def test_validates_primary_tag_without_also_for(self):
        accepted = [
            "26.4-0.1.0",
            "26.4.1-0.1.0",
            "nightly-26.4",
            "dev-26.4.1",
            "dev-2026-11-21-0c02067",
            f"sdk-{COMMIT}",
            "mod-tool",
            "v1.2.3",
            "launcher@1.0.0",
            "verifier@1.0.0",
        ]
        for tag in accepted:
            with self.subTest(accepted=tag), tempfile.TemporaryDirectory() as tmp:
                dist = Path(tmp)
                res = self._run_sign(tag, "", dist)
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertTrue((dist / "SHA256SUMS.sig").stat().st_size)
                self.assertFalse((dist / "SHA256SUMS.v2.sig").exists())
        rejected = [
            "nightly-026.4",
            "nightly-26.4.1.2",
            "dev-026.4-2026-12-20-0c02067",
            "026.4-0.1.0",
            "26.4.1.2-0.1.0",
            "nightly-bad",
            "dev-bad",
            "sdk-short",
        ]
        for tag in rejected:
            with self.subTest(rejected=tag), tempfile.TemporaryDirectory() as tmp:
                res = self._run_sign(tag, "", Path(tmp))
                self.assertNotEqual(res.returncode, 0, f"unexpectedly accepted tag={tag}")
                self.assertIn("not a valid Sunrise release tag", res.stderr)


if __name__ == "__main__":
    unittest.main()
