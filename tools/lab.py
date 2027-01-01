#!/usr/bin/env python3
"""Pinned Java Edition import/decompilation. Game files come from the user's own
copy (their official launcher install and the server jar they downloaded); all
generated files stay in .local/. Also the small helpers the harnesses share
(free ports, offline UUIDs, VarInts, float bits)."""

import argparse
import atexit
from collections import Counter
import getpass
import hashlib
import json
import math
import os
import platform
from pathlib import Path, PurePosixPath
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import urllib.request
import uuid
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import file_lock

LOCAL = ROOT / ".local"
LOCK = ROOT / "research-lock.json"


def pinned_version():
    """The Minecraft version research-lock.json pins: every tool reads it from there, never by hand."""
    version = json.loads(LOCK.read_text(encoding="utf-8"))["minecraft"]["version"]
    if not re.fullmatch(r"[A-Za-z0-9_.-]+", version) or version in {".", ".."}:
        raise ValueError("Unsafe version identifier in lock file")
    return version


VERSION = pinned_version()
# The pinned version's imported jars, libraries and sources (tools/lab.py prepare), and the resources
# sunrise-prepare made from them.
GAME = LOCAL / "minecraft" / VERSION
RESOURCES = LOCAL / "sunrise-client" / VERSION
# The vanilla game, as the parity harnesses build and test it: none of Sunrise's extras (vanilla 26.3 has none),
# sound kept. This is the one place the vanilla build is defined (docs/parity-workflow.md): a harness's cargo command
# for sunrise-game or sunrise-client, whose default features carry the extras, and the parity fixtures
# (parity_fixtures) all take these features. A harness that tests an Extra builds into extras_target().
VANILLA_FEATURES = "audio"
VANILLA_GAME = ["--no-default-features", "--features", VANILLA_FEATURES]


def version_info(client_jar=None):
    """What the pinned client jar states about itself in its version.json (protocol_version, world_version,
    pack_version, java_version...)."""
    with zipfile.ZipFile(client_jar or GAME / "jars" / "client.jar") as archive:
        return json.loads(archive.read("version.json"))


def cargo_target():
    """Cargo's target directory, honouring CARGO_TARGET_DIR (tools/parity.py sets it)."""
    return ROOT / os.environ.get("CARGO_TARGET_DIR", "target")


_PARITY_FIXTURES = None


def parity_fixtures():
    """The `sunrise-parity-fixtures` program (crates/sunrise-parity-fixtures): the gameplay crates' and sunrise-client's
    parity fixtures (game/parity_fixtures.rs), run with libtest's command line and report, built without the lib's
    other tests, whose one rustc a parity runner cannot hold (#4896). It holds the server and client gameplay's
    fixtures, the client built as the vanilla game (VANILLA_FEATURES: no extras). Built in the test profile, as the
    lib test was, once per process; the parity workflow's warm-up runs the same command, so a harness finds it fresh.

    Another build of the program, with other features, puts its binary at Cargo's same path, even when the build was
    fresh, while other harnesses of the same run may be executing it. The returned path is a hard link of its own to
    this build, taken under a lock that covers the build, so another build never changes it."""
    global _PARITY_FIXTURES
    if _PARITY_FIXTURES is None:
        command = ['cargo', 'build', '--locked', '--profile', 'test', '-p', 'sunrise-parity-fixtures',
                   '--features', 'fixtures,client', '--bin', 'sunrise-parity-fixtures',
                   '--message-format=json-render-diagnostics']
        cargo_target().mkdir(parents=True, exist_ok=True)
        with open(cargo_target() / 'sunrise-parity-fixtures.lock', 'a') as lock:
            file_lock.lock(lock)
            built = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, text=True, check=True)
            executables = [row['executable'] for row in map(json.loads, filter(None, built.stdout.splitlines()))
                           if row.get('reason') == 'compiler-artifact' and row.get('executable')
                           and row['target']['name'] == 'sunrise-parity-fixtures']
            if len(executables) != 1:
                raise RuntimeError(f'cargo reported {len(executables)} sunrise-parity-fixtures executables')
            executable = Path(executables[0])
            own = executable.with_name('sunrise-parity-fixtures-client' + executable.suffix)
            own.unlink(missing_ok=True)
            os.link(executables[0], own)
        _PARITY_FIXTURES = own
    return _PARITY_FIXTURES


def extras_target():
    """The target folder of builds with Sunrise's extras (the game with its default features, or the official game),
    for the harnesses that test an Extra: one of its own under cargo_target(), so such a build never replaces the
    vanilla programs the other harnesses run from the shared folder (docs/parity-workflow.md)."""
    return cargo_target() / "extras"


