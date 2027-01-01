#!/usr/bin/env python3
"""Run every library test, ignored or not, with the prepared vanilla data, against a list of known failures.

Usage: ignored_tests.py SHARD...  (SUNRISE_TEST_RESOURCES points at the prepared 26.3 data)
       ignored_tests.py --needs VARIABLE (--one-process-each | --list) [--jobs N]

A SHARD is a package, or one leg of it written `PACKAGE#NofM` (tools/ci/ignored_shards.py splits the biggest
package so one process does not hold every test's memory). A leg runs the tests whose name hashes to its
number, so every test runs in exactly one leg, and only judges the list's entries for those same tests.
An unqualified sunrise-client-lib runs two such selections consecutively on the same runner, releasing
retained fixture memory between processes without adding a matrix job.

Each package's library tests run with `--include-ignored`: the #[ignore]d ones that need the data, and the
ones that return early without it, which `verify` (no data) passes without checking anything. The packages
in INTEGRATION_TESTS also run their `tests/` integration tests. The job fails when a test fails that
no file in tools/ci/ignored-tests/ lists, when a listed test passes (take it off its file: the lists only
shrink), and when a listed test no longer exists. A test marked `flaky` there
may pass or fail; one marked `harness` is a parity harness's step, run by its harness with the
environment it sets, and is skipped here, as is one marked `manual` (run by hand, by its parent test, or by the
workflow its row names); one marked `needs` reads an input only its parity harness provides
(REFERENCE names the environment variable): without that variable it is refused by name at the start of the
shard, and with it, it runs and must pass; one marked `gpu` needs a graphics adapter and runs only where
the runner has a Vulkan driver (an ICD file), and must pass there.

`needs-plain` is like `needs`, but selects a plain test without `--ignored`.

A row marked `daily` (`PACKAGE TEST TARGET daily REASON`, in `daily-<package>.txt`) is a test moved out of
`verify` into the daily run with `#[ignore = "daily"]` (tools/ci/move_to_daily.py): not a known failure, it must
pass, and its row must name a test that still runs. Daily shards and `daily-rows` require an adapter for GPU
fixtures, including rows with reason `gpu`. Rows with reason `hardware-gpu` are selected only when the Vulkan
probe reports a non-CPU adapter. A package's shard runs the daily rows of the targets it already runs (its
library; every target for the packages in INTEGRATION_TESTS); the shard `daily-rows`
(tools/ci/ignored_shards.py) runs every other daily row: the root workspace's tests are built once with verify's command
(WORKSPACE_TEST_BUILD) and each package's test executables then run with `--ignored --exact TEST...`; a package that
build didn't make, or one in OWN_BUILD, runs `cargo test -p PACKAGE TARGET... -- --ignored --exact TEST...`, from the
package's own workspace (`--locked`).

`--needs VARIABLE --one-process-each` runs the tests marked `needs VARIABLE`, each alone in its own process
(`--list` prints those commands instead), and fails unless every run reports exactly one test passed: a
renamed test would otherwise match nothing and pass. Every test runs, then the step fails if any did.
`--daily-tests PACKAGE TARGET` prints the tests one target's daily rows list, one per line (the Windows daily job
runs sunrise-mod-package's with `-- --ignored --exact`).
`--windows-rows` prints every `windows` daily row as `PACKAGE TARGET TEST`, one per line. With `--run`, it runs
those rows by exact name, one Cargo process per row (windows-runtime-leases.yml). No Linux leg runs or expects them.
`--report FILE` also writes the run's verdict as JSON for the daily run's summary (tools/ci/daily_summary.py): each
problem's package, test identity, kind, panic location and policy file, the tests that passed or were skipped for
lack of a hardware GPU, and the runs that did not complete with why (stopped()). It is written before each run
too, naming that run as in progress, so a job stopped at its time limit still leaves one. It holds only names
and numbers this script prints anyway, never test output.

Every reader refuses a malformed row, a test listed twice, a folder with no rows or with a file other than `*.txt`
and README.md, and a file at the retired single-list path (tools/ci/check_ignored_test_rows.py checks this alone).

Runtime diagnostics expose identities, allowlisted panic categories, the statement that panicked and the parts of
a payload that occur verbatim in the tracked source around it (an assertion's literal message, an expected value
written in the test), never any other assertion payload: the prepared data is Mojang's. Compile/list failures
expose bounded compiler headings.
"""

import argparse
import ctypes
import json
import os
import errno
import io
from contextlib import nullcontext
from functools import lru_cache
import re
import shlex
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time
import zlib
from pathlib import Path
from typing import NamedTuple

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools import lab
from tools.ci import cgroup_telemetry, ignored_shards

ROOT = Path(__file__).resolve().parents[2]

# The environment variable through which a test executable finds the shared libraries beside it.
LIBRARY_PATH = "PATH" if os.name == "nt" else "DYLD_LIBRARY_PATH" if sys.platform == "darwin" else "LD_LIBRARY_PATH"

# One file per topic, read in file-name order (README.md there gives the row format).
POLICY = Path(__file__).with_name("ignored-tests")
POLICY_PATH = "tools/ci/ignored-tests"  # as messages name it
# The single list these files replaced: a file there again fails every reader, naming the folder.
RETIRED = Path(__file__).with_name("ignored-tests-known-failures.txt")
RESULT = re.compile(r"^test (\S+)(?: - should panic)? \.\.\. (ok|FAILED)$")
# libtest's header over a failed test's captured output.
CAPTURE = re.compile(r"^---- (\S+) stdout ----$")
# The boundaries a fixture that reruns this test binary prints around one child's transcript (its libtest report, then
# the log it wrote to stderr): `---- <test>: <case> child output ----` and `... child output end ----`.
CHILD_OUTPUT_START = re.compile(r"^---- (.+) child output ----$")
CHILD_OUTPUT_END = re.compile(r"^---- (.+) child output end ----$")
SUMMARY = re.compile(r"^test result: \S+\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured;")
# Cargo's line as a test executable starts: `Running unittests src/lib.rs (…)`, `Running tests/x.rs (…)`, or a
# target whose source lives in another package's folder (`Running ../sunrise-client/tests/lan_bot.rs (…)`).
TARGET = re.compile(r"^\s+Running (?:unittests )?\S+ \(")
COUNT = re.compile(r"^running (\d+) tests?$")
PANIC = re.compile(r"^thread '([^']+)'.* panicked at (.+):$")
# The Rust runtime's own words when it aborts a process: fixed text, no payload, safe to show.
ABORTS = (
    (re.compile(r"^thread '[^']*'.* has overflowed its stack$"), "stack overflow"),
    (re.compile(r"^thread '[^']*'.* panicked while processing panic"), "a panic while panicking"),
    (re.compile(r"^panicked while panicking"), "a panic while panicking"),
    (re.compile(r"^thread caused non-unwinding panic\. aborting\.$"), "a panic that cannot unwind"),
    (re.compile(r"^panic in a (?:function|destructor) (?:that cannot unwind|during cleanup)"), "a panic that cannot unwind"),
    (re.compile(r"^memory allocation of \d+ bytes failed$"), "a failed memory allocation"),
)
# Packages whose integration tests (`tests/*.rs`) run too, beside their library tests.
INTEGRATION_TESTS = {"sunrise-client"}
LEG = re.compile(r"^(?P<package>[^#]+)#(?P<number>\d+)of(?P<count>\d+)$")
LISTED = re.compile(r"^(\S+): test$")
# A daily row's TARGET: the library, or one binary or integration test (cargo's --bin NAME, --test NAME).
DAILY_TARGET = re.compile(r"^(?:lib|(?:bin|test):[\w-]+)$")
# Why a test is a daily test (CONTRIBUTING.md "CI tiers"): slower than 2 s, or what it needs. `stable-line` is a check
# `verify` runs too, repeated in the daily because a stable release needs a green daily of its commit to hold it.
HARDWARE_GPU_REASON = "hardware-gpu"
DAILY_REASONS = ("slow", "game-boot", "resources", "child-process", "network", "gpu", HARDWARE_GPU_REASON,
                 "windows", "own-sdk", "stable-line")
# A test that needs the daily head's SDK in book-quickstart.yml, not a previous Nightly.
OWN_SDK_REASON = "own-sdk"
# A daily reason for a test whose target compiles only on Windows (`#![cfg(windows)]`): no Linux shard or `daily-rows`
# leg selects or expects it, and the Windows job of windows-runtime-leases.yml runs it (--windows-rows).
WINDOWS_REASON = "windows"
# Who runs a `manual` row's test, never the daily shards: a person, its parent test (a child process it starts), or
# a workflow of .github/workflows/ by file name.
MANUAL_RUNNERS = re.compile(r"^(?:by-hand|subprocess|[\w.-]+\.ya?ml)$")
WORKFLOWS = Path(__file__).resolve().parents[2] / ".github" / "workflows"
ICD_DIRS = ("/usr/share/vulkan/icd.d", "/etc/vulkan/icd.d")
# The largest tracked Rust file read to check a panic location's line: above every source in the tree (the largest
# are near 0.7 MB), so a location in any tracked source of any package is reported, while a blob stays bounded.
SOURCE_BYTES = 2_000_000


def compile_diagnostics(output):
    """List mode never executes tests. Show headings, not source excerpts or arbitrary Cargo output."""
    headings = []
    for line in output.splitlines():
        if re.match(r"^error(?:\[E\d+\])?:", line):
            # Compiler/proc-macro diagnostics can contain resource-derived text even
            # without quotes. Only fixed reason forms cross this boundary.
            code = re.match(r"^error(\[E\d+\])?:", line)[1] or ""
            reason = line.split(":", 1)[1].strip()
            safe = reason if reason in {
                "mismatched types", "type annotations needed", "unexpected closing delimiter",
                "unclosed delimiter", "expected item, found keyword", "aborting due to previous error",
            } else "custom diagnostic payload withheld"
            if reason.startswith("linking with "):
                safe = "linker failure; command/output withheld"
                if status := re.search(r"(?:^|: )exit status: (\d{1,5})(?:\D|$)", reason):
                    safe += f"; exit status={status[1]}"
            elif reason.startswith("failed to run custom build command for "):
                safe = "custom build command failure; command/output withheld"
            headings.append(f"error{code}: {safe}")
        elif re.match(r"^\s*--> [\w./-]+:\d+:\d+$", line):
            headings.append(line)
    for line in headings[:20]:
        location = re.match(r"^\s*--> ([\w./-]+):\d+:\d+$", line)
        # A location is published only when it is a tracked source: a generated file's path is the runner's own.
        if location and source_lines(location[1]) is None:
            line, location = "  --> location withheld (not a tracked Rust source)", None
        print("  compiler: " + line[:300] + (" [shortened]" if len(line) > 300 else ""))
        if location:
            panic_source(line.strip()[4:], kind="compiler")
    if len(headings) > 20:
        print(f"  compiler diagnostics truncated: {len(headings) - 20} more headings")
    if not headings:
        print("  no recognized compiler diagnostic; non-diagnostic output withheld")


