"""Run one Sunrise gate job from the sealed Sunny runtime against the staged worktree."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory


POLICY_ROOT = Path(__file__).resolve().parents[2]
PR_INPUT = Path("/run/sunny/sunrise-pr.json")
RUST = "1.99.1"
HOST = "x86_64-unknown-linux-gnu"
WINDOWS = "x86_64-pc-windows-gnu"


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def selection(base, head, metadata):
    if metadata["base"] != base or metadata["head"] != head:
        raise ValueError("PR metadata does not match the staged revision")
    if type(metadata["heavy"]) is not bool or (metadata["body"] is not None and not isinstance(metadata["body"], str)):
        raise ValueError("PR metadata must contain a boolean heavy route and a text or null body")
    if not all(re.fullmatch(r"[0-9a-f]{40}", sha) for sha in (base, head)) or git("rev-parse", "HEAD") != head:
        raise ValueError("expected the exact leased Git checkout")
    subprocess.run(["git", "merge-base", "--is-ancestor", base, head], check=True)
    if metadata["heavy"]:
        return {"rust_required": True, "tooling_required": True}
    sys.path.insert(0, str(POLICY_ROOT))
    from tools.ci import rust_changes

    # Derive gating helper paths from the reviewed workflow before reading candidate sources as data.
    rust_changes.gated_helpers()
    rust_changes.ROOT = Path.cwd()
    return rust_changes.selections(rust_changes.changed_entries(base, head))


def run(*argv, env=None):
    print("+", *argv, flush=True)
    return subprocess.run(argv, env=env, check=False).returncode == 0


def py(tool, *args, env=None):
    return run("python3", f"tools/{tool}.py", *args, env=env)


def aggregate(checks):
    results = [check() for check in checks]
    return all(results)


def formatting(rust):
    checks = [lambda: py("ci/check_repository_hygiene")]
    if rust:
        checks += [lambda: py("ci/check_api_boundary", "--source-only"), lambda: py("ci/format_scan")]
    return aggregate(checks)


def lint(rust):
    formatted = formatting(rust)
    if not rust:
        return formatted
    cargo = ("cargo", "clippy", "--locked", "--keep-going")
    native = py("ci/check_warnings", *cargo, "--workspace", "--all-targets")
    server = py("ci/check_warnings", *cargo, "--target-dir", "target/server-lint", "-p", "sunrise-client",
                "-p", "sunrise-game", "-p", "sunrise-mod-host", "--all-targets", "--no-default-features")
    vanilla = subprocess.check_output(
        ["python3", "-c", 'import sys; sys.path.insert(0, "tools"); import lab; print(" ".join(lab.VANILLA_GAME))'],
        text=True,
    ).split()
    extras = py("ci/check_warnings", *cargo, "--target-dir", "target/server-lint", "-p", "sunrise-game",
                "--all-targets", *vanilla)
    boundary = native and py("ci/check_api_boundary", "--generated-root", "target/debug/build")

    sdk_env = os.environ.copy()
    sdk_env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    sdk_env.update(RUSTFLAGS="-C prefer-dynamic", CFLAGS_x86_64_pc_windows_gnu="-Wall -Wextra -Wno-unknown-pragmas")
    sdk = ("cargo", "check", "--keep-going", "--locked", "-p", "sunrise-mod-host", "--lib", "--profile", "release")
    host = py("ci/check_warnings", *sdk, "--target-dir", "target/sdk-check", "--target", HOST, env=sdk_env)
    windows = py("ci/check_warnings", *sdk, "--target-dir", "target/sdk-check-windows", "--target", WINDOWS,
                 "--features", "system-allocator", "--config", "profile.release.lto=false", env=sdk_env)
    return all((formatted, native, server, extras, boundary, host, windows))


def verify_static(rust, tooling, base, body_file):
    checks = [lambda: py("ci/surface_extension_tags", "--check"),
              lambda: py("ci/check_launcher_mirrors", "--base", base, "--pr-body-file", body_file)]
    if rust:
        checks.append(lambda: run("bash", "tools/ci/check_hook_wiring.sh"))
    checks += [lambda: py("check_public_tree"),
               lambda: py("check_public_tree", "--range", f"{base}..HEAD")]
    if rust:
        checks += [lambda: py("sync_upstream", "--check"), lambda: py("check_addresses", "--base", base)]
    checks += [lambda: py("hotspots/check_guards", "--base", base),
               lambda: py("check_mod_vocabulary_state"),
               lambda: py("ci/check_gameplay_layers"),
               lambda: py("ci/check_ignored_test_rows", "--base", base),
               lambda: py("ci/check_unreached_sources"),
               lambda: py("ci/check_port_map_paths", "--base", base)]
    if rust:
        checks.append(lambda: run("cargo", "fetch", "--locked", "--target", HOST) and py("ci/check_extras_features"))
    checks += [lambda: py("ci/check_game_boot_tests"),
               lambda: py("ci/check_process_tests"),
               lambda: py("ci/check_parity_harness_builds"),
               lambda: py("ci/reexec_include_ignored", "--check")]
    if rust:
        checks.append(lambda: py("ci/check_nested_locks"))
    checks.append(lambda: py("ci/check_mod_gpu_access"))
    if rust:
        checks.append(lambda: py("check_layers", "--base", base))
    checks += [lambda: py("hotspots/check_lists"), lambda: py("hotspots/check_stand_ins")]
    if tooling:
        checks += [lambda: run("python3", "-m", "unittest", "discover", "-s", "tests", "-v", "--durations=25"),
                   lambda: run("python3", "-m", "unittest", "discover", "-s", "tools/ci", "-p", "test_prepared_*.py", "-v")]
    return aggregate(checks)


CORE = ("--locked", "--profile", "test", "--workspace", "--lib", "--bins", "--tests")
BUILD_RETRY = r"""
set -eo pipefail
log=$(mktemp)
trap 'rm -f "$log"' EXIT
if cargo test "$@" --no-run --timings 2>&1 | tee "$log"; then
  exit 0