def extras_game():
    """The flag a build with the extras adds to its cargo command: its target folder (extras_target), relative to the
    repository root, where the harnesses and tools/parity.py's prebuild run cargo. On the command line, not in the
    environment, so the runner's record of the build keeps it, and the same on every machine."""
    return ["--target-dir", relative_to_root(extras_target())]


def relative_to_root(path):
    """path relative to ROOT where it can be (as text), else as it is (another drive on Windows)."""
    try:
        return os.path.relpath(path, ROOT)
    except ValueError:
        return str(path)


def binary(folder, name):
    """A built program in folder: name.exe on Windows (Cargo's name there), name elsewhere."""
    path = Path(folder) / name
    if os.name == "nt" and not path.exists():
        return path.with_name(name + ".exe")
    return path


_SCRATCH_DIRS = []


def _scratch_dir(prefix, dir=None):
    path = tempfile.mkdtemp(prefix=prefix, dir=dir)
    _SCRATCH_DIRS.append(path)
    return path


def short_socket_dir(prefix="sctl-"):
    """A short folder under /tmp (not TMPDIR) so `<folder>/c.sock` fits AF_UNIX's 104/108-byte path limit."""
    return Path(_scratch_dir(prefix, None if os.name == "nt" else "/tmp"))


@atexit.register
def _remove_scratch_dirs():
    for path in _SCRATCH_DIRS:
        shutil.rmtree(path, ignore_errors=True)


def game_env(base=None, **extra):
    """The environment for every run of the game, the launcher or sunrise-ctl from a tool or a harness: no audio,
    fresh scratch folders for the game's home (logs, saves, options), the launcher's home and the XDG folders,
    so a run never writes into a real player's folders (the game falls back to them when SUNRISE_HOME is unset).
    A folder the caller already has in `base` (default os.environ) or passes in `extra` is kept. The scratch folders
    are removed when this process exits."""
    env = dict(os.environ if base is None else base)
    env.update({key: str(value) for key, value in extra.items()})
    env["SUNRISE_NO_AUDIO"] = "1"
    env["SUNRISE_LAUNCHER_NO_SELF_UPDATE"] = "1"
    # Local fixtures use real TCP, but need no inbound access from other machines.
    # Network/discovery suites can explicitly set SUNRISE_TEST_LOOPBACK=0.
    env.setdefault("SUNRISE_TEST_LOOPBACK", "1")
    for key, prefix in (("SUNRISE_HOME", "sunrise-home-"), ("SUNRISE_LAUNCHER_HOME", "sunrise-launcher-home-"),
                        ("XDG_DATA_HOME", "sunrise-xdg-data-"), ("XDG_CONFIG_HOME", "sunrise-xdg-config-")):
        if not env.get(key):
            env[key] = _scratch_dir(prefix)
    return env


def link_dir(target, link):
    """Make `link` a link to the folder `target`: a symbolic link, or on Windows, where creating one needs
    Developer Mode or an administrator (WinError 1314), a directory junction, which needs neither.
    shutil.rmtree removes a junction without touching what it points to, as it does a symbolic link."""
    try:
        os.symlink(target, link, target_is_directory=True)
    except OSError as error:
        if sys.platform != "win32" or getattr(error, "winerror", None) != 1314:
            raise
        subprocess.run(["cmd", "/c", "mklink", "/J", str(link), str(Path(target).resolve())],
                       check=True, capture_output=True)


def write_json(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def digest(path, algorithm):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, algorithm).hexdigest()


_PORT_LOCKS = []  # open lock files, held until this process exits


def free_port():
    """A free local TCP port, for a server a harness starts.

    The OS hands out a port when we bind to 0, but we close it before the server binds it, and a harness running
    beside this one (another worktree, the parallel job queue) can be handed the same number in that gap. So each port
    is also claimed with a lock file in the temp dir, held until this process exits; a port another harness has
    claimed is skipped. The lock is tools/file_lock.py's; the folder is per user (the uid, or the user name where
    the OS has no uid)."""
    user = os.getuid() if hasattr(os, "getuid") else getpass.getuser()
    locks = Path(tempfile.gettempdir()) / f"sunrise-harness-ports-{user}"
    locks.mkdir(exist_ok=True)
    for _ in range(100):
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        handle = open(locks / str(port), "a")  # not "w": truncating a file another process has locked fails on Windows
        if not file_lock.lock(handle, wait=False):
            handle.close()
            continue
        _PORT_LOCKS.append(handle)
        return port
    raise RuntimeError("no free port: every port tried was claimed by another harness")