@lru_cache(maxsize=32)
def source_lines(path):
    """Only immutable tracked Rust blobs, never a working-tree or resource file."""
    if not re.fullmatch(r"crates/[A-Za-z0-9_./-]+\.rs", path):
        return None
    if any(part in ("", ".", "..", "target", ".local") for part in path.split("/")):
        return None
    # ls-tree mode rejects symlinks and bounds blobs before git-show allocates output.
    entry = subprocess.run(["git", "ls-tree", "-l", "HEAD", "--", path],
                           capture_output=True, text=True, errors="replace")
    fields = entry.stdout.split()
    if entry.returncode or len(fields) != 5 or fields[0] not in ("100644", "100755") or fields[1] != "blob":
        return None
    if not fields[3].isdigit() or int(fields[3]) > SOURCE_BYTES:
        return None
    blob = subprocess.run(["git", "show", f"HEAD:{path}"], capture_output=True, text=True, errors="replace")
    return blob.stdout.splitlines() if blob.returncode == 0 else None


def panic_source(location, kind="panic"):
    found = re.fullmatch(r"(.+\.rs):(\d+):(\d+)", location)
    lines = source_lines(found[1]) if found else None
    if lines is None or not 1 <= int(found[2]) <= len(lines):
        print(f"  {kind} source unavailable (not a bounded tracked Rust location)")
        return
    line = lines[int(found[2]) - 1]
    # Prefix and escape controls so checked-in text cannot inject workflow commands.
    line = line.encode("unicode_escape").decode("ascii")
    print(f"  {kind} source: " + line[:300] + (" [shortened]" if len(line) > 300 else ""))


def has_vulkan():
    """Whether this machine has a Vulkan driver for wgpu to find."""
    return bool(os.environ.get("VK_DRIVER_FILES") or os.environ.get("VK_ICD_FILENAMES")) or any(
        Path(d).is_dir() and any(Path(d).glob("*.json")) for d in ICD_DIRS
    )


# The system Vulkan loader, by platform: the adapter line below reads it directly, with no `vulkaninfo`.
VULKAN_LOADERS = ("vulkan-1.dll",) if os.name == "nt" else (
    ("libvulkan.1.dylib", "libMoltenVK.dylib") if sys.platform == "darwin" else ("libvulkan.so.1",))
VULKAN_DEVICE_TYPES = ("other", "integrated-gpu", "discrete-gpu", "virtual-gpu", "cpu")
VULKAN_MAX_ADAPTERS = 4
# The probe runs in a child process: a driver that crashes or hangs in vkCreateInstance must not take this runner with it,
# and one that floods stdout is killed once it has written more than VULKAN_PROBE_MAX_BYTES, never buffered whole.
VULKAN_PROBE_TIMEOUT = 10
VULKAN_PROBE_MAX_BYTES = 64 * 1024
# The path comes through argv, so no quoting of it (a Windows backslash) can break the `-c` text.
VULKAN_PROBE_SCRIPT = "import sys; sys.path.insert(0, sys.argv[1]); from tools.ci import ignored_tests; print('\\n'.join(ignored_tests._probe_vulkan_adapters()))"
VULKAN_UNAVAILABLE_TAGS = frozenset({"loader-missing", "instance-init-failed", "no-physical-devices", "query-failed",
                                     "probe-timed-out", "probe-crashed", "probe-output-capped"})
# What vulkan_adapter_line prints; anything else a driver writes to the child's stdout is dropped.
VULKAN_ADAPTER_LINE = re.compile(r"^vulkan adapter\[[0-3]\]: name=[\x20-\x7e]{1,80} type=(?P<type>[a-z-]+) api=\d+\.\d+\.\d+ max_storage_buffer_binding_size=\d+ \(\d+ MiB\) max_storage_buffers_per_shader_stage=\d+ max_texture_dimension_2d=\d+$")


def vulkan_adapter_line(index, properties):
    """One adapter's line from its `VkPhysicalDeviceProperties` bytes (Vulkan 1.0 layout, 64-bit): the device name
    reduced to printable ASCII, its type and API version, and the limits wgpu reads as
    `max_storage_buffer_binding_size`, `max_storage_buffers_per_shader_stage` and `max_texture_dimension_2d`."""
    api = struct.unpack_from("<I", properties, 0)[0]
    kind = struct.unpack_from("<I", properties, 16)[0]
    raw = properties[20:276].split(b"\0", 1)[0]
    name = " ".join(bytes(b if 0x20 <= b <= 0x7e else 0x20 for b in raw).decode("ascii").split())[:80] or "unknown"
    max_tex_2d = struct.unpack_from("<I", properties, 300)[0]
    storage_bytes = struct.unpack_from("<I", properties, 324)[0]
    per_stage_storage = struct.unpack_from("<I", properties, 372)[0]
    return (f"vulkan adapter[{index}]: name={name} "
            f"type={VULKAN_DEVICE_TYPES[kind] if kind < len(VULKAN_DEVICE_TYPES) else 'unknown'} "
            f"api={(api >> 22) & 0x7f}.{(api >> 12) & 0x3ff}.{api & 0xfff} "
            f"max_storage_buffer_binding_size={storage_bytes} ({storage_bytes // (1024 * 1024)} MiB) "
            f"max_storage_buffers_per_shader_stage={per_stage_storage} max_texture_dimension_2d={max_tex_2d}")


def _probe_vulkan_adapters():
    """In this process: one line per Vulkan adapter (at most VULKAN_MAX_ADAPTERS), or one `unavailable (reason)` line.
    Only fixed tags are reported on failure, never an exception's text or a host path; it never raises. A driver
    can still crash or hang it: vulkan_adapter_summaries runs it in a child process."""
    for name in VULKAN_LOADERS:
        try:
            loader = ctypes.CDLL(name)
            break
        except OSError:
            pass
    else:
        return ["vulkan adapter: unavailable (loader-missing)"]

    class ApplicationInfo(ctypes.Structure):
        _fields_ = [("sType", ctypes.c_uint32), ("pNext", ctypes.c_void_p), ("pApplicationName", ctypes.c_char_p),
                    ("applicationVersion", ctypes.c_uint32), ("pEngineName", ctypes.c_char_p),
                    ("engineVersion", ctypes.c_uint32), ("apiVersion", ctypes.c_uint32)]

    class InstanceCreateInfo(ctypes.Structure):
        _fields_ = [("sType", ctypes.c_uint32), ("pNext", ctypes.c_void_p), ("flags", ctypes.c_uint32),
                    ("pApplicationInfo", ctypes.c_void_p), ("enabledLayerCount", ctypes.c_uint32),
                    ("ppEnabledLayerNames", ctypes.c_void_p), ("enabledExtensionCount", ctypes.c_uint32),
                    ("ppEnabledExtensionNames", ctypes.c_void_p)]

    instance = ctypes.c_void_p()
    created = False
    try:
        for function, arguments, result in (
                ("vkCreateInstance", 3, ctypes.c_int32), ("vkDestroyInstance", 2, None),
                ("vkEnumeratePhysicalDevices", 3, ctypes.c_int32), ("vkGetPhysicalDeviceProperties", 2, None)):
            getattr(loader, function).argtypes = [ctypes.c_void_p] * arguments
            getattr(loader, function).restype = result
        application = ApplicationInfo(sType=0, apiVersion=1 << 22)
        info = InstanceCreateInfo(sType=1, pApplicationInfo=ctypes.addressof(application))
        if loader.vkCreateInstance(ctypes.byref(info), None, ctypes.byref(instance)) != 0:
            return ["vulkan adapter: unavailable (instance-init-failed)"]
        created = True
        count = ctypes.c_uint32(0)
        if loader.vkEnumeratePhysicalDevices(instance, ctypes.byref(count), None) < 0:
            return ["vulkan adapter: unavailable (query-failed)"]
        if count.value == 0:
            return ["vulkan adapter: unavailable (no-physical-devices)"]
        count.value = min(count.value, VULKAN_MAX_ADAPTERS)
        devices = (ctypes.c_void_p * VULKAN_MAX_ADAPTERS)()
        # A result above zero (VK_INCOMPLETE: more adapters than the bound) still filled the array.
        if loader.vkEnumeratePhysicalDevices(instance, ctypes.byref(count), devices) < 0:
            return ["vulkan adapter: unavailable (query-failed)"]
        lines = []
        for index in range(min(count.value, VULKAN_MAX_ADAPTERS)):
            properties = ctypes.create_string_buffer(1024)
            loader.vkGetPhysicalDeviceProperties(devices[index], properties)
            lines.append(vulkan_adapter_line(index, properties.raw))
        return lines
    except Exception:
        return ["vulkan adapter: unavailable (query-failed)"]
    finally:
        if created:
            try:
                loader.vkDestroyInstance(instance, None)
            except Exception:
                pass