fi
if grep -Eq 'Compile terminated by signal [0-9]+|signal: [0-9]+, SIG[A-Z]+|terminated with signal [0-9]+' "$log"; then
  if cargo test -j1 "$@" --no-run --timings; then
    exit 0
  fi
fi
cargo build --keep-going "$@" || true
exit 1
"""


def verify(rust, base, scratch):
    if not rust:
        return True
    env = os.environ | {"SUNRISE_TEST_RUSTC_WRAPPER": os.environ["RUSTC_WRAPPER"],
                        "RUSTC_WRAPPER": str(Path("tools/ci/test-compile-lock.sh").resolve())}
    built = run("bash", "-c", BUILD_RETRY, "verify-core-build", *CORE, env=env)
    run("python3", "tools/ci/cargo_timings.py", "target/cargo-timings/cargo-timing.html")
    tests = built and run("cc", "-shared", "-fPIC", "-O2", "-Wall", "-Wextra", "-Werror",
                          "tools/ci/network_guard.c", "-o", "target/network_guard.so") and py(
        "ci/run_test_binaries", "--jobs", "3", "--time-limits", "2,5", "--network-guard",
        "target/network_guard.so", "--no-data-skips", "--", "cargo", "test", *CORE)
    stage_env = scratch / "stage.env"
    stage = py("ci/surface_report", "--build-tool", env=os.environ | {"GITHUB_ENV": str(stage_env)})
    surface = False
    if stage:
        key, tool = stage_env.read_text(encoding="utf-8").rstrip("\n").split("=", 1)
        if key != "SUNRISE_STAGE_TOOL" or "\n" in tool:
            raise ValueError("invalid source stage tool output")
        surface = py("ci/surface_report", "--base", base, env=os.environ | {key: tool})
    docs = run("cargo", "test", "--locked", "--no-fail-fast", "--profile", "test", "--workspace", "--doc")
    return all((built, tests, surface, docs))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("job", choices=("changes", "verify-static", "lint", "verify", "format"))
    job = parser.parse_args().job
    try:
        os.environ.update(CI="true", GIT_OPTIONAL_LOCKS="0")
        base = os.environ["SUNNY_BASE"]
        metadata = json.loads(PR_INPUT.read_text(encoding="utf-8"))
        selected = selection(base, os.environ["SUNNY_HEAD"], metadata)
        print("Check selection:", selected, flush=True)
        if job == "changes":
            return 0
        os.environ.update(RUSTUP_TOOLCHAIN=RUST, CARGO_NET_OFFLINE="true", CARGO_BUILD_JOBS="4", RUST_TEST_THREADS="8",
                          CI_JOBS="4", CI_CPUS="8")
        if sys.version_info[:2] != (3, 12):
            raise ValueError("the gate runtime must supply Python 3.12")
        rust, tooling = selected["rust_required"], selected["tooling_required"]
        if rust or job == "verify-static":
            version = subprocess.check_output(["rustc", "--version"], text=True)
            if not version.startswith(f"rustc {RUST} "):
                raise ValueError(f"expected Rust {RUST} in the sealed runtime")
        with TemporaryDirectory(prefix="sunrise-gate-") as directory:
            scratch = Path(directory)
            os.environ.update(RUNNER_TEMP=directory, SCCACHE_SERVER_UDS=str(scratch / "sccache.sock"),
                              RUSTC_WRAPPER=str(Path("tools/ci/compiler-cache.sh").resolve()))
            if job == "format":
                return int(not formatting(rust))
            target = Path("target")
            target.symlink_to(os.environ["CARGO_TARGET_DIR"], target_is_directory=True)
            if (rust or job == "verify-static") and not py("ci/source_mtimes", "target/ci-source-mtimes-v2.json"):
                return 1
            if job == "lint":
                return int(not lint(rust))
            os.environ.update(VK_ICD_FILENAMES="/nonexistent/no-vulkan-in-verify.json",
                              VK_DRIVER_FILES="/nonexistent/no-vulkan-in-verify.json",
                              WGPU_BACKEND="vulkan", SUNRISE_GPU_TESTS_REQUIRE_ADAPTER="1")
            if job == "verify":
                return int(not verify(rust, base, scratch))
            body = scratch / "body.md"
            body.write_text(metadata["body"] or "", encoding="utf-8")
            return int(not verify_static(rust, tooling, base, str(body)))
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        print(f"Sunny gate: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