def offline_uuid(name):
    """UUIDUtil.createOfflinePlayerUUID: the UUID an offline-mode server gives a player name."""
    digest = bytearray(hashlib.md5(("OfflinePlayer:" + name).encode()).digest())
    digest[6] = (digest[6] & 0x0F) | 0x30
    digest[8] = (digest[8] & 0x3F) | 0x80
    return uuid.UUID(bytes=bytes(digest))


def varint(value):
    """FriendlyByteBuf.writeVarInt: the int's 32 bits, 7 at a time."""
    out = b""
    value &= 0xFFFFFFFF
    while True:
        b = value & 0x7F
        value >>= 7
        out += bytes([b | (0x80 if value else 0)])
        if not value:
            return out


def parse_varint(data, pos):
    """The VarInt at data[pos]: (the position after it, its unsigned value)."""
    value = shift = 0
    while True:
        b = data[pos]
        pos += 1
        value |= (b & 0x7F) << shift
        shift += 7
        if not b & 0x80:
            return pos, value


def fbits(value):
    """A float's IEEE 754 bits in hex, as the Java oracles print them."""
    return struct.pack(">f", value).hex()


def dbits(value):
    """A double's IEEE 754 bits in hex, as the Java oracles print them."""
    return struct.pack(">d", value).hex()


class JsonNumber(float):
    """A JSON number that keeps its text, so `f32_bits` reads a binary32 from it in one rounding."""
    __slots__ = ('text',)

    def __new__(cls, text):
        number = super().__new__(cls, text)
        number.text = text
        return number


def exact_json(text):
    """`json.loads`, with every non-integer number a `JsonNumber`."""
    return json.loads(text, parse_float=JsonNumber)


def f32_bits(value):
    """The binary32 bits of a printed float, rounded once from its exact decimal value, ties to even.
    Parsing to a double and then to a float rounds twice, which can land one ULP off."""
    from fractions import Fraction
    if value is None:
        raise ValueError('no number')
    if isinstance(value, float) and value != value or value in (float('inf'), float('-inf')):
        return struct.unpack('>I', struct.pack('>f', value))[0]
    text = getattr(value, 'text', None)
    exact = Fraction(text) if text is not None else Fraction(value)
    if exact == 0:
        negative = text.lstrip().startswith('-') if text is not None else math.copysign(1.0, value) < 0
        return 0x80000000 if negative else 0
    try:
        near = struct.unpack('>I', struct.pack('>f', float(exact)))[0]
    except OverflowError:
        near = 0xFF7FFFFF if exact < 0 else 0x7F7FFFFF
    sign = near & 0x80000000
    best = None
    for magnitude in ((near & 0x7FFFFFFF) + step for step in (-1, 0, 1)):
        if magnitude < 0 or magnitude > 0x7F800000:
            continue
        candidate = sign | magnitude
        value32 = struct.unpack('>f', struct.pack('>I', candidate))[0]
        if value32 in (float('inf'), float('-inf')):
            # Overflow: the value rounds to infinity past the largest float plus half an ULP.
            limit = Fraction(struct.unpack('>f', struct.pack('>I', sign | 0x7F7FFFFF))[0]) + Fraction(2) ** 103 * (1 if exact > 0 else -1)
            if abs(exact) < abs(limit):
                continue
            return candidate
        error = abs(Fraction(value32) - exact)
        if best is None or error < best[0] or error == best[0] and not candidate & 1:
            best = (error, candidate)
    return best[1]


def f64_bits(value):
    """The binary64 bits of a printed double (Python's float parsing already rounds once)."""
    return struct.unpack('>Q', struct.pack('>d', float(value)))[0]


def ulps(a, b, width=32):
    """How many representable values of that width lie between two bit patterns (0 when identical)."""
    sign = 1 << (width - 1)
    def ordered(bits):
        return -(bits & (sign - 1)) if bits & sign else bits
    return abs(ordered(a) - ordered(b))


def float_difference(expected, got, width=32):
    """None when two printed numbers are the same float of that width, else how far apart they are."""
    bits = f32_bits if width == 32 else f64_bits
    if expected is None or got is None:
        return None if expected is got else 'missing'
    a, b = bits(expected), bits(got)
    return None if a == b else f'{ulps(a, b, width)} ulp'


def settled(lines):
    """One player's lines of one step, in order, with the waypoint packets reduced to the last for each waypoint:
    what the locator bar shows once the step is over. Arriving in a level, vanilla sends the same waypoint more
    than once on the way there; the packet by packet order is test_locator_bar_parity's."""
    def waypoint(line):
        parts = line.split(" ")
        return parts[3] if len(parts) > 3 and parts[2] in ("track", "untrack", "update") else None
    last = {waypoint(l): i for i, l in enumerate(lines) if waypoint(l)}
    return [l for i, l in enumerate(lines) if not waypoint(l) or last[waypoint(l)] == i]