def vulkan_adapter_summaries():
    """_probe_vulkan_adapters in a child process, bounded in time by VULKAN_PROBE_TIMEOUT and in memory by
    VULKAN_PROBE_MAX_BYTES of its stdout: its adapter lines, or one `unavailable (tag)` line. The child's stderr,
    stray stdout and exceptions are never shown; it never raises. A reader thread (not `select`, which cannot watch
    a pipe on Windows) keeps the wait bounded, and the child is killed and reaped when it times out or hits the cap."""
    process = reader = None
    chunks = []
    capped = False

    def read_output():
        nonlocal capped
        total = 0
        try:
            while chunk := process.stdout.read(4096):
                if total + len(chunk) > VULKAN_PROBE_MAX_BYTES:
                    capped = True
                    process.kill()
                    break
                chunks.append(chunk)
                total += len(chunk)
        except Exception:
            pass

    def reap():
        try:
            process.kill()
            process.wait(timeout=1)
        except Exception:
            pass

    try:
        process = subprocess.Popen([sys.executable, "-c", VULKAN_PROBE_SCRIPT, str(ROOT)], stdin=subprocess.DEVNULL,
                                   stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        deadline = time.monotonic() + VULKAN_PROBE_TIMEOUT
        reader = threading.Thread(target=read_output, daemon=True)
        reader.start()
        reader.join(max(0.0, deadline - time.monotonic()))
        if reader.is_alive():
            reap()
            reader.join(timeout=1)
            return ["vulkan adapter: unavailable (probe-timed-out)"]
        if capped:
            reap()
            return ["vulkan adapter: unavailable (probe-output-capped)"]
        process.wait(timeout=max(0.0, deadline - time.monotonic()))
    except subprocess.TimeoutExpired:
        reap()
        return ["vulkan adapter: unavailable (probe-timed-out)"]
    except Exception:
        if process is not None:
            reap()
        return ["vulkan adapter: unavailable (query-failed)"]
    finally:
        # Closing the pipe under a reader still inside read() would race it.
        if process is not None and not (reader is not None and reader.is_alive()):
            try:
                process.stdout.close()
            except Exception:
                pass
    if process.returncode != 0:
        return ["vulkan adapter: unavailable (probe-crashed)"]
    adapters = []
    for line in b"".join(chunks).decode("utf-8", errors="replace").splitlines():
        if VULKAN_ADAPTER_LINE.match(line):
            adapters.append(line)
            if len(adapters) == VULKAN_MAX_ADAPTERS:
                break
        elif (unavailable := re.fullmatch(r"vulkan adapter: unavailable \(([a-z-]+)\)", line)) \
                and unavailable[1] in VULKAN_UNAVAILABLE_TAGS:
            return [line]
    return adapters or ["vulkan adapter: unavailable (query-failed)"]


def has_hardware_vulkan(summaries):
    """Whether the probe reported a Vulkan adapter that is not a CPU device."""
    return any(match["type"] != "cpu" for line in summaries if (match := VULKAN_ADAPTER_LINE.fullmatch(line)))


def parse_shard(shard):
    """(package, leg number or None, leg count or None) of a shard argument."""
    found = LEG.match(shard)
    if not found:
        return shard, None, None
    number, count = int(found["number"]), int(found["count"])
    if not 1 <= number <= count:
        sys.exit(f"{shard}: leg {number} of {count} doesn't exist")
    return found["package"], number, count


# Each sunrise-client half runs its tests as this many test processes, one after another: one process for all of a
# half's ~2,700 tests grew past the runner's 32 GiB (the dry-run daily 44022251929 killed both halves; on ovh-rise5
# the test process alone went from 1.6 to 6.3 GiB over its first 465 tests). A fresh process per batch starts empty.
CLIENT_BATCHES = 4


def in_leg(test, number, count):
    """Whether `test` belongs to leg `number` of `count` (every test to exactly one leg; all, with no legs)."""
    return number is None or zlib.crc32(test.encode()) % count == number - 1


class Row(NamedTuple):
    package: str
    test: str
    reference: str
    mark: str | None
    file: str  # `ignored-tests/<topic>.txt`, for messages
    reason: str | None = None  # a `daily` row's reason; its REFERENCE is its target


def listed_entries():
    """Every row of the policy files, in file-name order; exits on a malformed row or a test listed twice."""
    if RETIRED.exists():
        sys.exit(f"tools/ci/{RETIRED.name} is retired: write its rows into {POLICY_PATH}/<topic>.txt "
                 f"(one file per policy or tracked failure; {POLICY_PATH}/README.md gives the format)")
    if not POLICY.is_dir():
        sys.exit(f"{POLICY_PATH}/ is missing: it holds the ignored-test policy rows")
    if stray := sorted(path.name for path in POLICY.iterdir() if path.suffix != ".txt" and path.name != "README.md"):
        sys.exit(f"{POLICY_PATH}/ holds only <topic>.txt files and README.md; not read: {', '.join(stray)}")
    seen = {}
    rows = []
    for path in sorted(POLICY.glob("*.txt")):
        file = f"{POLICY_PATH}/{path.name}"
        for number, text in enumerate(path.read_text().splitlines(), 1):
            line = text.split(" # ", 1)[0].split()
            if not line or line[0].startswith("#"):
                continue
            if line[3:4] == ["manual"]:
                if (len(line) != 4 or not MANUAL_RUNNERS.match(line[2]) or " # " not in text
                        or not text.split(" # ", 1)[1].strip()):
                    sys.exit(f"{file}:{number}: expected `PACKAGE TEST WHO manual # WHY`, WHO `by-hand`, `subprocess` "
                             "or a workflow file name, and WHY saying why it never runs in the daily shards")
                if MANUAL_RUNNERS.match(line[2]) and line[2].endswith((".yml", ".yaml")) and not (WORKFLOWS / line[2]).is_file():
                    sys.exit(f"{file}:{number}: no workflow .github/workflows/{line[2]}")
            elif line[3:4] == ["daily"]:
                if len(line) != 5 or not DAILY_TARGET.match(line[2]) or line[4] not in DAILY_REASONS:
                    sys.exit(f"{file}:{number}: expected `PACKAGE TEST TARGET daily REASON`, TARGET `lib`, "
                             f"`bin:NAME` or `test:NAME`, REASON one of {', '.join(DAILY_REASONS)}")
            elif len(line) < 3 or line[3:] not in ([], ["flaky"], ["harness"], ["gpu"], ["needs"], ["needs-plain"]):
                sys.exit(f"{file}:{number}: expected `PACKAGE TEST REFERENCE [flaky|harness|gpu|needs|needs-plain|daily|manual]`")
            if (line[0], line[1]) in seen:
                sys.exit(f"{file}:{number}: {line[0]} {line[1]} is already listed in {seen[line[0], line[1]]}; "
                         "a test belongs to one file")
            seen[line[0], line[1]] = f"{file}:{number}"
            rows.append(Row(line[0], line[1], line[2], line[3] if len(line) > 3 else None, file,
                            line[4] if len(line) > 4 else None))
    if not rows:
        sys.exit(f"{POLICY_PATH}/ has no rows")
    return rows


def known_failures():
    """(package, test) -> its mark (None, "flaky", "harness", "gpu" or "manual"), from the policy files: the tests a
    shard judges by their row, as a known failure (None, flaky, gpu) or by skipping them (harness, manual)."""
    return {(row.package, row.test): row.mark for row in listed_entries()
            if row.mark not in {"needs", "needs-plain", "daily"}}


def daily_rows():
    """The rows marked `daily` that the shards run: tests moved out of verify that the daily run must run and pass.
    Windows-only and own-SDK tests run in their respective jobs rather than a Linux shard."""
    return [row for row in listed_entries() if row.mark == "daily" and not kept_out(row)]


def kept_out(row):
    """Whether this daily row runs in another job, not a Linux shard or the daily-rows leg."""
    return row.reason in {WINDOWS_REASON, OWN_SDK_REASON}


def windows_rows():
    """The `windows` daily rows, in package, target and test order: what the Windows job runs by name."""
    return sorted((row for row in listed_entries() if row.mark == "daily" and row.reason == WINDOWS_REASON),
                  key=lambda row: (row.package, row.reference, row.test))


def daily_tests(package, target):
    """The tests of `package`'s `target` (`lib`, `bin:NAME`, `test:NAME`) that its daily rows list, sorted: what a
    job outside the shards runs with `-- --ignored --exact`, so it runs no other ignored test (a `manual` one)."""
    return sorted(row.test for row in daily_rows() if row.package == package and row.reference == target)


def shard_runs(package, target):
    """Whether `package`'s own shard runs the tests of `target` (`lib`, `bin:NAME`, `test:NAME`)."""
    return package in ignored_shards.SHARDS and (target == "lib" or package in INTEGRATION_TESTS)


@lru_cache(maxsize=None)
def workspace_features(workspace="."):
    """{package: its features as the workspace at `workspace` resolves them}: what its `--workspace` build compiles.

    `cargo test -p PACKAGE` alone resolves only that package's own needs, which leaves out a test behind a feature
    another member turns on (or a target's required-features), so a daily-rows run passes these explicitly."""
    metadata = subprocess.run(["cargo", "metadata", "--format-version", "1"], capture_output=True, text=True,
                              check=True, cwd=ROOT / workspace)
    data = json.loads(metadata.stdout)
    names = {package["id"]: package["name"] for package in data["packages"]}
    members = set(data["workspace_members"])
    return {names[node["id"]]: sorted(node["features"]) for node in data["resolve"]["nodes"] if node["id"] in members}


def daily_rows_groups(rows):
    """The daily rows no package shard runs, as {(package, target): [test, ...]}: the `daily-rows` shard's runs."""
    groups = {}
    for row in rows:
        if not shard_runs(row.package, row.reference) and not kept_out(row):
            groups.setdefault((row.package, row.reference), []).append(row.test)
    return {key: sorted(tests) for key, tests in sorted(groups.items())}


def harness_inputs():
    """(package, test) -> the environment variable it reads that only its parity harness provides."""
    return {(row.package, row.test): row.reference for row in listed_entries() if row.mark in {"needs", "needs-plain"}}


def needs_commands(variable, jobs=None):
    """One exact `cargo test` command per test marked `needs variable`."""
    j = [f"-j{jobs}"] if jobs else []
    commands = [
        ["cargo", "test", *j, "-p", row.package, "--lib", "--", *(["--ignored"] if row.mark == "needs" else []), "--exact", row.test]
        for row in listed_entries() if row.mark in {"needs", "needs-plain"} and row.reference == variable
    ]
    if not commands:
        sys.exit(f"no `needs` row in {POLICY_PATH}/ names {variable}")
    return commands


def write_report(path, report):
    """The daily summary's hand-off (--report): identities, locations and policy only."""
    if path:
        Path(path).write_text(json.dumps(report, indent=1, sort_keys=True) + "\n")


def run_one_process_each(variable, jobs=None):
    """Run each test that needs `variable` alone and require exactly one passing test per process."""
    if not os.environ.get(variable):
        sys.exit(f"{variable} is unset: these tests need it")
    failed = []
    for command in needs_commands(variable, jobs):
        code, output = run_exact_command(command, show_output=True)
        lines = output.splitlines()
        passed = any(line.startswith("test result: ok. 1 passed;") for line in lines)
        if code or not passed:
            print(f"::error::expected 1 passing test from: {shlex.join(command)}", flush=True)
            failed.append(command)
    print(f"{variable}: {len(failed)} of the runs failed" if failed else f"{variable}: every run passed its one test")
    return 1 if failed else 0


def run_exact_command(command, *, show_output=False):
    """Run one exact selection and return its exit status and combined output, optionally streaming it."""
    print(f"$ {shlex.join(command)}", flush=True)
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
    lines = []
    for line in process.stdout:
        if show_output:
            print(line, end="", flush=True)
        lines.append(line)
    return process.wait(), "".join(lines)


def run_windows_rows(report=None):
    """Run every Windows-only row alone. Report named failures separately from build or process failures."""
    verdict = {"windows_rows": True, "problems": [], "passed": [], "incomplete": []}
    for row in windows_rows():
        command = ["cargo", "test", "--no-fail-fast", "--release", "--locked", "-p", row.package,
                   "--test", row.reference.removeprefix("test:"), "--", "--ignored", "--exact", row.test]
        code, output = run_exact_command(command)
        entry = {"package": row.package, "test": safe_identity(row.test)}
        lines = output.splitlines()
        results = [match[2] for line in lines if (match := RESULT.fullmatch(line)) and match[1] == row.test]
        if code == 0 and results == ["ok"] and any(line.startswith("test result: ok. 1 passed;") for line in lines):
            verdict["passed"].append(entry)
            print(f"{row.package} {entry['test']}: passed")
        elif "FAILED" in results:
            _panic_locations.clear()
            failure_diagnostics(output)
            verdict["problems"].append({**entry, "kind": "failed", "panic": _panic_locations.get(row.test),
                                        "policy": row.file})
            print(f"::error::{row.package} {entry['test']}: test failed (cargo exit {code})")
        elif code == 0:
            verdict["problems"].append({**entry, "kind": "no-longer-runs", "panic": None, "policy": row.file})
            print(f"::error::{row.package} {entry['test']}: expected one passing test, but it did not report a pass")
        else:
            reason = "failed without a failed test"
            verdict["incomplete"].append({"shard": row.package, "reason": reason, "cargo_exit": code})
            print(f"::error::{row.package} {entry['test']}: {reason} (cargo exit {code})")
            compile_diagnostics(output)
    write_report(report, verdict)
    return int(bool(verdict["problems"] or verdict["incomplete"]))


# Budgets include UTF-8 newlines; summary metadata is outside the payload budget.
FAILURE_BYTES = 500
FAILURE_TOTAL_BYTES = 128_000
DIAGNOSTIC_LINES = 100_000
DIAGNOSTIC_LINE_CHARS = 4096
DIAGNOSTIC_CONTEXTS = 4096
_active_budget = None
# Each failed test's tracked panic location (`path:line:col`) from the last failure_diagnostics, for --report.
_panic_locations = {}


def thread_identity(name):
    """A thread's name as a test identity, a short plain name (`Server thread`), or withheld."""
    if "::" in name:
        return f"test {safe_identity(name)}"
    if re.fullmatch(r"[A-Za-z0-9 <>_.-]{1,40}", name):
        return f"thread '{name}'"
    return "a thread (name withheld)"


# The longest test identity shown: above every test path in the tree (the longest are near 160 characters), so a
# real name is never cut, while a line that only looks like one cannot carry an unbounded payload.
IDENTITY_CHARS = 300


def safe_identity(name):
    # Rust path segments only, not arbitrary libtest payloads or GitHub tokens, and bounded in length.
    if len(name) > IDENTITY_CHARS:
        return f"identity withheld (longer than {IDENTITY_CHARS} characters)"
    if re.fullmatch(r"(?:r#)?[^\W\d]\w*(?:::(?:r#)?[^\W\d]\w*)*", name) and not re.search(
            r"(?:gh[pousr]_|github_pat_|token|secret)", name, re.IGNORECASE):
        return name
    return "identity withheld (unclassified test name)"


@lru_cache(maxsize=1)
def tracked_rust_paths():
    listing = subprocess.run(["git", "ls-tree", "-rl", "HEAD", "--", "crates"],
                             capture_output=True, text=True, errors="replace")
    paths = set()
    if listing.returncode == 0:
        for line in listing.stdout.splitlines():
            fields = line.split()
            if (len(fields) == 5 and fields[0] in ("100644", "100755") and
                    fields[1] == "blob" and fields[3].isdigit() and int(fields[3]) <= SOURCE_BYTES and
                    re.fullmatch(r"crates/[A-Za-z0-9_./-]+\.rs", fields[4]) and
                    not any(part in ("", ".", "..", "target", ".local") for part in fields[4].split("/"))):
                paths.add(fields[4])
    return paths


# What an `Err` names, never what it says: only a std::io::Error Debug value (`Os { code, kind, .. }`,
# `Kind(..)`, `Custom { kind, .. }`) names anything here: its shape, an io::ErrorKind from std's list and an OS
# error code. Quoted strings inside it are removed before any field is read; any other payload (a string, an
# unquoted message, another error type) names nothing. Messages, values and paths stay withheld.
IO_ERROR_SHAPE = re.compile(r"^(Os|Simple|SimpleMessage|Custom|Kind)\s*[({]")
IO_ERROR_KINDS = frozenset("""
    NotFound PermissionDenied ConnectionRefused ConnectionReset HostUnreachable NetworkUnreachable
    ConnectionAborted NotConnected AddrInUse AddrNotAvailable NetworkDown BrokenPipe AlreadyExists WouldBlock
    NotADirectory IsADirectory DirectoryNotEmpty ReadOnlyFilesystem StaleNetworkFileHandle InvalidInput
    InvalidData TimedOut WriteZero StorageFull NotSeekable QuotaExceeded FileTooLarge ResourceBusy
    ExecutableFileBusy Deadlock CrossesDevices TooManyLinks InvalidFilename ArgumentListTooLong Interrupted
    Unsupported UnexpectedEof OutOfMemory InProgress Other Uncategorized
""".split())
QUOTED = re.compile(r'"(?:[^"\\]|\\.)*"')
ERROR_KIND = re.compile(r"(?:\bkind: |^Kind\()([A-Z][A-Za-z]{0,63})\b")
OS_ERROR = re.compile(r"^Os \{ code: (\d{1,5})\b")


def unwrap_error_shape(value):
    """`kind ...` for a std::io::Error Debug value, or None when the payload is anything else."""
    if not (shape := IO_ERROR_SHAPE.match(value)):
        return None
    fields = QUOTED.sub('""', value)
    kinds = [shape[1]]
    if (kind := ERROR_KIND.search(fields)) and kind[1] in IO_ERROR_KINDS:
        kinds.append(kind[1])
    if code := OS_ERROR.match(fields):
        kinds.append(f"os error {int(code[1])} {errno.errorcode.get(int(code[1]), 'unknown')}")
    return "kind " + ", ".join(kinds)


def bounded_record(record, remaining):
    raw = record.encode("utf-8")
    shortened = len(raw) > FAILURE_BYTES
    if shortened:
        marker = b" [shortened: per-test byte budget]\n"
        raw = raw[:max(0, FAILURE_BYTES - len(marker))].decode("utf-8", errors="ignore").encode("utf-8") + marker
    if len(raw) > remaining[0]:
        return False, False
    print(raw.decode("utf-8"), end="")
    remaining[0] -= len(raw)
    return True, shortened


# How far around a panic's tracked source line its own text is looked for (public_text): an assertion and its
# message span a few lines after the reported line.
PUBLIC_WINDOW = (2, 12)
PUBLIC_CHARS = 120

# A subprocess compiler failure can appear in a test panic. Its bounded error codes are
# diagnostic categories; the text, paths and source excerpts are still private payloads.
RUSTC_ERROR = re.compile(r"^error\[(E[0-9]{4})\]:")


def public_text(text, path, line):
    """`text` when it is provably the checkout's own source: it occurs verbatim in the tracked source around the
    panic's line, so it carries nothing a test computed or read (no prepared data). An assertion's literal message, an
    expected value written in the test, a stringified condition; never a value that is not in the source. None
    otherwise, or when the source is not a bounded tracked blob."""
    text = text.strip()
    if not text or len(text) > PUBLIC_CHARS or any(ord(char) < 32 or 127 <= ord(char) <= 159 for char in text):
        return None
    lines = source_lines(path) if path in tracked_rust_paths() else None
    if lines is None:
        return None
    window = lines[max(0, line - 1 - PUBLIC_WINDOW[0]):line + PUBLIC_WINDOW[1]]
    squeeze = lambda value: re.sub(r"\s+", " ", value)
    return text if squeeze(text) in squeeze(" ".join(window)) else None


def assertion_source(path, line):
    """The source statement that panicked, from its tracked line until it closes (`;`), bounded: public code."""
    lines = source_lines(path) if path in tracked_rust_paths() else None
    if lines is None or not 1 <= line <= len(lines):
        return None
    parts = []
    for text in lines[line - 1:line - 1 + PUBLIC_WINDOW[1]]:
        parts.append(text.strip())
        if text.rstrip().endswith(";"):
            break
    statement = " ".join(parts).encode("unicode_escape").decode("ascii")
    return statement[:PUBLIC_CHARS] + (" [shortened]" if len(statement) > PUBLIC_CHARS else "")


def failure_diagnostics(output, remaining=None):
    """One record per failed result occurrence, including repeated names across targets.

    Panic contexts use libtest's name model. Within the first failed-test capture kept for a name (libtest's
    `---- <name> stdout ----` block), its last panic wins: the one the test failed on, after any it caught. Across
    targets the first kept context wins for every occurrence of the name, and so does the first panic of output
    outside a failed test's capture (a fatal run's). A test that reruns its own executable prints each child's
    libtest report inside that capture, so a passing child's caught panic is read as part of its run and the next
    failing child's nested capture still replaces it. A child that ran with `--nocapture` has no nested capture: its
    panic text follows its report on stderr, so the wrapper brackets the transcript (`---- <name>: <case> child output
    ----`) and inside those boundaries the child's last panic is kept when its report failed and none when it passed,
    while the wrapper's own assertion after them never replaces it.
    Beside the classified reason, a record shows the statement that panicked and any part of the payload (a
    message, an operand) that occurs verbatim in the tracked source around it (public_text): the checkout's own text,
    never a computed or prepared value.
    """
    failures = []
    contexts = {}
    context = []
    aborts = []
    panic_reason_pending = False
    thread_name = None
    # Collect compiler codes only after a panic that already exposed a tracked message, or one whose payload starts as
    # rustc's own output does.
    compiler_codes = {}
    pending_codes = None
    # Which captured-output block a line is in (a result line, libtest's capture header or a child transcript's
    # boundary starts the next), the test whose failed-test capture the output is inside (None outside one), and the
    # block each kept context came from.
    block = 0
    outer = None
    kept_block = {}
    # A test that reruns its own executable prints the child's libtest report inside its own capture: its `running N
    # tests` after a capture began, then a failed result and capture header for that same name. `child_parent` is the
    # capture active at that `running`, `child_failed` the name the child reported failed, and `nested_block` the block
    # of its nested capture, whose panic replaces the wrapper's. `in_child` is the child run being read: its summary
    # ends the run while the enclosing capture stays, so the next child's report is read as a child too.
    child_parent = None
    child_failed = None
    nested_block = None
    in_child = False
    # Such a fixture brackets each child's transcript because it prints the child's stdout report before the log the
    # child wrote to stderr (its `--nocapture` panic text): `in_child_transcript` is that block, and `child_ok` its
    # report's verdict (None before the report, and for a child that died without one). A passing child's contained
    # panic is not this wrapper's failure, and a failing child's last panic is the one it died on.
    in_child_transcript = False
    child_ok = None
    # The tracked (path, line) of the current panic, and whether its `left:`/`right:` operand lines may follow.
    where = None
    operands_pending = False
    skipped_lines = 0
    skipped_contexts = 0
    stream = io.StringIO(output)
    for index, line in enumerate(stream):
        if index >= DIAGNOSTIC_LINES:
            skipped_lines += 1 + sum(1 for _ in stream)
            break
        if len(line) > DIAGNOSTIC_LINE_CHARS:
            skipped_lines += 1
            panic_reason_pending = False
            continue
        line = line.rstrip("\r\n")
        # A fixture that reruns this test binary brackets one child's transcript: everything inside is that child's, so
        # a panic there is read as the child's and never as the wrapper's own assertion.
        if start := CHILD_OUTPUT_START.match(line):
            if outer is not None and start[1].startswith(f"{outer}: "):
                in_child_transcript, child_ok = True, None
                block += 1
            continue
        if CHILD_OUTPUT_END.match(line):
            if in_child_transcript:
                in_child_transcript, child_ok = False, None
                in_child, child_parent, child_failed, nested_block = False, None, None, None
                block += 1
            continue
        abort = next((label for pattern, label in ABORTS if pattern.match(line.strip())), None)
        if abort:
            thread = re.match(r"thread '([^']*)'", line.strip())
            # The Rust runtime aborts (SIGABRT, signal 6) after each of these messages.
            abort = f"(signal 6: {abort})" + (f" on {thread_identity(thread[1])}" if thread else
                                              "; fatal thread unknown, see the last started tests below")
            if abort not in aborts:
                aborts.append(abort)
        panic = PANIC.match(line)
        if RESULT.match(line) or SUMMARY.match(line) or TARGET.match(line) or panic:
            panic_reason_pending = operands_pending = False
            pending_codes = None
        summary = SUMMARY.match(line)
        target = TARGET.match(line)
        if COUNT.match(line) and outer is not None:
            in_child = True
            child_parent, child_failed, nested_block = outer, None, None
        elif summary or target:
            # A child's summary ends only its run: the enclosing capture is still being read, so a later child's
            # `running N tests` (and its failed result) belong to the same wrapper. A summary outside a child run or
            # a new target ends the capture itself.
            if target or not in_child:
                outer = None
            if target:
                # A new target ends a transcript whose child was killed before its end boundary: a report that only
                # said `ok` must not silence the next target's own panics.
                in_child_transcript, child_ok = False, None
            elif in_child_transcript and summary:
                # The report ends the child's libtest run, not its transcript: the panic text it wrote to stderr
                # (`--nocapture`) follows it, inside the fixture's boundaries.
                child_ok = summary[2] == "0"
            if target or not in_child_transcript:
                in_child = False
                child_parent, child_failed, nested_block = None, None, None
        if pending_codes is not None and len(pending_codes) < 3 and (code := RUSTC_ERROR.match(line)):
            if code[1] not in pending_codes:
                pending_codes.append(code[1])
        if operands_pending and (operand := re.match(r"^\s*(left|right): (.*)$", line)):
            shown = public_text(operand[2], *where)
            context.append(f"  {operand[1]}: {shown}" if shown else
                           f"  {operand[1]}: withheld (not text of the tracked source)")
            continue
        if panic_reason_pending and line.strip():
            context[:] = [item for item in context if item != "  panic reason missing from captured output"]
            # No free-form panic text or assertion operands cross the resource boundary.
            reason = next((label for prefix, label in (
                ("assertion `left == right` failed", "assertion equality failed"),
                ("assertion `left != right` failed", "assertion inequality failed"),
                ("assertion failed:", "assertion condition failed"),
                ("called `Result::unwrap()`", "Result::unwrap on an error"),
                ("called `Option::unwrap()`", "Option::unwrap on None"),
                ("index out of bounds", "index out of bounds"),
                ("attempt to", "arithmetic failure"),
            ) if line.strip().startswith(prefix)), "custom panic")
            # A test that compiles a generated program panics with rustc's own output: its codes are categories.
            compiler = RUSTC_ERROR.match(line.strip())
            if compiler:
                reason = "rustc could not compile a test program"
            withheld_text = "payload withheld (resource privacy)"
            if reason == "Result::unwrap on an error":
                if shape := unwrap_error_shape(line.strip().split(" value: ", 1)[-1]):
                    reason += f" ({shape})"
                    withheld_text = "rest of payload withheld (resource privacy)"
            if arithmetic := re.fullmatch(r"attempt to ((?:add|subtract|multiply|divide|negate|shift left|shift right) with overflow|(?:divide|calculate the remainder) by zero)", line.strip()):
                reason = "attempt to " + arithmetic[1]
            message = None
            if where and reason in ("assertion equality failed", "assertion inequality failed"):
                message = line.strip().split("failed: ", 1)[1] if "failed: " in line else None
            elif where and reason in ("assertion condition failed", "custom panic"):
                message = line.strip()
            if compiler and context is contexts.get(thread_name):
                context.append(f"  panic reason: {reason}; {withheld_text}")
                pending_codes = compiler_codes[thread_name] = [compiler[1]]
            elif shown := (public_text(message, *where) if message else None):
                context.append(f"  panic reason: {reason}; message: {shown}")
                if context is contexts.get(thread_name):
                    pending_codes = compiler_codes[thread_name] = []
            else:
                context.append(f"  panic reason: {reason}; {withheld_text}")
            if where and (statement := assertion_source(*where)):
                context.append(f"  panic source: {statement}")
            operands_pending = bool(where) and reason in ("assertion equality failed", "assertion inequality failed")
            panic_reason_pending = False
            continue
        if found := RESULT.match(line):
            if found[2] == "FAILED":
                if child_parent is not None and found[1] == child_parent:
                    child_failed = found[1]
                else:
                    failures.append(found[1])
        header = CAPTURE.match(line)
        # A result line, a summary, a target or a capture header starts the next captured-output block.
        if header or RESULT.match(line) or summary or target:
            block += 1
            if header:
                outer = header[1]
                nested_block = block if child_parent is not None and header[1] == child_parent == child_failed else None
        if panic:
            context = []
            thread_name = panic[1]
            if in_child_transcript:
                # Inside a child's own transcript: the child's last panic is the one it died on (a test that catches
                # one it raises on purpose fails on its last), unless its report says it passed, in which case the
                # contained panic is not this wrapper's failure.
                replace = thread_name == outer
                keep = replace or thread_name not in contexts
                if child_ok is True:
                    replace = keep = False
            else:
                replace = (thread_name in contexts and outer == thread_name
                           and block in (kept_block[thread_name], nested_block))
                keep = replace or thread_name not in contexts
            if replace:
                # A test that catches a panic it raises on purpose (a listener's) fails on its last one: a later
                # panic in the same failed-test capture replaces the earlier. So does a panic in a child's own
                # report embedded in the capture: it is the real failure, the wrapper only names it.
                contexts[thread_name] = context
                kept_block[thread_name] = block
                compiler_codes.pop(thread_name, None)
            elif keep:
                if len(contexts) < DIAGNOSTIC_CONTEXTS:
                    contexts[thread_name] = context
                    kept_block[thread_name] = block
                else:
                    skipped_contexts += 1
                    continue
            location = re.fullmatch(r"(.+\.rs):(\d+):(\d+)", panic[2])
            path = location[1] if location else ""
            if any(ord(char) < 32 or 127 <= ord(char) <= 159 for char in path):
                path = ""
            # An absolute path counts only under this checkout's exact prefix, never a guessed one.
            path = path.replace(os.sep, "/")
            prefix = ROOT.as_posix() + "/"
            if path.startswith(prefix):
                path = path[len(prefix):]
            # Rust cross-crate source paths can contain lexical ../ segments.
            # Never resolve an untrusted path against the filesystem, and never
            # allow a traversal to leave the root, even if it later returns.
            parts = []
            for part in path.split("/"):
                if part == "..":
                    if not parts:
                        parts = []
                        break
                    parts.pop()
                elif part not in ("", "."):
                    parts.append(part)
            path = "/".join(parts) if not path.startswith("/") else ""
            lines = source_lines(path) if path in tracked_rust_paths() else None
            where = None
            operands_pending = False
            if (location and lines is not None and
                    1 <= int(location[2]) <= len(lines) and int(location[3]) >= 1):
                context.append(f"  panicked at {path}:{location[2]}:{location[3]}")
                where = (path, int(location[2]))
            else:
                context.append("  panic location withheld (not a bounded tracked Rust location)")
            context.append("  panic reason missing from captured output")
            panic_reason_pending = True
    for name, codes in compiler_codes.items():
        if codes:
            contexts[name].append(f"  compiler: rustc {', '.join(codes)} (diagnostic text withheld)")
    if remaining is None:
        remaining = [FAILURE_TOTAL_BYTES]
    # What killed the process comes first: a test that libtest reported FAILED ran to its end, so it is never
    # the one that took the process down.
    for abort in aborts:
        print(f"FATAL: process aborted {abort}")
    if aborts and failures:
        print("ordinary failures (the process kept running after them):")
    shown = shortened = missing = withheld = 0
    identities_withheld = locations_withheld = payloads_withheld = reasons_shown = 0
    for name in failures:
        identity = safe_identity(name)
        details = contexts.get(name)
        if details is None:
            # No panic of its own: what panicked on threads that are not tests (a server or worker thread).
            details = []
            for thread, other in contexts.items():
                if "::" not in thread and thread not in failures:
                    details += ["  on a non-test thread:"] + other
            details = details or ["  panic context missing from captured output"]
        missing += any("missing from captured output" in item for item in details)
        withheld += identity != name or any("withheld" in item for item in details)
        identities_withheld += identity != name
        locations_withheld += any("panic location withheld" in item for item in details)
        payloads_withheld += any("payload withheld" in item for item in details)
        reasons_shown += any(item.startswith("  panic reason:") for item in details)
        _panic_locations[name] = next((item.removeprefix("  panicked at ") for item in details
                                       if item.startswith("  panicked at ")), None)
        # The panicking statement goes last: the per-test budget cuts it before an operand.
        details = sorted(details, key=lambda item: item.startswith("  panic source: "))
        record = f"  failed test: {identity}\n" + "\n".join(details) + "\n"
        emitted, cut = bounded_record(record, remaining)
        shown += emitted
        shortened += cut
    if not failures and contexts:
        # No failed test named: every thread's panic, unattributed.
        details = []
        for thread, other in contexts.items():
            details += [f"  panic on {thread_identity(thread)}:"] + other
        emitted, cut = bounded_record("  no failed test named; panics seen:\n" + "\n".join(details) + "\n", remaining)
        shortened += cut
    print(f"failure diagnostics: {shown} shown; {len(failures) - shown} failing tests not shown "
          f"(total byte budget {FAILURE_TOTAL_BYTES}); {shortened} records shortened "
          f"(per-test byte budget {FAILURE_BYTES}); {missing} missing context; {withheld} withheld context/identity; "
          f"{reasons_shown} classified panic reasons; {identities_withheld} identities withheld; "
          f"{locations_withheld} locations withheld; {payloads_withheld} payloads withheld (expected privacy filtering); "
          f"{skipped_lines} lines skipped (line/count bounds; failure count unknown there); "
          f"{skipped_contexts} contexts skipped (retention bound)")


RUNNING_LONG = re.compile(r"^test (\S+) has been running for over 60 seconds$")
# A hung test held its leg until the job's own time limit cancelled the job, and a cancelled job names no test
# (the client halves in daily 44814607973). Each test run stops at this limit instead: GNU timeout ends the run's
# whole process group, the test executable included, and returns TIMED_OUT, so the run is red with the tests still
# running named (libtest's 60 s notices) and the job's later legs still run. The longest leg that finished ran
# 1,424 s (daily 44781526923).
TEST_RUN_LIMIT = 45 * 60
TIMED_OUT = 124


def time_limit():
    """The prefix that stops a test run at TEST_RUN_LIMIT; none without GNU timeout (Windows' `timeout` only waits)."""
    return ["timeout", f"{TEST_RUN_LIMIT}s"] if os.name == "posix" and shutil.which("timeout") else []
CRASH_NAMES = 20
# The job's cgroup (v2): the whole job's memory, compilation and file cache included, as the data-leg lines print it.
CGROUP = Path("/sys/fs/cgroup")
# Why the last run() returned None, for --report: names and numbers only (stopped()).
_stopped = {}
# The results a run that did not complete reported before it stopped (stopped()): each still counts.
_reported = {}


def cgroup_memory():
    """The job cgroup's memory peak and limit in bytes (None where unreadable or unlimited) and its out-of-memory
    kills so far (None where unreadable)."""
    def read(name):
        try:
            return (CGROUP / name).read_text()
        except OSError:
            return ""
    peak, limit = read("memory.peak").strip(), read("memory.max").strip()
    kills = re.search(r"^oom_kill (\d+)$", read("memory.events"), re.M)
    return {"memory_peak_bytes": int(peak) if peak.isdigit() else None,
            "memory_max_bytes": int(limit) if limit.isdigit() else None,
            "oom_kills": int(kills[1]) if kills else None}


def stopped(reason, started, kills_before, process=None, results=(), expected=(), ended_by=None):
    """Record why a run did not complete (`_stopped`), and return None: the run's verdict.

    The reason; what ended the test process (`signal 9 (SIGKILL)`, `exit status 3`); cargo's exit; the wall time
    since the run started; the job's memory peak and limit and the out-of-memory kills during the run; the tests
    still running past 60 s (libtest's own notice; a test that started less than 60 s before the end is not known)
    and how many listed tests never reported. Test names pass safe_identity."""
    memory = cgroup_memory()
    output = process.stdout if process is not None else ""
    long = dict.fromkeys(found[1] for line in output.splitlines() if (found := RUNNING_LONG.match(line.strip())))
    still = [name for name in long if name not in results]
    kills = memory.pop("oom_kills")
    _reported.clear()
    _reported.update(results)
    _stopped.clear()
    _stopped.update({
        "reason": reason, "ended_by": ended_by, "cargo_exit": process.returncode if process is not None else None,
        "wall_seconds": round(time.monotonic() - started), **memory,
        "oom_kills": kills - kills_before if kills is not None and kills_before is not None else None,
        "still_running": [safe_identity(name) for name in still[:CRASH_NAMES]],
        "still_running_more": max(0, len(still) - CRASH_NAMES),
        "never_reported": len(set(expected) - set(results)) if expected else None,
    })


def crash_report(package, output, expected, results):
    """After a crash: the tests that ran long and the listed ones that never reported, by name only."""
    long = []
    for line in output.splitlines():
        if (found := RUNNING_LONG.match(line.strip())) and found[1] not in results and found[1] not in long:
            long.append(found[1])
    if long:
        print(f"{package}: last started tests, still running past 60 s when it crashed: "
              + ", ".join(safe_identity(name) for name in long[:CRASH_NAMES]))
    unreported = sorted(set(expected) - set(results))
    if unreported:
        shown = ", ".join(safe_identity(name) for name in unreported[:CRASH_NAMES])
        more = f" (and {len(unreported) - CRASH_NAMES} more)" if len(unreported) > CRASH_NAMES else ""
        print(f"{package}: {len(unreported)} listed tests never reported (started or not yet started): {shown}{more}")


def missing_result_framing(output, name):
    """Describe bounded framing hints, never line contents or recovered results.

    Text searches can also find prefix identities or incidental mentions; counts
    describe candidate framing only and cannot establish that a test ran.
    """
    counts = {"ansi-prefix": 0, "interleaved-record": 0, "split-status": 0}
    cursor = matches = 0
    seen = set()
    while matches < 8 and (position := output.find(name, cursor)) >= 0:
        matches += 1
        cursor = position + len(name)
        start = output.rfind("\n", 0, position) + 1
        if start in seen:
            continue
        seen.add(start)
        end = output.find("\n", position)
        if end < 0:
            end = len(output)
        prefix = output[max(start, position - 512):position]
        suffix = output[cursor:min(end, cursor + 512)]
        counts["ansi-prefix"] += bool(re.search(r"\x1b\[[0-?]*[ -/]*[@-~]", prefix))
        counts["interleaved-record"] += prefix.count("test ") > 1 or "test " in suffix
        following = output[end + 1:end + 513].split("\n", 1)[0].strip()
        counts["split-status"] += suffix.rstrip().endswith("...") and following in {"ok", "FAILED"}
    framing = ",".join(key for key, count in counts.items() if count)
    framing = framing or ("unclassified-candidate" if seen else "absent-intact-identity")
    metadata = "; ".join(f"{key}={count}" for key, count in counts.items())
    return f"framing={framing}; candidate_lines={len(seen)}; {metadata}; sampled_matches={matches}; sample_limit=8"


def listed_result_records(line, expected, max_name_length):
    """Literal, bounded parsing of listed identities in interleaved libtest output.

    Prefix output is ignored, but every matching listed result is counted:
    a second prefixed record must not escape duplicate detection. Ambiguous
    suffixes are reported to the caller, never guessed or printed. A slow-test
    notice or other mention without a result status is not a result record.
    """
    cursor = line.find("test ")
    while cursor >= 0:
        start = cursor + len("test ")
        end = line.find(" ", start, start + max_name_length + 1)
        if end >= 0:
            name = line[start:end]
            if name in expected:
                for panic in ("", " - should panic"):
                    for status in ("ok", "FAILED", "ignored"):
                        ending = f"{panic} ... {status}"
                        if line.startswith(ending, end):
                            after = end + len(ending)
                            boundary = (after == len(line) or line.startswith("test ", after)
                                        or line.startswith(" test ", after))
                            yield name, status if boundary else "ambiguous"
        cursor = line.find("test ", start)


# The daily-rows leg builds the workspace's tests once, with verify's own command (dyna-ci.yml "Build Rust core test
# binaries"): one feature resolution for every package, and the host compiler cache verify fills. `cargo test -p
# PACKAGE` alone resolves its dependencies' features from its own graph, so each of the leg's 32 runs compiled its
# own variant of the shared crates, and the leg outlasted its 60 minutes (#1619).
WORKSPACE_TEST_BUILD = ["cargo", "test", "--profile", "test", "--workspace", "--lib", "--bins", "--tests", "--no-run"]
# The client-lib rows build at opt-level 3 (run()), which the workspace build does not.
OWN_BUILD = {"sunrise-client-lib"}
# Each test thread's stack (RUST_MIN_STACK), the one the parity harnesses give the same game fixtures.
TEST_THREAD_STACK = 16 * 1024 * 1024


def built_test_binaries():
    """{(package, target): test executable} for the workspace at the root, built by WORKSPACE_TEST_BUILD. A target
    it didn't build (a compile error) is left out: that package's rows build and report through `cargo test`."""
    env = dict(os.environ)
    # verify's compile lock: the two largest lib tests never compile at once.
    env["SUNRISE_TEST_RUSTC_WRAPPER"] = env.get("RUSTC_WRAPPER", "")
    env["RUSTC_WRAPPER"] = str(ROOT / "tools/ci/test-compile-lock.sh")
    env.setdefault("RUNNER_TEMP", tempfile.gettempdir())
    started = time.monotonic()
    built = subprocess.run([*WORKSPACE_TEST_BUILD, "--message-format=json"], stdout=subprocess.PIPE,
                           stderr=subprocess.DEVNULL, text=True, errors="replace", env=env, cwd=ROOT)
    folders = {(ROOT / folder / "Cargo.toml").resolve(): name
               for name, (folder, workspace) in ignored_shards.workspace_members().items() if workspace == "."}
    binaries = {}
    for line in built.stdout.splitlines():
        record = json.loads(line) if line.startswith("{") else {}
        if record.get("reason") != "compiler-artifact" or not record.get("executable") \
                or not record["profile"]["test"] or Path(record["manifest_path"]).resolve() not in folders:
            continue
        kinds, name = record["target"]["kind"], record["target"]["name"]
        target = "lib" if "lib" in kinds or "rlib" in kinds else f"bin:{name}" if "bin" in kinds else \
            f"test:{name}" if "test" in kinds else None
        if target:
            binaries[folders[Path(record["manifest_path"]).resolve()], target] = record["executable"]
    print(f"daily rows: the workspace's tests built once in {time.monotonic() - started:.0f} s "
          f"(cargo exit {built.returncode}, {len(binaries)} test executables)", flush=True)
    return binaries


def run_binaries(package, executables, arguments, env):
    """Run `package`'s test executables ({target: executable}) one after another as `cargo test --no-fail-fast`
    does (in its folder, with the variables cargo sets), printing cargo's own lines around each, which run() reads."""
    folder = ROOT / ignored_shards.workspace_members()[package][0]
    deps = Path(next(iter(executables.values()))).parent
    # The variable the platform's loader reads (Windows' environment names are case-insensitive: keep the spelling in env).
    library_path = next((key for key in env if key.upper() == LIBRARY_PATH.upper()), LIBRARY_PATH)
    env = dict(env, CARGO=shutil.which("cargo") or "cargo", CARGO_MANIFEST_DIR=str(folder),
               CARGO_MANIFEST_PATH=str(folder / "Cargo.toml"), CARGO_PKG_NAME=package,
               **{library_path: os.pathsep.join(filter(None, [str(deps), str(deps.parent), env.get(library_path)]))})
    output, status = [], 0
    for target, executable in executables.items():
        output.append(f"     Running {executable} ({executable})")
        crate = package if target == "lib" else target.split(":", 1)[1]
        done = subprocess.run([*time_limit(), executable, *arguments], stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              text=True, errors="replace", env=dict(env, CARGO_CRATE_NAME=crate.replace("-", "_")),
                              cwd=folder)
        output.append(done.stdout)
        if done.returncode == TIMED_OUT:
            # The executables after it still run; the run as a whole reads as stopped at the limit.
            status = TIMED_OUT
        elif done.returncode:
            status = status or 101
            ended = (f"signal: {-done.returncode}, {signal.Signals(-done.returncode).name}"
                     if done.returncode < 0 and -done.returncode in signal.valid_signals()
                     else f"exit status: {done.returncode}")
            output.append(f"error: test failed, to rerun pass `-p {package}`\n\nCaused by:\n"
                          f"  process didn't exit successfully: `{executable}` ({ended})")
    return subprocess.CompletedProcess(list(executables.values()), status, "\n".join(output) + "\n")


# What the current run's commands printed, by stage (build, list, test): kept privately when the run fails.
_captured = {}


def run(package, skip, number=None, count=None, only=None, binaries=None, features=None):
    """Run one leg (run_leg) and, when it fails in any way, keep everything its commands printed.

    The public log withholds free-form panic payloads and compiler text (they can carry vanilla data). With
    IGNORED_TESTS_PRIVATE_LOGS set, a run that stopped (None) or has a failed test keeps each stage's whole output
    there as `<leg>.<stage>.log`, which ignored-tests.yml copies into the CI host's private keep; the public log
    names the files only."""
    _captured.clear()
    results = run_leg(package, skip, number, count, only, binaries, features)
    private = os.environ.get("IGNORED_TESTS_PRIVATE_LOGS")
    if private and (results is None or not all(results.values())):
        leg = package if number is None else f"{package}#{number}of{count}"
        for stage, text in _captured.items():
            kept = Path(private) / f"{leg}.{stage}.log"
            kept.parent.mkdir(parents=True, exist_ok=True)
            kept.write_text(text, errors="replace")
            print(f"{package}: kept privately on the runner: {kept.name}")
    return results


def run_leg(package, skip, number=None, count=None, only=None, binaries=None, features=None):
    """Each test's result in `package`'s ignored library tests but `skip` (and, with a leg, the other legs'), or None if they didn't build.

    `only=(targets, tests)` runs just those ignored tests of those targets (`lib`, `bin:NAME`, `test:NAME`) instead;
    with `binaries` ({target: executable}, built_test_binaries()) it runs those executables, building nothing.
    `features` builds `only`'s targets with `--no-default-features` and those features instead of the workspace's.
    When it returns None, `_stopped` says why (stopped())."""
    started = time.monotonic()
    kills_before = cgroup_memory()["oom_kills"]
    # Resource-backed fixtures need a fresh home, not the runner user's game files.
    with tempfile.TemporaryDirectory(prefix="sunrise-ignored-") as scratch:
        homes = {}
        for key in ("SUNRISE_HOME", "SUNRISE_LAUNCHER_HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME"):
            home = Path(scratch) / key.lower()
            home.mkdir()
            homes[key] = home
        for key in ("SUNRISE_LAUNCHER_TRASH", "SUNRISE_LAUNCHER_CLIPBOARD", "SUNRISE_LAUNCHER_DESKTOP"):
            homes[key] = Path(scratch) / key.lower()
        env = lab.game_env(**homes)
        # Some fixtures hold a server Game by value on a libtest thread and need more than its default stack.
        env["RUST_MIN_STACK"] = str(TEST_THREAD_STACK)
        if package == "sunrise-client-lib":
            # Worldgen must meet its real-time deadlines without disabling test assertions.
            env["CARGO_PROFILE_TEST_OPT_LEVEL"] = "3"
        # --no-fail-fast: a target with accepted known failures must not stop the targets after it.
        # Owner-approved stopgap; #2944 removes this when the legs run under 15 minutes.
        client_half = package == "sunrise-client" and count in (2, 2 * CLIENT_BATCHES)
        shard_features = ignored_shards.FEATURES.get(package, [])
        command = ["cargo", "test", "-p", package, *(["--features", ",".join(shard_features)] if shard_features else []),
                   "--lib", *(["--bins", "--tests"] if package in INTEGRATION_TESTS else []), "--no-fail-fast"]
        workspace = "."
        if only:
            targets = only[0]
            # A package runs from its own workspace, against its own lockfile.
            workspace = ignored_shards.workspace_members()[package][1]
            build = ["--no-default-features", *(["--features", ",".join(features)] if features else [])] \
                if features is not None else \
                (["--features", ",".join(found)] if (found := workspace_features(workspace).get(package, [])) else [])
            # --no-fail-fast: the package's targets share one cargo run, and a failing one must not stop the targets
            # after it (their rows would read as tests that no longer run).
            command = ["cargo", "test", *(["--locked"] if workspace != "." else []), "-p", package,
                       *build,
                       *(flag for target in targets for flag in
                         (["--lib"] if target == "lib" else [f"--{target.split(':')[0]}", target.split(":", 1)[1]])),
                       "--no-fail-fast"]
        if client_half:
            # The runner's own cap (tools/ci/cargo_jobs.py --cap) when set, else the old fixed one.
            command.append(f"--jobs={os.environ.get('CI_JOBS', '8')}")
        # What the package's tests need built first (ignored_shards.PREPARE).
        if prepare := ignored_shards.PREPARE.get(package):
            built = subprocess.run(prepare, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                                   errors="replace", env=env, cwd=ROOT / workspace)
            _captured["build"] = built.stdout
            if built.returncode:
                print(f"{package}: building what its tests need failed (cargo exit {built.returncode})")
                compile_diagnostics(built.stdout)
                return stopped("what the tests need could not be built", started, kills_before)
        expected = set()
        timing = os.environ.get("SUNRISE_DATA_LEG_TIMING") == "1"
        phase = f"{package}#{number}of{count}" if number is not None else package
        batch = f"sunrise-client#{number}of{count}" if timing and client_half and number is not None else None
        if timing:
            print(f"data-leg phase={phase} compile-list-start utc={time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}", flush=True)
        compile_started = time.monotonic()
        if number is not None:
            # List what exists, then skip every test another leg owns.
            list_command = [*command, "--", "--list", "--include-ignored"]
            with cgroup_telemetry.sample_command(CGROUP, batch, "compile-list") if batch else nullcontext():
                listing = subprocess.run(
                    list_command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, errors="replace", env=env,
                    cwd=ROOT / workspace,
                )
            _captured["list"] = (listing.stdout or "") + (listing.stderr or "")
            names = {found[1] for line in listing.stdout.splitlines() if (found := LISTED.match(line))}
            if listing.returncode or not names:
                print(f"{package}: could not list the tests to split into legs (cargo exit {listing.returncode})")
                compile_diagnostics(listing.stderr)
                return stopped("the tests could not be listed (a build or listing failure)", started, kills_before)
            others = sorted(name for name in names if not in_leg(name, number, count))
            # Every test this leg owns and does not skip must report a result.
            expected = set(names) - set(others) - set(skip)
            skip = [*skip, *others]
            print(f"{package}: leg {number} of {count} runs {len(names) - len(others)} of {len(names)} listed tests")
        skips = [arg for test in skip for arg in ("--skip", test)]
        if timing:
            # Listing already compiled the target(s). Do not forward its output.
            # This marks the existing test command, not an instruction inside a binary.
            print(f"data-leg phase={phase} test-command-start utc={time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())} listed={int(number is not None)} compile_list_seconds={time.monotonic() - compile_started:.3f}", flush=True)
        execution_started = time.monotonic()
        threads = min(8 if client_half else 4, int(os.environ.get("CI_CPUS", "8")))
        selection = ["--ignored", "--exact", f"--test-threads={threads}", *only[1]] if only else \
            ["--include-ignored", "--exact", f"--test-threads={threads}", *skips]
        env["SUNRISE_GPU_TESTS_REQUIRE_ADAPTER"] = "1"
        if binaries:
            process = run_binaries(package, {target: binaries[target] for target in only[0]}, selection, env)
        else:
            # Cargo may check freshness or build again: measure the command, not isolated test execution.
            test_command = [*time_limit(), *command, "--", *selection]
            with cgroup_telemetry.sample_command(CGROUP, batch, "test-command") if batch else nullcontext():
                process = subprocess.run(
                    test_command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace", env=env,
                    cwd=ROOT / workspace,
                )
        if timing:
            print(f"data-leg phase={phase} test-command-end utc={time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())} execution_seconds={time.monotonic() - execution_started:.3f}", flush=True)
    _captured["test"] = process.stdout
    results = {}
    print(f"{package}: cargo exit {process.returncode}")
    long_running = dict.fromkeys(
        found[1] for line in process.stdout.splitlines() if (found := RUNNING_LONG.match(line.strip()))
    )
    if long_running:
        print(f"{package}: {len(long_running)} tests ran past 60 s: "
              + ", ".join(safe_identity(name) for name in long_running))
    target_count = None
    target_number = 0
    awaiting_count = False
    incomplete = completed = False
    occurrences = {}
    ambiguous = set()
    max_name_length = max(map(len, expected), default=0)
    remaining = _active_budget if _active_budget is not None else [FAILURE_TOTAL_BYTES]
    failure_diagnostics(process.stdout, remaining)
    # A target finished only if its LAST summary counts every test it started. Fixtures that rerun this test
    # executable print their own summaries first, from inside a parent test; the parent's comes after them.
    last_summary = None
    crashed = cargo_failure = False
    ended_by = None

    def stop(reason):
        return stopped(reason, started, kills_before, process, results, expected, ended_by)

    def finish_target():
        nonlocal incomplete, completed, target_count, last_summary
        if target_count is None:
            return
        if last_summary is None or sum(last_summary) != target_count:
            incomplete = True
        else:
            completed = True
            passed, failed, ignored, measured = last_summary
            print(f"{package}: test result: {passed} passed; {failed} failed; {ignored} ignored; {measured} measured;")
        target_count = last_summary = None

    for line in process.stdout.splitlines():
        if TARGET.match(line):
            incomplete |= awaiting_count
            finish_target()
            target_number += 1
            awaiting_count = True
        elif awaiting_count and (found := COUNT.match(line)):
            target_count = int(found[1])
            print(f"{package}: target {target_number} started {target_count} tests")
            awaiting_count = False
        if found := RESULT.match(line):
            # A test may report more than once (below); it passes only if every record passed.
            results[found[1]] = results.get(found[1], True) and found[2] == "ok"
        elif line.startswith("screen-effect event loop error: "):
            bounded_record("screen-effect event loop error: details withheld\n", remaining)
        elif found := SUMMARY.match(line):
            if target_count is not None:
                counters = found.groups()
                # Libtest's usize counters have at most 20 decimal digits on supported targets.
                last_summary = tuple(map(int, counters)) if all(len(counter) <= 20 for counter in counters) else None
        elif status := re.search(r"\((signal|exit status): (\d+)(?:, (SIG\w+))?", line):
            # Emit only the numeric status, never adjacent test output.
            print(f"{package}: ({status[1]}: {status[2]})")
            # Cargo's own line for a test process that ended: 101 is libtest's "tests failed"; a signal or any
            # other status is a crash, whatever summaries came before it.
            if cargo_failure and "process didn't exit successfully" in line:
                crash = status[1] == "signal" or status[2] != "101"
                if crash and ended_by is None:
                    # The name is the one cargo printed: this machine's signal table may not know the signal.
                    ended_by = f"{status[1]} {status[2]}" + (f" ({status[3]})" if status[3] else "")
                crashed |= crash
                cargo_failure = False
        if line.startswith("error: test failed, to rerun pass "):
            # Cargo's report on a test executable; text a test prints can't be told from it otherwise.
            cargo_failure = True
        if expected:
            for name, status in listed_result_records(line, expected, max_name_length):
                if status == "ambiguous":
                    ambiguous.add(name)
                    continue
                occurrences[name] = occurrences.get(name, 0) + 1
                # --include-ignored must execute listed tests; an ignored record
                # is not promoted to a passing result or missing-test credit.
                if status != "ignored":
                    results[name] = results.get(name, True) and status == "ok"
    finish_target()
    if process.returncode == TIMED_OUT:
        ended_by = f"the {TEST_RUN_LIMIT} s limit"
        stop("tests still running at the time limit (a hung test)")
        still = ", ".join(_stopped["still_running"]) or "none named (each started under 60 s before the limit)"
        print(f"{package}: stopped after {TEST_RUN_LIMIT} s; still running past 60 s: {still}")
        return None
    if crashed:
        print(f"{package}: a test process crashed (cargo exit {process.returncode})")
        crash_report(package, process.stdout, expected, results)
        return stop("a test process crashed")
    # A fixture that reruns its own test executable (`run_fresh_cases`, the death-weapon cases) prints the
    # child's result record for the same name beside the parent's. Several records for one name are expected
    # and combined above, so a FAILED among them fails the test; only an unreadable record is a framing problem.
    if repeated := sum(seen > 1 for seen in occurrences.values()):
        print(f"{package}: {repeated} listed tests reported more than one result (fixtures that rerun their own "
              "test); each passes only if every result passed")
    framing_problems = {name: "ambiguous-result" for name in ambiguous}
    if framing_problems:
        for name, category in sorted(framing_problems.items()):
            bounded_record(f"  {safe_identity(name)}; category={category}\n", remaining)
        print(f"{package}: {len(framing_problems)} listed identities have ambiguous result framing")
        return stop("results whose lines could not be read")
    if incomplete or awaiting_count:
        print(f"{package}: test target did not finish (cargo exit {process.returncode})")
        return stop("a test target did not finish")
    if process.returncode and not target_number:
        compile_diagnostics(process.stdout)
    if process.returncode and all(results.values()):
        print(f"{package}: cargo exited {process.returncode} without a parsed test failure")
        return stop("cargo failed without a test failure (a build failure, or a process that ended early)")
    if missing := sorted(expected - results.keys()):
        print(f"{package}: {len(missing)} listed tests of this leg never reported a result:")
        shown = 0
        for name in missing:
            if remaining[0] <= 0:
                break
            framing = missing_result_framing(process.stdout, name)
            emitted, _ = bounded_record(
                f"  {safe_identity(name)}; category=missing-result; {framing}\n", remaining)
            shown += emitted
        print(f"{len(missing) - shown} missing identities not shown (shared total byte budget)")
        return stop("listed tests never reported a result")
    if not completed:
        # Unknown output is not necessarily a compiler diagnostic: never forward
        # a malformed test process's captured payload to public CI logs.
        print(f"{package}: no completed test-target summary; raw output withheld")
        return stop("no test target finished")
    return results


def main(shards, report=None):
    global _active_budget
    _active_budget = [FAILURE_TOTAL_BYTES]
    _panic_locations.clear()
    verdict = {"shards": list(shards), "problems": [], "passed": [], "skipped": [], "incomplete": []}

    def problem(package, test, kind, policy=None):
        verdict["problems"].append({"package": package, "test": safe_identity(test), "kind": kind,
                                    "panic": _panic_locations.get(test), "policy": policy})
    known = known_failures()
    inputs = harness_inputs()
    rows = listed_entries()
    files = {(row.package, row.test): row.file for row in rows}
    skipped = {"harness", "manual"}
    summaries = []
    if has_vulkan():
        summaries = vulkan_adapter_summaries()
        for line in summaries:
            print(line)
    else:
        skipped.add("gpu")
        print("no Vulkan driver on this runner: the tests marked `gpu` are skipped")
    hardware_vulkan = has_hardware_vulkan(summaries)
    grouped_legs = [*ignored_shards.DAILY_ROWS_LEGS.values(), ignored_shards.NO_EXTRAS_LEG]
    package_shards = [parse_shard(shard) for shard in shards if shard not in grouped_legs]
    daily, skipped_daily = [], []
    for row in rows:
        if row.mark != "daily":
            continue
        if kept_out(row):
            skipped_daily.append(row)
        elif row.reason == HARDWARE_GPU_REASON and not hardware_vulkan:
            skipped_daily.append(row)
            if shard_runs(row.package, row.reference):
                selected = any(row.package == package and in_leg(row.test, number, count)
                               for package, number, count in package_shards)
            else:
                selected = ignored_shards.daily_rows_leg(row.package) in shards
            if selected:
                test = safe_identity(row.test)
                verdict["skipped"].append({"package": row.package, "test": test, "reason": row.reason})
                print(f"{row.package} {test}: SKIPPED ({row.reason}: no hardware Vulkan adapter)", flush=True)
        else:
            daily.append(row)
    groups = daily_rows_groups(daily)
    problems = []
    accepted_unshown = 0
    # Reuse the hash selection in two consecutive processes on the same runner.
    # Resource-backed client-lib families retain registries across tests; releasing
    # the process between halves bounds that retention without another CI leg.
    selections = [
        selection
        for shard in shards
        for selection in (
            ("sunrise-client-lib#1of2", "sunrise-client-lib#2of2")
            if shard == "sunrise-client-lib" else
            [f"{shard}:{package}" for package in sorted(ignored_shards.NO_EXTRAS)]
            if shard == ignored_shards.NO_EXTRAS_LEG else
            [f"{shard}:{package}" for package in sorted({package for package, _ in groups})
             if ignored_shards.daily_rows_leg(package) == shard]
            if shard in grouped_legs else (shard,)
        )
    ]
    binaries = None
    for shard in selections:
        # Written before the run, so a job stopped meanwhile (its time limit, a cancel) still uploads a report that
        # names the run in progress; the run's own outcome replaces it.
        write_report(report, dict(verdict, incomplete=[*verdict["incomplete"], {
            "shard": shard, "in_progress": True, "started_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}]))
        daily_group = shard.split(":", 1)[0] in grouped_legs
        if daily_group and shard.split(":", 1)[0] == ignored_shards.NO_EXTRAS_LEG:
            # Built apart, without `sunrise-extras`: the workspace's test executables have it.
            _, package = shard.split(":", 1)
            features, by_target = ignored_shards.NO_EXTRAS[package]
            targets = sorted(by_target)
            expected_daily = [test for target in targets for test in by_target[target]]
            print(f"{package} {', '.join(targets)} without sunrise-extras: {len(expected_daily)} daily tests", flush=True)
            runs = [lambda: run(package, [], only=(targets, expected_daily), features=features)]
        elif daily_group:
            _, package = shard.split(":", 1)
            # Every target of the package in one cargo run: one build that links its test binaries in parallel,
            # not one cargo run per target (51 of them made the leg outlast its 60 minutes, #1619).
            targets = sorted(target for listed, target in groups if listed == package)
            expected_daily = [test for target in targets for test in groups[package, target]]
            print(f"{package} {', '.join(targets)}: {len(expected_daily)} daily tests", flush=True)
            prebuilt = None
            if ignored_shards.workspace_members()[package][1] == "." and package not in OWN_BUILD:
                if binaries is None:
                    binaries = built_test_binaries()
                if all((package, target) in binaries for target in targets):
                    prebuilt = {target: binaries[package, target] for target in targets}
            runs = [lambda: run(package, [], only=(targets, expected_daily), binaries=prebuilt)]
        else:
            package, number, count = parse_shard(shard)
            expected_daily = [row.test for row in daily if row.package == package
                              and shard_runs(package, row.reference) and in_leg(row.test, number, count)]
            skip = [test for (listed, test), mark in known.items() if listed == package and mark in skipped]
            for (listed, test), variable in sorted(inputs.items()):
                if listed == package and in_leg(test, number, count) and not os.environ.get(variable):
                    print(f"{package} {safe_identity(test)}: refused, needs {variable}; run by the parity harness")
                    skip.append(test)
            # --include-ignored would otherwise run daily rows excluded on this runner.
            skip += [row.test for row in skipped_daily if row.package == package and in_leg(row.test, number, count)]
            if package == "sunrise-client" and count == 2:
                # Half `number` of 2 is legs number, number + 2, ... of 2 * CLIENT_BATCHES (in_leg's crc32 modulo).
                runs = [lambda sub=number + 2 * batch: run(package, skip, sub, 2 * CLIENT_BATCHES)
                        for batch in range(CLIENT_BATCHES)]
            else:
                runs = [lambda: run(package, skip, number, count) if number is not None else run(package, skip)]
        results, complete = {}, True
        for one in runs:
            _stopped.clear()
            _reported.clear()
            found = one()
            if found is None:
                complete = False
                print(f"{shard}: did not complete: " + json.dumps(_stopped, sort_keys=True), flush=True)
                problems.append(f"{shard}: the test run did not complete")
                verdict["incomplete"].append({"shard": shard, **_stopped})
                # The tests that reported before the run stopped keep their verdicts (an out-of-memory kill of the
                # test process loses only the rest); what never reported is judged by the next complete run.
                found = dict(_reported)
            results.update(found)
        for test, passed in sorted(results.items()):
            listed = (package, test) in known
            policy_test = test
            test = safe_identity(test)
            if not passed and listed and known[(package, policy_test)] != "gpu":
                emitted, _ = bounded_record(
                    f"{package} {test}: accepted failure policy={files.get((package, policy_test), POLICY_PATH)} "
                    f"mark={known[(package, policy_test)] or 'known'}\n", _active_budget)
                accepted_unshown += not emitted
            policy = files.get((package, policy_test), POLICY_PATH) if listed else None
            if not passed and not listed:
                problems.append(f"{package} {test}: failed, and isn't a known failure")
                problem(package, policy_test, "failed")
            elif not passed and known[(package, policy_test)] == "gpu":
                problems.append(f"{package} {test}: failed with a Vulkan driver present")
                problem(package, policy_test, "gpu", policy)
            elif passed and listed and known[(package, policy_test)] is None:
                problems.append(f"{package} {test}: passes now; take it off {policy}")
                problem(package, policy_test, "passes-now", policy)
            elif passed:
                verdict["passed"].append({"package": package, "test": test})
        if not complete:
            continue
        for test in expected_daily:
            if test not in results:
                problems.append(f"{package} {safe_identity(test)}: listed in {files[package, test]} but no longer runs")
                problem(package, test, "no-longer-runs", files[package, test])
        if daily_group:
            continue
        for (listed, test), mark in known.items():
            if listed == package and mark not in skipped and in_leg(test, number, count) and test not in results:
                problems.append(f"{package} {safe_identity(test)}: listed in {files.get((package, test), POLICY_PATH)} but no longer runs")
                problem(package, test, "no-longer-runs", files.get((package, test), POLICY_PATH))
    shown = 0
    for problem in problems:
        emitted, _ = bounded_record(f"::error::{problem}\n", _active_budget)
        shown += emitted
    if problems:
        print(f"policy diagnostics: {len(problems) - shown} problems not shown (shared total byte budget)")
    if accepted_unshown:
        print(f"{accepted_unshown} accepted policy records not shown (shared total byte budget)")
    _active_budget = None
    write_report(report, verdict)
    return 1 if problems else 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("shards", nargs="*", metavar="SHARD")
    parser.add_argument("--needs", metavar="VARIABLE", help="the tests marked `needs VARIABLE`")
    each = parser.add_mutually_exclusive_group()
    each.add_argument("--one-process-each", action="store_true", help="run them, each alone in its own process")
    each.add_argument("--list", action="store_true", help="print their commands")
    parser.add_argument("--jobs", type=int, help="cargo's -j for --needs")
    parser.add_argument("--report", metavar="FILE", help="also write the verdict as JSON for the daily summary")
    parser.add_argument("--daily-tests", nargs=2, metavar=("PACKAGE", "TARGET"),
                        help="print the daily rows' tests of one package's target, one per line")
    parser.add_argument("--windows-rows", action="store_true",
                        help="print the `windows` daily rows as `PACKAGE TARGET TEST`, one per line")
    parser.add_argument("--run", action="store_true", help="execute --windows-rows instead of printing them")
    args = parser.parse_args()
    if args.run and not args.windows_rows:
        parser.error("--run requires --windows-rows")
    if args.windows_rows:
        if args.run:
            sys.exit(run_windows_rows(args.report))
        sys.stdout.write("".join(f"{row.package} {row.reference} {row.test}\n" for row in windows_rows()))
    elif args.daily_tests:
        # Nothing at all for no rows: an empty line would read as one empty name.
        sys.stdout.write("".join(f"{test}\n" for test in daily_tests(*args.daily_tests)))
    elif args.needs and args.list:
        print("\n".join(shlex.join(command) for command in needs_commands(args.needs, args.jobs)))
    elif args.needs and args.one_process_each:
        sys.exit(run_one_process_each(args.needs, args.jobs))
    elif args.needs or args.one_process_each or args.list:
        parser.error("--needs takes --one-process-each or --list, and they take --needs")
    else:
        sys.exit(main(args.shards, args.report))