def download(url, destination, checksum, algorithm="sha1"):
    """Never promote an unverified or partial download into the artifact cache."""
    destination.parent.mkdir(parents=True, exist_ok=True)
    if destination.exists() and digest(destination, algorithm) == checksum:
        return destination
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(dir=destination.parent, delete=False) as stream:
            temporary = Path(stream.name)
            request = urllib.request.Request(url, headers={"User-Agent": "sunrise/0.1"})
            with urllib.request.urlopen(request, timeout=120) as response:
                shutil.copyfileobj(response, stream)
        actual = digest(temporary, algorithm)
        if actual != checksum:
            raise ValueError(f"Checksum mismatch for {destination.name}: expected {checksum}, got {actual}")
        temporary.replace(destination)
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)
    return destination


LAUNCHER_HINT = ("Sunrise does not download the game: install Minecraft Java Edition with the official "
                 "launcher, play {version} once, then rerun. If the launcher uses another game directory, "
                 "pass --minecraft-dir or set SUNRISE_MINECRAFT_DIR.")
SERVER_HINT = ("Sunrise does not download the game: download the {version} server jar yourself (minecraft.net/download/server "
               "while {version} is the current release, otherwise the downloads.server.url in your launcher's "
               "versions/{version}/{version}.json), then pass --server-jar PATH or set SUNRISE_SERVER_JAR.")


def minecraft_dir(override=None):
    """The official launcher's game directory, which holds the user's own copy of the game."""
    if override or os.environ.get("SUNRISE_MINECRAFT_DIR"):
        return Path(override or os.environ["SUNRISE_MINECRAFT_DIR"]).expanduser()
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Application Support" / "minecraft"
    if sys.platform == "win32":
        return Path(os.environ.get("APPDATA", Path.home())) / ".minecraft"
    return Path.home() / ".minecraft"


def import_copy(source, destination, checksum, algorithm="sha1", hint=""):
    """Copy one file from the user's own install, verified like a download."""
    destination.parent.mkdir(parents=True, exist_ok=True)
    if destination.exists() and digest(destination, algorithm) == checksum:
        return destination
    if not source.is_file():
        raise FileNotFoundError(f"Missing {source}. {hint}".strip())
    actual = digest(source, algorithm)
    if actual != checksum:
        raise ValueError(f"{source} is not the pinned file: expected {algorithm} {checksum}, got {actual}")
    with tempfile.NamedTemporaryFile(dir=destination.parent, delete=False) as stream:
        temporary = Path(stream.name)
    try:
        shutil.copyfile(source, temporary)
        temporary.replace(destination)
    finally:
        temporary.unlink(missing_ok=True)
    return destination


def pinned_versions(lock):
    """The game versions research-lock.json pins, each its own entry: id, version JSON, jars, Java major, libraries.
    The lock pins one today, under `minecraft`."""
    return [lock["minecraft"]]


def libraries_digest(manifest):
    """The sha256 of a version JSON's library downloads: each artifact's and classifier's `path sha1`, sorted, one
    per line. research-lock.json pins it as `libraries_sha256`."""
    lines = set()
    for library in manifest.get("libraries", []):
        downloads = library.get("downloads", {})
        for item in [downloads.get("artifact"), *downloads.get("classifiers", {}).values()]:
            if item and "path" in item and "sha1" in item:
                lines.add(f"{item['path']} {item['sha1']}")
    return hashlib.sha256("".join(f"{line}\n" for line in sorted(lines)).encode()).hexdigest()


def pinned_content_differs(game, manifest):
    """What in a version JSON differs from a pinned version's lock entry (`game`): its id, client and server jars,
    Java major and libraries, by the entry's names. Empty when they all match: Mojang re-issues a version JSON when
    only its asset index changes, and every asset object is checked against its own sha1, so such a file is the
    pinned one whatever its own sha1."""
    downloads = manifest.get("downloads", {})
    found = {
        "version": manifest.get("id"),
        "client_sha1": downloads.get("client", {}).get("sha1"),
        "server_sha1": downloads.get("server", {}).get("sha1"),
        "java_major": manifest.get("javaVersion", {}).get("majorVersion"),
        "libraries_sha256": libraries_digest(manifest),
    }
    return sorted(key for key, value in found.items() if value != game.get(key))


def manifest_trusted(game, path):
    """A version JSON file with the pinned content of `game`, a pinned version's lock entry."""
    try:
        return not pinned_content_differs(game, json.loads(Path(path).read_text(encoding="utf-8")))
    except (OSError, ValueError):
        return False


def import_manifest(lock, directory, minecraft=None):
    """The pinned version JSON, from the launcher's versions/ directory.

    The launcher's copy wins over the cached one so the manifest matches the asset index the
    launcher installed alongside it."""
    game = lock["minecraft"]
    version = game["version"]
    destination = directory / "manifest.json"
    source = minecraft_dir(minecraft) / "versions" / version / f"{version}.json"
    if source.is_file():
        manifest = json.loads(source.read_text(encoding="utf-8"))
        downloads = manifest.get("downloads", {})
        if (manifest.get("id") != version
                or downloads.get("client", {}).get("sha1") != game["client_sha1"]
                or downloads.get("server", {}).get("sha1") != game["server_sha1"]):
            raise ValueError(f"{source} does not describe the pinned {version} release")
        checksum = digest(source, "sha1")
        if pinned_content_differs(game, manifest):
            raise ValueError(f"{source} is a {version} version file whose libraries or Java version differ from the "
                             f"pinned ones (sha1 {checksum}). Update Sunrise, or report it if this is the latest "
                             f"release.")
        if not (destination.exists() and digest(destination, "sha1") == checksum):
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, destination)
    elif not (destination.exists() and manifest_trusted(game, destination)):
        raise FileNotFoundError(f"Missing {source}. {LAUNCHER_HINT.format(version=version)}")
    manifest = json.loads(destination.read_text(encoding="utf-8"))
    if manifest["javaVersion"]["majorVersion"] != game["java_major"]:
        raise ValueError("Manifest Java version does not match lock file")
    return manifest


def import_client(lock, directory, minecraft=None):
    """The user's client jar from their launcher install, checked against the lock."""
    version = lock["minecraft"]["version"]
    manifest = import_manifest(lock, directory, minecraft)
    source = minecraft_dir(minecraft) / "versions" / version / f"{version}.jar"
    jar = import_copy(source, directory / "jars" / "client.jar", lock["minecraft"]["client_sha1"],
                      hint=LAUNCHER_HINT.format(version=version))
    return manifest, jar


def import_server(lock, directory, server_jar=None):
    """The server jar the user downloaded themselves, checked against the lock."""
    version = lock["minecraft"]["version"]
    destination = directory / "jars" / "server.jar"
    checksum = lock["minecraft"]["server_sha1"]
    source = server_jar or os.environ.get("SUNRISE_SERVER_JAR")
    hint = SERVER_HINT.format(version=version)
    if source is None:
        if destination.exists() and digest(destination, "sha1") == checksum:
            return destination
        raise FileNotFoundError(f"No {version} server jar. {hint}")
    return import_copy(Path(source).expanduser(), destination, checksum, hint=hint)


def rule_system(system=None):
    """The launcher's os.name for this machine: linux, osx or windows."""
    return system or {"Darwin": "osx", "Linux": "linux", "Windows": "windows"}[platform.system()]


ARCHITECTURE_ALIASES = [{"x86_64", "amd64", "x64"}, {"arm64", "aarch64"}]


def rule_architectures(architecture=None):
    """platform.machine() and its aliases: Windows reports AMD64/ARM64, Linux aarch64, macOS arm64."""
    architecture = (architecture or platform.machine()).lower()
    return next((names for names in ARCHITECTURE_ALIASES if architecture in names), {architecture})


def library_allowed(library, system=None, architecture=None):
    """The official launcher's rules: the last matching rule decides, no rules means allowed."""
    system, architectures = rule_system(system), rule_architectures(architecture)
    rules = library.get("rules", [])
    allowed = not rules
    for rule in rules:
        operating_system = rule.get("os", {})
        if operating_system.get("name", system) != system:
            continue
        if "arch" in operating_system and not any(re.fullmatch(operating_system["arch"], name)
                                                  for name in architectures):
            continue
        if "version" in operating_system and not re.search(operating_system["version"], platform.release()):
            continue
        if rule.get("features"):
            continue
        allowed = rule["action"] == "allow"
    return allowed


ARM_CLASSIFIER = re.compile(r"(?:^|-)(?:arm64|aarch64|aarch_64)$")
X86_CLASSIFIER = re.compile(r"(?:^|-)(?:x86_64|x64)$")


def native_library_matches(library, architecture=None, names=None):
    """Modern manifests list x64 and ARM natives with OS-only rules; keep this machine's.

    A plain natives-<os> jar is the x64 build when the manifest's library names also hold
    an ARM variant of it (assumed when names is None), and the only build otherwise."""
    arm = "arm64" in rule_architectures(architecture)
    parts = library["name"].split(":")
    classifier = parts[3] if len(parts) > 3 else ""
    if ARM_CLASSIFIER.search(classifier):
        return arm
    if X86_CLASSIFIER.search(classifier):
        return not arm
    if arm and classifier.startswith("natives-"):
        return names is not None and not any(f"{library['name']}-{suffix}" in names
                                             for suffix in ("arm64", "aarch64"))
    return True


def client_library_artifacts(manifest, system=None, architecture=None):
    """The client libraries the official launcher installs on this OS and architecture."""
    names = {library["name"] for library in manifest["libraries"]}
    return [library["downloads"]["artifact"] for library in manifest["libraries"]
            if "artifact" in library.get("downloads", {})
            and library_allowed(library, system, architecture)
            and native_library_matches(library, architecture, names)]


def import_library(artifact, destination_root, minecraft=None):
    """One library jar from the launcher's libraries/ directory."""
    relative = PurePosixPath(artifact["path"])
    if relative.is_absolute() or ".." in relative.parts or "\\" in artifact["path"]:
        raise ValueError("Unsafe library path")
    source = minecraft_dir(minecraft) / "libraries" / relative
    hint = LAUNCHER_HINT.format(version=json.loads(LOCK.read_text(encoding="utf-8"))["minecraft"]["version"])
    return import_copy(source, destination_root / relative, artifact["sha1"], hint=hint)


def launcher_assets(manifest, minecraft=None):
    """The launcher's asset directory and the pinned version's asset index."""
    assets = minecraft_dir(minecraft) / "assets"
    info = manifest["assetIndex"]
    index = assets / "indexes" / f"{info['id']}.json"
    if not index.is_file():
        raise FileNotFoundError(f"Missing {index}. {LAUNCHER_HINT.format(version=manifest['id'])}")
    checksum = digest(index, "sha1")
    if checksum != info["sha1"]:
        # Mojang republishes an index under the same id (#1076), and a launcher keeps the last one it downloaded;
        # each object is still verified.
        print(f"{index} is not the asset index this version file names (sha1 {checksum}); "
              "using it, every file is still checked against its own SHA-1", file=sys.stderr)
    return assets, index


def launcher_object(assets, checksum):
    """One verified object from the launcher's asset store."""
    path = assets / "objects" / checksum[:2] / checksum
    if not path.is_file():
        raise FileNotFoundError(f"Missing asset object {path}. Play the pinned version once in the official launcher.")
    if digest(path, "sha1") != checksum:
        raise ValueError(f"Corrupt asset object {path}; let the launcher repair it")
    return path


def config():
    lock = json.loads(LOCK.read_text(encoding="utf-8"))
    return lock, LOCAL / "minecraft" / pinned_version()


def bundle_entries(archive, name):
    for line in archive.read(name).decode("utf-8").splitlines():
        if not line.strip():
            continue
        checksum, identifier, relative = line.split("\t")
        path = PurePosixPath(relative)
        if path.is_absolute() or ".." in path.parts or "\\" in relative:
            raise ValueError(f"Unsafe bundled path: {relative}")
        yield checksum, identifier, path


def extract_verified(archive, member, destination, checksum):
    data = archive.read(member)
    if hashlib.sha256(data).hexdigest() != checksum:
        raise ValueError(f"Bundled artifact checksum mismatch: {member}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    destination.write_bytes(data)


def unpack_server(server, directory, version):
    """Modern server downloads are launchers; decompile their inner game JAR."""
    with zipfile.ZipFile(server) as archive:
        if "META-INF/versions.list" not in archive.namelist():
            return server, []
        versions = list(bundle_entries(archive, "META-INF/versions.list"))
        if len(versions) != 1 or versions[0][1] != version:
            raise ValueError("Expected one bundled server matching the pinned version")
        checksum, _, relative = versions[0]
        game = directory / "jars" / "server-game.jar"
        extract_verified(archive, f"META-INF/versions/{relative}", game, checksum)
        libraries = []
        for checksum, _, relative in bundle_entries(archive, "META-INF/libraries.list"):
            destination = directory / "libraries" / "server" / relative
            extract_verified(archive, f"META-INF/libraries/{relative}", destination, checksum)
            libraries.append(destination)
        return game, libraries


class ClassReader:
    """Read SourceFile and method count; no Java text needs to be published."""

    def __init__(self, data):
        self.data = data
        self.offset = 0

    def take(self, count):
        value = self.data[self.offset:self.offset + count]
        if len(value) != count:
            raise ValueError("Truncated class file")
        self.offset += count
        return value

    def number(self, count):
        return int.from_bytes(self.take(count), "big")

    def attributes(self):
        return [(self.number(2), self.take(self.number(4))) for _ in range(self.number(2))]

    def metadata(self):
        if self.take(4) != b"\xca\xfe\xba\xbe":
            raise ValueError("Invalid class file magic")
        self.take(4)  # Minor and major version.
        pool = [None] * self.number(2)
        sizes = {3: 4, 4: 4, 5: 8, 6: 8, 7: 2, 8: 2, 9: 4, 10: 4,
                 11: 4, 12: 4, 15: 3, 16: 2, 17: 4, 18: 4, 19: 2, 20: 2}
        i = 1
        while i < len(pool):
            tag = self.number(1)
            if tag == 1:
                pool[i] = self.take(self.number(2)).decode("utf-8", errors="replace")
            else:
                if tag not in sizes:
                    raise ValueError(f"Unknown constant pool tag: {tag}")
                self.take(sizes[tag])
            i += 2 if tag in {5, 6} else 1
        self.take(6)  # Access, this class, super class.
        self.take(self.number(2) * 2)  # Interfaces.
        for _ in range(self.number(2)):  # Fields.
            self.take(6)
            self.attributes()
        methods = self.number(2)
        for _ in range(methods):
            self.take(6)
            self.attributes()
        source = None
        for name, data in self.attributes():
            if pool[name] == "SourceFile":
                source = pool[struct.unpack(">H", data)[0]]
        return {"source_file": source, "methods": methods}


def inventory(jar):
    classes = []
    packages = Counter()
    with zipfile.ZipFile(jar) as archive:
        for item in archive.infolist():
            if not item.filename.endswith(".class"):
                continue
            metadata = ClassReader(archive.read(item)).metadata()
            path = PurePosixPath(item.filename)
            source = metadata["source_file"] or path.name.split("$")[0].removesuffix(".class") + ".java"
            if PurePosixPath(source).name != source or "\\" in source:
                raise ValueError(f"Unsafe SourceFile attribute in {item.filename}")
            source_path = str(path.parent / source)
            packages[str(path.parent)] += 1
            classes.append({"class": item.filename, "source": source_path,
                            "bytecode_bytes": item.file_size, "methods": metadata["methods"]})
    return {"jar_sha256": digest(jar, "sha256"), "class_count": len(classes),
            "expected_source_files": sorted({c["source"] for c in classes}),
            "method_count": sum(c["methods"] for c in classes),
            "packages": dict(packages.most_common()), "classes": classes}


def prepare(minecraft=None, server_jar=None):
    lock, directory = config()
    manifest, client = import_client(lock, directory, minecraft)
    if "client_mappings" in manifest["downloads"] or "server_mappings" in manifest["downloads"]:
        raise ValueError("This workflow targets unobfuscated releases. Older releases need a remapping stage.")
    print(f"Imported client {manifest['id']} from {minecraft_dir(minecraft)}", flush=True)
    jars = {"client": client, "server": import_server(lock, directory, server_jar)}
    jars["server"], server_libraries = unpack_server(jars["server"], directory, manifest["id"])
    client_libraries = [import_library(artifact, directory / "libraries" / "client", minecraft)
                        for artifact in client_library_artifacts(manifest)]
    vf = lock["vineflower"]
    download(vf["url"], LOCAL / "tools" / f"vineflower-{vf['version']}.jar", vf["sha256"], "sha256")
    for side, jar in jars.items():
        data = inventory(jar)
        write_json(directory / "reports" / f"{side}-inventory.json", data)
        print(f"{side}: {data['class_count']} classes, {data['method_count']} methods", flush=True)
    write_json(directory / "prepared.json", {
        "version": manifest["id"], "jars": {k: str(v.relative_to(ROOT)) for k, v in jars.items()},
        "libraries": {"client": [str(p.relative_to(ROOT)) for p in client_libraries],
                      "server": [str(p.relative_to(ROOT)) for p in server_libraries]},
    })
    print(f"Artifacts: {directory}", flush=True)


def coverage(directory, side, source_root=None):
    source_root = source_root or directory / "sources" / side
    data = json.loads((directory / "reports" / f"{side}-inventory.json").read_text(encoding="utf-8"))
    actual = {path.relative_to(source_root).as_posix() for path in source_root.rglob("*.java")}
    expected = set(data["expected_source_files"])
    placeholders = []
    for path in source_root.rglob("*.java"):
        contents = path.read_text(encoding="utf-8", errors="replace")
        if re.search(r"\$VF:.*(?:couldn't|could not|failed)", contents, re.IGNORECASE):
            placeholders.append(path.relative_to(source_root).as_posix())
    return {"side": side, "input_classes": data["class_count"],
            "expected_source_files": len(expected), "emitted_source_files": len(actual),
            "missing_source_files": sorted(expected - actual),
            "files_with_decompiler_error_markers": sorted(placeholders),
            "coverage_note": "Inner classes share their SourceFile; file coverage does not prove method fidelity or recompilability."}


def decompile(args):
    lock, directory = config()
    prepared = json.loads((directory / "prepared.json").read_text(encoding="utf-8"))
    vf = lock["vineflower"]
    tool = LOCAL / "tools" / f"vineflower-{vf['version']}.jar"
    if digest(tool, "sha256") != vf["sha256"]:
        raise ValueError("Decompiler checksum changed; rerun prepare")
    java = shutil.which(args.java)
    if not java:
        raise ValueError("Java not found; install JDK 25 or provide --java /path/to/java")
    version = subprocess.run([java, "-version"], capture_output=True, text=True, check=True)
    match = re.search(r'version "(\d+)', version.stderr + version.stdout)
    if not match or int(match[1]) < lock["minecraft"]["java_major"]:
        raise ValueError(f"JDK {lock['minecraft']['java_major']} or newer is required")
    sides = ["client", "server"] if args.side == "both" else [args.side]
    incomplete = False
    for side in sides:
        destination = directory / "sources" / side
        jar = ROOT / prepared["jars"][side]
        data = json.loads((directory / "reports" / f"{side}-inventory.json").read_text(encoding="utf-8"))
        if digest(jar, "sha256") != data["jar_sha256"]:
            raise ValueError(f"{side} input changed; rerun prepare")
        if destination.exists():
            raise ValueError(f"Output already exists: {destination}. Move it aside before rerunning; it may contain your edits.")
        destination.parent.mkdir(parents=True, exist_ok=True)
        stage = Path(tempfile.mkdtemp(prefix=f"{side}-incomplete-", dir=destination.parent))
        command = [java, f"-Xmx{args.heap}", "-jar", str(tool), "--folder",
                   "--skip-extra-files=1", "--log-level=warn", f"--thread-count={args.threads}"]
        command += [f"--add-external={ROOT / p}" for p in prepared["libraries"][side]]
        command += [str(jar), str(stage)]
        log = directory / "reports" / f"{side}-decompiler.log"
        print(f"Decompiling {side}; log: {log}", flush=True)
        with log.open("w", encoding="utf-8") as stream:
            result = subprocess.run(command, stdout=stream, stderr=subprocess.STDOUT)
        if result.returncode:
            raise ValueError(f"Decompiler exited {result.returncode}. Partial output retained at {stage}; see {log}")
        stage.rename(destination)
        report = coverage(directory, side)
        report["java_version"] = (version.stderr + version.stdout).strip()
        report["vineflower_version"] = vf["version"]
        report["command"] = command
        write_json(directory / "reports" / f"{side}-coverage.json", report)
        print(json.dumps({k: v for k, v in report.items() if k not in {"command", "java_version"}}, indent=2), flush=True)
        incomplete |= bool(report["missing_source_files"] or report["files_with_decompiler_error_markers"])
    return 2 if incomplete else 0


def status():
    _, directory = config()
    incomplete = False
    for side in ["client", "server"]:
        report = coverage(directory, side)
        print(json.dumps(report, indent=2))
        incomplete |= bool(report["missing_source_files"] or report["files_with_decompiler_error_markers"])
    return 2 if incomplete else 0


def add_game_arguments(parser):
    parser.add_argument("--minecraft-dir", type=Path,
                        help="official launcher game directory with your installed copy (default: the launcher's own)")
    parser.add_argument("--server-jar", type=Path, help="the pinned server jar you downloaded yourself")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    preparer = commands.add_parser("prepare", help="Import your own pinned game files, fetch the decompiler; inventory classes")
    add_game_arguments(preparer)
    decompiler = commands.add_parser("decompile", help="Decompile locally and check source-file coverage")
    decompiler.add_argument("--side", choices=["client", "server", "both"], default="both")
    decompiler.add_argument("--java", default="java")
    decompiler.add_argument("--threads", type=int, default=4)
    decompiler.add_argument("--heap", default="6G")
    commands.add_parser("status", help="Check source coverage and decompiler error markers")
    args = parser.parse_args()
    if getattr(args, "threads", 1) < 1:
        parser.error("--threads must be positive")
    if not re.fullmatch(r"[1-9][0-9]*[MGmg]", getattr(args, "heap", "6G")):
        parser.error("--heap must look like 6G or 512M")
    try:
        if args.command == "prepare":
            prepare(args.minecraft_dir, args.server_jar)
            return 0
        if args.command == "decompile":
            return decompile(args)
        return status()
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
