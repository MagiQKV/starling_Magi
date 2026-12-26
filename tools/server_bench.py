#!/usr/bin/env python3
"""Server benchmark: the same bots on Sunrise's server and on vanilla 26.3's (docs/server.md, section 9).

Every run starts a fresh server from the same server.properties (seed, view and simulation distance 10,
offline, creative so the bots can fly), waits for `Done`, lets `sunrise-bots` join one a second, warms up,
then measures for a while:

- MSPT (average, P50, P95, P99) from each server's own `/tick query`, asked every 5 seconds on the console:
  vanilla's ServerTickRateManager numbers, which Sunrise reproduces, so both measure themselves the same way;
- RSS and CPU of the server's whole process tree, once a second;
- chunks the bots receive per second (new terrain while the `explore` bots fly outwards), chunks sent again
  while a bot still held them, and the moves the server refused (pull-backs; "moved too quickly" and
  "moved wrongly" lines);
- the start time to `Done`, and every bot that failed to join or was dropped.

    python3 tools/server_bench.py --servers sunrise,vanilla --bots 1,10,25 --behaviour walk,explore

The bots can run on another machine, so they don't take the server's CPU: `--bots-via 'ssh macmini'` with
`--bots-bin` naming sunrise-bots there and `--connect` the address it reaches this machine at. `--nice 19`
runs every server at the lowest priority (a shared machine). The explore bots fly as fast as each server
sends them chunks, so a faster server gets more terrain to generate; `--explore-speed` slows them to a rate
both servers keep up with, for equal work. After the runs, the work table compares the servers at each bot
count: chunks sent and new chunks generated a second, against the busiest server's. A run whose work is more
than 10 % apart isn't a fair comparison of its tick times.

The vanilla side runs the pinned server jar from tools/lab.py prepare (your own copy). It needs Java 25. The
Sunrise side runs target/release/sunrise-server with the engine beside it; build both first:
    cargo build --release -p sunrise-game --bin sunrise-client -p sunrise-server -p sunrise-bots

The entity load scenarios keep bots still on a flat world. Use a warm-up long enough for all bots to join
and generate the chunks around their destination. The JSON report records measured TPS, MSPT and each bot's ping:
    python3 tools/server_bench.py --servers sunrise --behaviour idle --ground --bots 40 --spread-bots 384 --warmup 180
    python3 tools/server_bench.py --servers sunrise --behaviour idle --ground --bots 10 --water-stands 1000 --warmup 120
Add `--gamerule spawn_mobs=false` to the dispersed-bot command for a control run.

Two more Java servers, both dev-only downloads into .local/server-bench/jars (never committed or shipped):
- `paper`: Paper's newest build for the pinned version, from PaperMC's download API, checked against the
  SHA-256 it publishes, with Paper's own defaults except `connection-throttle` (off: the bots all join from
  one address). Paperclip patches the pinned server jar (your copy, put in
  its cache so nothing is fetched from Mojang).
- `fabric`: the pinned vanilla server on the pinned Fabric loader (tools/benchmark-deps/fabric.lock.json) with Lithium from
  tools/benchmark-deps/mods.lock.json (and Fabric API only if Lithium asks for it), checked against the lock's SHA-512.
Both run with the same heap as vanilla (`--heap`).

`--profile[=ARGS]` has Sunrise record its measure window with `sunrise-report ARGS` and attaches the run's record with `sunrise-perf attach` (docs/hosting.md).

`pumpkin` runs Pumpkin (github.com/Pumpkin-MC/Pumpkin, GPL-3.0), a binary you built yourself and name with
`--pumpkin`: a black box, nothing of it is read or shipped. A first start in a scratch folder (on 127.0.0.1
only, without telemetry) writes its default configuration; every run gets that file with the same settings
as the others (seed, view and simulation distance 10, creative, offline, no encryption, 127.0.0.1) and
Pumpkin's Bedrock and LAN listeners, query, plugins and telemetry off. docs/performance/server-vs-pumpkin.md
has the comparison and its commands.
"""

import argparse
import datetime
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess
import sys
import threading
import time
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, runtime, test_rust_parity as base

EXE = '.exe' if os.name == 'nt' else ''
# Where sunrise-server and sunrise-bots are (the engine is found beside sunrise-server or on the PATH).
BIN = Path(os.environ.get('SUNRISE_BENCH_BIN', ROOT / 'target/release'))

PERF = BIN / f'sunrise-perf{EXE}'
# The longest window sunrise-report records.
REPORT_MAX_SECONDS = 600
# What a run's record is called inside the capture it is attached to.
RUN_RECORD = 'server-bench-run'
# The line the server logs once the capture is on disk.
SAVED = re.compile(r'Saved (.+?\.hzperf) \(the file stays')

PROPERTIES = {
    'level-seed': '12345',
    'view-distance': '10',
    'simulation-distance': '10',
    'online-mode': 'false',
    'white-list': 'false',
    'gamemode': 'creative',
    'force-gamemode': 'true',
    'spawn-protection': '0',
    'max-players': '200',
    'difficulty': 'easy',
    'sync-chunk-writes': 'true',
}


def cpu_seconds(text):
    """ps's cumulative CPU time: [[DD-]HH:]MM:SS[.ss]."""
    days, _, rest = text.rpartition('-')
    parts = [float(p) for p in rest.split(':')]
    seconds = 0.0
    for p in parts:
        seconds = seconds * 60 + p
    return seconds + (float(days) * 86400 if days else 0)


def tree_usage(root):
    """RSS (bytes) and CPU seconds of a process and all its descendants."""
    out = subprocess.run(['ps', '-A', '-o', 'pid=,ppid=,rss=,time='], capture_output=True, text=True).stdout
    rows = {}
    for line in out.splitlines():
        parts = line.split()
        if len(parts) == 4:
            rows[int(parts[0])] = (int(parts[1]), int(parts[2]) * 1024, cpu_seconds(parts[3]))
    tree, frontier = {root}, [root]
    while frontier:
        parent = frontier.pop()
        for pid, (ppid, _, _) in rows.items():
            if ppid == parent and pid not in tree:
                tree.add(pid)
                frontier.append(pid)
    rss = sum(rows[p][1] for p in tree if p in rows)
    cpu = sum(rows[p][2] for p in tree if p in rows)
    return rss, cpu


class Server:
    """A server with its console on stdin and its output collected."""

    def __init__(self, command, directory, log_path, env=None):
        self.lines = []
        self.lock = threading.Lock()
        self.log = log_path.open('w', encoding='utf-8')
        self.process = subprocess.Popen([str(c) for c in command], cwd=directory, stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                                        encoding='utf-8', errors='replace',
                                        env=lab.game_env(env))
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.process.stdout:
            with self.lock:
                self.lines.append(line.rstrip('\n'))
            self.log.write(line)
            self.log.flush()

    def count(self):
        with self.lock:
            return len(self.lines)

    def since(self, n):
        with self.lock:
            return self.lines[n:]

    def wait_for(self, pattern, timeout):
        regex = re.compile(pattern)
        deadline = time.time() + timeout
        while time.time() < deadline:
            if any(regex.search(l) for l in self.since(0)):
                return
            if self.process.poll() is not None:
                raise RuntimeError('the server exited:\n' + '\n'.join(self.since(0)[-20:]))
            time.sleep(0.1)
        raise RuntimeError(f'no {pattern!r} within {timeout} s')

    def console(self, line):
        self.process.stdin.write(line + '\n')
        self.process.stdin.flush()

    def stop(self):
        if self.process.poll() is None:
            try:
                self.console('stop')
                self.process.wait(timeout=180)
            except (BrokenPipeError, subprocess.TimeoutExpired):
                self.process.kill()
                self.process.wait()
        self.log.close()


# The line every server logs once it is up: vanilla, Fabric and Sunrise `[time] [Server thread/INFO]: Done (`,
# Paper `[time INFO]: Done (`.
DONE = r'INFO\]: Done \('
# Pumpkin's, once it listens.
PUMPKIN_READY = r'Server is now running|Done \('
TICK_AVERAGE = re.compile(r'Average time per tick: ([0-9.]+) ?ms')
TICK_PERCENTILES = re.compile(r'P50: ([0-9.]+) ?ms P95: ([0-9.]+) ?ms P99: ([0-9.]+) ?ms')
GAMETIME = re.compile(r'The game time is (-?\d+) tick\(s\)')
LOG_MSG = r'(?:INFO\]: (?:System chat: )?|System chat: )'
SUMMON_CMD = re.compile(r'^/?summon\s+(\S+)\s+(\S+)\s+(\S+)\s+(\S+)(?:\s+(.*))?$')
SUMMONED_LINE = re.compile(LOG_MSG + r'Summoned new (.+)$')
EXECUTE_COUNT = re.compile(LOG_MSG + r'Test passed\. Count: (\d+)')
EXECUTE_PASS = re.compile(LOG_MSG + r'Test passed\s*$')
EXECUTE_FAIL = re.compile(LOG_MSG + r'Test failed(?:\. Count: (\d+))?\s*$')
TICK_FROZEN = re.compile(LOG_MSG + r'The game is frozen\s*$')
TICK_RUNNING = re.compile(LOG_MSG + r'The game is running normally\s*$')
CONSOLE_REFUSAL = re.compile(
    r'<--\[HERE\]|\[Server thread/ERROR\]:|'
    + LOG_MSG
    + r'(?:Unknown |Incorrect argument for command|Expected |Invalid |'
    r'Unable to summon entity|Can\'t |'
    r'Monsters cannot be summoned|No entity was found|No player was found|'
    r'No blocks were filled|Test failed|Could not |Cannot |Failed to )'
)
# Send spawn plans in batches so large plans do not saturate a single tick.
SPAWN_PLAN_BATCH = 256
NON_MOB_ENTITIES = frozenset({
    'minecraft:armor_stand', 'minecraft:item', 'minecraft:experience_orb',
    'minecraft:minecart', 'minecraft:chest_minecart', 'minecraft:furnace_minecart',
    'minecraft:tnt_minecart', 'minecraft:hopper_minecart', 'minecraft:spawner_minecart',
    'minecraft:command_block_minecart', 'minecraft:tnt', 'minecraft:falling_block',
    'minecraft:painting', 'minecraft:item_frame', 'minecraft:glow_item_frame',
    'minecraft:leash_knot', 'minecraft:arrow', 'minecraft:spectral_arrow',
    'minecraft:trident', 'minecraft:firework_rocket', 'minecraft:lightning_bolt',
    'minecraft:end_crystal', 'minecraft:eye_of_ender', 'minecraft:area_effect_cloud',
    'minecraft:potion', 'minecraft:splash_potion', 'minecraft:lingering_potion',
    'minecraft:experience_bottle', 'minecraft:snowball', 'minecraft:egg',
    'minecraft:ender_pearl', 'minecraft:fireball', 'minecraft:small_fireball',
    'minecraft:dragon_fireball', 'minecraft:wither_skull', 'minecraft:wind_charge',
    'minecraft:breeze_wind_charge', 'minecraft:llama_spit', 'minecraft:shulker_bullet',
    'minecraft:evoker_fangs', 'minecraft:ominous_item_spawner', 'minecraft:marker',
    'minecraft:interaction', 'minecraft:text_display', 'minecraft:block_display',
    'minecraft:item_display', 'minecraft:fishing_bobber', 'minecraft:player',
})


# The newest Paper build for the pinned version, from PaperMC's download API (dev-only, never committed).
PAPER_API = 'https://fill.papermc.io/v3/projects/paper/versions/{version}/builds/latest'
JARS = lab.LOCAL / 'server-bench/jars'


def paper_jar():
    """Paper's newest build for the pinned version, downloaded once and checked against its SHA-256."""
    lock, _ = lab.config()
    version = lock['minecraft']['version']
    request = urllib.request.Request(PAPER_API.format(version=version),
                                     headers={'User-Agent': 'sunrise-server-bench (github.com/horizon-rust/horizon)'})
    with urllib.request.urlopen(request, timeout=30) as response:
        build = json.load(response)
    download = build['downloads']['server:default']
    jar = runtime.fetch(download['url'], JARS / download['name'], download['checksums']['sha256'], 'sha256')
    return jar, build['id']


def fabric_mods():
    """Lithium from tools/benchmark-deps/mods.lock.json, plus Fabric API if Lithium depends on it (checked, cached)."""
    lock = json.loads((ROOT / 'tools/benchmark-deps/mods.lock.json').read_text())
    def fetch(name):
        project = lock['projects'][name]
        return runtime.fetch(project['url'], JARS / project['filename'], project['hashes']['sha512'], 'sha512')
    jars = [fetch('lithium')]
    with zipfile.ZipFile(jars[0]) as archive:
        depends = json.loads(archive.read('fabric.mod.json')).get('depends', {})
    if any(d == 'fabric-api' or d.startswith('fabric-') and d != 'fabricloader' for d in depends):
        jars.append(fetch('fabric-api'))
    return jars, {'fabric_loader': lock['fabric_loader'], 'lithium': lock['projects']['lithium']['version']}


# What Pumpkin's first start gets: its own defaults listen on every address (and for Bedrock and LAN
# players) and send telemetry. It fills in the rest of the file.
PUMPKIN_SEED = '''[networking.java]
address = "127.0.0.1:{port}"
online_mode = false
encryption = false

[networking.query]
enabled = false
address = "127.0.0.1:{query}"

[networking.bedrock]
enabled = false

[networking.bedrock.nethernet]
enabled = false
address = "127.0.0.1:0"

[networking.lan_broadcast]
enabled = false

[networking.management]
enabled = false

[plugins]
enabled = false

[telemetry]
enabled = false
endpoint = ""
'''


def pumpkin_defaults(exe, out):
    """Pumpkin's default configuration files (name → text), written by a first start in a scratch folder
    from PUMPKIN_SEED."""
    directory = out / 'pumpkin-defaults'
    shutil.rmtree(directory, ignore_errors=True)
    directory.mkdir(parents=True)
    (directory / 'pumpkin.toml').write_text(PUMPKIN_SEED.format(port=lab.free_port(), query=lab.free_port()))
    server = Server([exe], directory, out / 'pumpkin-defaults.log')
    try:
        server.wait_for(PUMPKIN_READY, 600)
    finally:
        server.stop()
    files = {p.relative_to(directory): p.read_text() for p in directory.rglob('*.toml')}
    if not any('[networking.java]' in t for t in files.values()):
        raise RuntimeError(f'Pumpkin wrote no [networking.java] configuration in {directory}')
    shutil.rmtree(directory)
    return files


def pumpkin_config(text, port, args, properties=PROPERTIES):
    """Pumpkin's default configuration with the benchmark's settings, listening on 127.0.0.1 only,
    with no Bedrock or LAN listener, query, plugins or telemetry."""
    top = {'seed': f'"{args.seed}"', 'default_difficulty': '"Easy"', 'default_gamemode': '"Creative"',
           'force_gamemode': 'true', 'spawn_protection': '0', 'white_list': 'false', 'use_tty': 'false'}
    sections = {
        'logging': {'color': 'false'},
        'networking.java': {'address': f'"127.0.0.1:{port}"', 'online_mode': 'false', 'encryption': 'false',
                            'max_players': '200', 'view_distance': properties['view-distance'],
                            'simulation_distance': properties['simulation-distance']},
        'networking.java.authentication': {'enabled': 'false'},
        'networking.java.authentication.textures': {'enabled': 'false'},
        'networking.query': {'enabled': 'false', 'address': f'"127.0.0.1:{port + 1}"'},
        'networking.management': {'enabled': 'false'},
        'networking.bedrock': {'enabled': 'false'},
        'networking.bedrock.nethernet': {'enabled': 'false', 'address': '"127.0.0.1:0"'},
        'networking.lan_broadcast': {'enabled': 'false'},
        'plugins': {'enabled': 'false'},
        'telemetry': {'enabled': 'false', 'endpoint': '""'},
    }
    def setting(body, key, value):
        return re.sub(r'(?m)^' + re.escape(key) + r' = .*$', f'{key} = {value}', body)
    head, _, _ = text.partition('\n[')
    rest = text[len(head):]
    for key, value in top.items():
        head = setting(head, key, value)
    for name, settings in sections.items():
        m = re.search(r'(?ms)^\[' + re.escape(name) + r'\]\n(.*?)(?=^\[|\Z)', rest)
        if not m:
            continue
        body = m.group(1)
        for key, value in settings.items():
            body = setting(body, key, value)
        rest = rest[:m.start(1)] + body + rest[m.end(1):]
    return head + rest


def tick_query(server):
    """Asks `tick query` and reads the average and percentiles it prints (both servers print the same)."""
    start = server.count()
    server.console('tick query')
    deadline = time.time() + 5
    average = percentiles = None
    while time.time() < deadline and (average is None or percentiles is None):
        for line in server.since(start):
            if (m := TICK_AVERAGE.search(line)) and average is None:
                average = float(m.group(1))
            if (m := TICK_PERCENTILES.search(line)) and percentiles is None:
                percentiles = tuple(float(g) for g in m.groups())
        time.sleep(0.05)
    if average is None or percentiles is None:
        return None
    return {'average': average, 'p50': percentiles[0], 'p95': percentiles[1], 'p99': percentiles[2]}


def server_command(kind, directory, args, properties=PROPERTIES):
    java = ['java', f'-Xms{args.heap}', f'-Xmx{args.heap}', '-Duser.timezone=UTC']
    if kind == 'vanilla':
        _, jars, libraries = base.verify_artifacts()
        classpath = os.pathsep.join(map(str, [jars['server'], *libraries]))
        return [*java, '-cp', classpath, 'net.minecraft.server.Main', 'nogui']
    if kind == 'paper':
        lock, jars, _ = base.verify_artifacts()
        jar, _ = paper_jar()
        # Paperclip's cache, libraries and patched jar are shared by every run; the pinned server jar (your
        # copy) seeds its cache, so it never downloads Mojang's.
        shared = lab.LOCAL / 'server-bench/paper-shared'
        cache = shared / 'cache'
        cache.mkdir(parents=True, exist_ok=True)
        mojang = cache / f'mojang_{lock["minecraft"]["version"]}.jar'
        if not mojang.exists():
            shutil.copyfile(jars['server'].parent / 'server.jar', mojang)
        for name in ('libraries', 'versions'):
            (shared / name).mkdir(exist_ok=True)
        # Paperclip keeps cache/, libraries/ and versions/ under bundlerRepoDir: no folder links, which some
        # network shares refuse.
        java.append(f'-DbundlerRepoDir={shared}')
        # Paper refuses a second login from one address within 4 s (bukkit.yml's connection-throttle), and
        # every bot comes from the same one. Off, as on vanilla; Paper fills in the rest of the file.
        (directory / 'bukkit.yml').write_text('settings:\n  connection-throttle: -1\n')
        return [*java, '-jar', jar, '--nogui']
    if kind == 'fabric':
        _, jars, libraries = base.verify_artifacts()
        mods = directory / 'mods'
        mods.mkdir()
        for jar in fabric_mods()[0]:
            shutil.copyfile(jar, mods / jar.name)
        classpath = os.pathsep.join(map(str, [jars['server'], *libraries, *runtime.fabric_libraries()]))
        return [*java, '-Dfabric.log.disableAnsi=true', '-cp', classpath,
                'net.fabricmc.loader.impl.launch.knot.KnotServer', 'nogui']
    if kind == 'pumpkin':
        if not args.pumpkin:
            raise RuntimeError('--pumpkin names the Pumpkin binary to run')
        if args.pumpkin_files is None:
            args.pumpkin_files = pumpkin_defaults(args.pumpkin, directory.parent)
        for name, text in args.pumpkin_files.items():
            (directory / name).parent.mkdir(parents=True, exist_ok=True)
            (directory / name).write_text(pumpkin_config(text, args.port, args, properties)
                                          if '[networking.java]' in text else text)
        return [args.pumpkin]
    server = BIN / f'sunrise-server{EXE}'
    subprocess.run([server, '--dir', directory, 'import', directory / 'server.properties'], check=True,
                   capture_output=True)
    toml = directory / 'server.toml'
    # The same settings, without the web panel.
    toml.write_text(re.sub(r'(?m)^bind = "127\.0\.0\.1:8130"', 'bind = ""', toml.read_text()))
    return [server, '--dir', directory, 'run']


def report_line(seconds, extra=''):
    """The console line that records the measure window; the game ends a report at REPORT_MAX_SECONDS."""
    return ' '.join(['sunrise-report', str(min(seconds, REPORT_MAX_SECONDS)), *extra.split()])


def saved_capture(lines, directory):
    """The capture the server said it saved (it prints the path from its own folder), or None."""
    for line in lines:
        if found := SAVED.search(line):
            return directory / found.group(1)
    return None


def attach_run(capture, record, directory, run=subprocess.run):
    """Adds the run's record to the capture as an attachment, with sunrise-perf."""
    body = directory / 'run-record.json'
    body.write_text(json.dumps(record))
    run([PERF, 'attach', capture, '--name', RUN_RECORD, '--body', body], check=True, capture_output=True, text=True)


def start_profile(server, kind, args):
    """Has Sunrise's console record the measure window; true when it was asked to (only Sunrise writes captures)."""
    if args.profile is None or kind != 'sunrise':
        return False
    server.console(report_line(args.seconds, args.profile))
    return True


def finish_profile(server, directory, result, run=subprocess.run):
    """Waits for the capture and attaches the run's record to it; a failure is noted, the run stands."""
    try:
        server.wait_for(SAVED.pattern, 120)
        capture = saved_capture(server.since(0), directory)
        attach_run(capture, {k: v for k, v in result.items() if k != 'bots_failed'}, directory, run)
        result['profile'] = str(capture)
    except (RuntimeError, subprocess.CalledProcessError, OSError) as e:
        result['profile_error'] = str(e)


def bots_command(args):
    """sunrise-bots here, or through `--bots-via` (for example `ssh macmini`) on another machine."""
    if args.bots_via:
        return [*args.bots_via.split(), args.bots_bin or 'sunrise-bots']
    return [args.bots_bin or BIN / f'sunrise-bots{EXE}']


def populate(server, spec, seed):
    """Fills the level around the players with `spec` = "items,carts,mobs" (counts), as a busy server has it: the
    entity tracker and the entity states cost by what is in the level, not only by how many players walk in it.
    Each one goes at a random offset of up to 120 blocks from a random player: the offsets
    come from the same seed on every run, but `execute at @r` picks the player with the server's own RNG, so the
    placements still differ between runs."""
    import random
    rng = random.Random(seed)
    counts = [int(n) for n in (spec.split(',') + ['0', '0'])[:3]]
    things = [
        ('item', '{Item:{id:"minecraft:cobblestone",count:1},Age:-32768s}'),
        ('minecart', ''),
        ('chicken', '{PersistenceRequired:1b}'),
    ]
    for count, (kind, data) in zip(counts, things):
        for _ in range(count):
            dx, dz = rng.randint(-120, 120), rng.randint(-120, 120)
            server.console(f'execute at @r run summon {kind} ~{dx} ~3 ~{dz} {data}'.rstrip())


def entity_load_status(directory):
    """Read the server's own TPS, tick timings and per-player latency."""
    result = subprocess.run([BIN / f'sunrise-server{EXE}', '--dir', directory, 'status', '--json'],
                            check=True, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=5)
    return (json.loads(result.stdout).get('sample') or {}).get('game') or {}


def canonical_entity_type(token):
    return token if ':' in token else f'minecraft:{token}'


def entity_family(entity_type):
    if entity_type == 'minecraft:armor_stand':
        return 'armor_stand'
    if entity_type == 'minecraft:item':
        return 'item'
    if entity_type in NON_MOB_ENTITIES or entity_type.endswith(('_boat', '_chest_boat', '_raft', '_chest_raft')):
        return 'other'
    return 'mob'


def parse_coord(token):
    if token.startswith('^'):
        return None
    if token.startswith('~'):
        rest = token[1:]
        return True, (float(rest) if rest else 0.0)
    return False, float(token)


def plan_alternation(entity_types):
    families = [entity_family(t) for t in entity_types]
    first_shulker = next((i for i, t in enumerate(entity_types) if t == 'minecraft:shulker'), None)
    if first_shulker is None:
        pre_shulker_stands = sum(1 for f in families if f == 'armor_stand')
        mid_pass_stand_cuts = 0
        post_mob_stands = 0
    else:
        pre_shulker_stands = sum(1 for f in families[:first_shulker] if f == 'armor_stand')
        pending_stands = 0
        mid_pass_stand_cuts = 0
        for f in families[first_shulker:]:
            if f == 'armor_stand':
                pending_stands += 1
            elif f == 'mob' and pending_stands > 0:
                mid_pass_stand_cuts += 1
                pending_stands = 0
        post_mob_stands = pending_stands
    return {
        'mobs': sum(1 for f in families if f == 'mob'),
        'armor_stands': sum(1 for f in families if f == 'armor_stand'),
        'items': sum(1 for f in families if f == 'item'),
        'other': sum(1 for f in families if f == 'other'),
        'type_transitions': sum(1 for a, b in zip(entity_types, entity_types[1:]) if a != b),
        'family_transitions': sum(1 for a, b in zip(families, families[1:]) if a != b),
        'first_shulker_index': first_shulker,
        'pre_shulker_stands': pre_shulker_stands,
        'mid_pass_stand_cuts': mid_pass_stand_cuts,
        'post_mob_stands': post_mob_stands,
    }


def parse_spawn_plan(path):
    path = Path(path)
    raw = path.read_bytes()
    text = raw.decode('utf-8')
    commands = [line.strip() for line in text.splitlines() if line.strip() and not line.lstrip().startswith('#')]
    if not commands:
        raise ValueError(f'spawn plan {path} has no commands')
    summons = []
    counts_by_type = {}
    parsed_coords = []
    for index, command in enumerate(commands):
        match = SUMMON_CMD.match(command)
        if not match:
            continue
        entity_type = canonical_entity_type(match.group(1))
        coords = tuple(parse_coord(match.group(i)) for i in (2, 3, 4))
        nbt = match.group(5) or ''
        summons.append({
            'command_index': index,
            'type': entity_type,
            'coords': coords,
            'has_custom_name': 'CustomName' in nbt,
        })
        counts_by_type[entity_type] = counts_by_type.get(entity_type, 0) + 1
        if all(c is not None for c in coords):
            parsed_coords.append(coords)
    bounds = None
    chunk_offsets = []
    if summons and len(parsed_coords) == len(summons):
        rel_flags = tuple(c[0] for c in parsed_coords[0])
        if all(tuple(c[0] for c in coords) == rel_flags for coords in parsed_coords):
            mins = [min(coords[axis][1] for coords in parsed_coords) for axis in range(3)]
            maxs = [max(coords[axis][1] for coords in parsed_coords) for axis in range(3)]
            bounds = {'relative': list(rel_flags), 'min': mins, 'max': maxs}
            if rel_flags[0] == rel_flags[2]:
                chunks = {(math.floor(coords[0][1]) >> 4, math.floor(coords[2][1]) >> 4) for coords in parsed_coords}
                chunk_offsets = [[cx, cz] for cx, cz in sorted(chunks)]
    entity_types = [s['type'] for s in summons]
    return {
        'path': str(path),
        'sha256': hashlib.sha256(raw).hexdigest(),
        'commands': commands,
        'summons': summons,
        'summon_count': len(summons),
        'counts_by_type': dict(sorted(counts_by_type.items())),
        'order_sha256': hashlib.sha256('\n'.join(entity_types).encode('utf-8')).hexdigest(),
        'alternation': plan_alternation(entity_types),
        'bounds': bounds,
        'chunk_offsets': chunk_offsets,
    }


def wait_lines_since(server, start, pattern, timeout):
    regex = re.compile(pattern)
    deadline = time.time() + timeout
    while time.time() < deadline:
        lines = server.since(start)
        for index, line in enumerate(lines):
            if regex.search(line):
                return lines[:index + 1]
        process = getattr(server, 'process', None)
        if process is not None and process.poll() is not None:
            raise RuntimeError('the server exited:\n' + '\n'.join(server.since(0)[-20:]))
        time.sleep(0.05)
    raise RuntimeError(f'no {pattern!r} within {timeout} s')


def query_gametime(server, timeout=15):
    start = server.count()
    server.console('time query gametime')
    lines = wait_lines_since(server, start, GAMETIME.pattern, timeout)
    for line in reversed(lines):
        if match := GAMETIME.search(line):
            return int(match.group(1))
    raise RuntimeError('time query gametime produced no tick count')


def query_entity_count(server, selector, positioned=None, timeout=15):
    start = server.count()
    prefix = f'execute positioned {positioned} ' if positioned else 'execute '
    server.console(f'{prefix}if entity {selector}')
    pattern = f'(?:{EXECUTE_COUNT.pattern}|{EXECUTE_PASS.pattern}|{EXECUTE_FAIL.pattern}|{CONSOLE_REFUSAL.pattern})'
    lines = wait_lines_since(server, start, pattern, timeout)
    for line in lines:
        if match := EXECUTE_COUNT.search(line):
            return int(match.group(1))
        if EXECUTE_PASS.search(line):
            return 1
        if EXECUTE_FAIL.search(line):
            return 0
        if CONSOLE_REFUSAL.search(line):
            raise RuntimeError(f'entity count query failed for {selector}: {line}')
    raise RuntimeError(f'entity count query got no answer for {selector}')


def query_plan_counts(server, counts_by_type):
    return {entity_type: query_entity_count(server, f'@e[type={entity_type}]') for entity_type in counts_by_type}


def format_coord_num(value):
    text = f'{value:.3f}'.rstrip('0').rstrip('.')
    return '0' if text == '-0' else text


def expected_summon_display(summon):
    if summon['has_custom_name']:
        return None
    entity_type = summon['type']
    if entity_family(entity_type) not in ('mob', 'armor_stand'):
        return None
    return entity_type.split(':', 1)[1].replace('_', ' ')


def apply_spawn_plan(server, directory, kind, bots, args, plan, status_fn=entity_load_status):
    setup_started = time.monotonic()
    loaded_before_plan = None
    bot_origin = None
    if bots > 0:
        if kind == 'sunrise':
            names = [f'Bot{i}' for i in range(bots)]
            deadline = time.monotonic() + max(120, bots * args.join_every + 120)
            status = {}
            players = {}
            while time.monotonic() < deadline:
                try:
                    status = status_fn(directory)
                    players = {p['name']: p for p in status.get('players', [])}
                except (subprocess.SubprocessError, OSError, ValueError):
                    status, players = {}, {}
                if all(name in players for name in names) and (status.get('chunks') or 0) > 0:
                    break
                time.sleep(0.5)
            else:
                missing = sorted(set(names) - players.keys())
                raise RuntimeError(f'spawn plan setup timed out waiting for bots/chunks: missing={missing}')
            loaded_before_plan = status.get('chunks')
            bot_origin = [math.floor(v) for v in players[names[0]]['position']]
        else:
            time.sleep(bots * args.join_every)

    bounds = plan['bounds']
    if bounds and plan['chunk_offsets']:
        if bounds['relative'][0] and bounds['relative'][2]:
            origin_cx, origin_cz = 0, 0
        elif not bounds['relative'][0] and not bounds['relative'][2] and bot_origin is not None:
            origin_cx, origin_cz = bot_origin[0] >> 4, bot_origin[2] >> 4
        else:
            origin_cx = origin_cz = None
        if origin_cx is not None:
            far = max(max(abs(cx - origin_cx), abs(cz - origin_cz)) for cx, cz in plan['chunk_offsets'])
            if far > args.simulation_distance:
                raise RuntimeError(
                    f'spawn plan reaches chunk offset {far} beyond simulation distance {args.simulation_distance}')

    freeze_start = server.count()
    server.console('tick freeze')
    wait_lines_since(server, freeze_start, TICK_FROZEN.pattern, 30)

    summons_by_index = {s['command_index']: s for s in plan['summons']}
    admitted_sequence = []
    admitted_by_name = {}
    commands = plan['commands']
    for batch_idx, offset in enumerate(range(0, len(commands), SPAWN_PLAN_BATCH)):
        batch = commands[offset:offset + SPAWN_PLAN_BATCH]
        batch_start = server.count()
        for command in batch:
            server.console(command)
        marker = f'spawn-plan-batch-{batch_idx}'
        server.console(f'say {marker}')
        lines = wait_lines_since(server, batch_start, re.escape(marker), 180)[:-1]
        prior_replies = 0
        for idx, line in enumerate(lines):
            if CONSOLE_REFUSAL.search(line):
                # A syntax_failure prints an error line before `<--[HERE]`; back up if only the latter matched.
                if '<--[HERE]' in line and idx > 0:
                    local_idx = min(max(prior_replies - 1, 0), len(batch) - 1)
                    detail = f'{lines[idx - 1]} | {line}'
                else:
                    local_idx = min(prior_replies, len(batch) - 1)
                    detail = line
                    if idx + 1 < len(lines) and '<--[HERE]' in lines[idx + 1]:
                        detail = f'{line} | {lines[idx + 1]}'
                raise RuntimeError(
                    f'spawn plan refused at command {offset + local_idx + 1} '
                    f'({batch[local_idx]!r}): {detail}')
            if re.search(LOG_MSG, line):
                prior_replies += 1
        batch_summons = [summons_by_index[offset + i] for i in range(len(batch)) if (offset + i) in summons_by_index]
        batch_admitted = [m.group(1) for line in lines if (m := SUMMONED_LINE.search(line))]
        if len(batch_admitted) != len(batch_summons):
            raise RuntimeError(
                f'spawn plan batch {batch_idx} admitted {len(batch_admitted)} of {len(batch_summons)} summons')
        for summon, name in zip(batch_summons, batch_admitted):
            expected = expected_summon_display(summon)
            if expected is not None and name.lower() != expected:
                raise RuntimeError(
                    f'spawn plan command {summon["command_index"] + 1} expected {expected!r}, admitted {name!r}')
            admitted_sequence.append(name)
            admitted_by_name[name] = admitted_by_name.get(name, 0) + 1

    counts_after_plan = query_plan_counts(server, plan['counts_by_type'])
    if counts_after_plan != plan['counts_by_type']:
        raise RuntimeError(
            f'spawn plan live counts differ after replay: expected {plan["counts_by_type"]}, got {counts_after_plan}')

    counts_in_bounds = None
    if bounds and bounds['relative'] in ([True, True, True], [False, False, False]):
        mins = [v - 1.0 for v in bounds['min']]
        deltas = [(hi - lo) + 2.0 for lo, hi in zip(bounds['min'], bounds['max'])]
        dx, dy, dz = (format_coord_num(v) for v in deltas)
        if bounds['relative'] == [True, True, True]:
            positioned = ' '.join(f'~{format_coord_num(v)}' for v in mins)
            selector_fmt = f'@e[type={{entity_type}},dx={dx},dy={dy},dz={dz}]'
        else:
            bx, by, bz = (format_coord_num(v) for v in mins)
            positioned = None
            selector_fmt = f'@e[type={{entity_type}},x={bx},y={by},z={bz},dx={dx},dy={dy},dz={dz}]'
        counts_in_bounds = {
            entity_type: query_entity_count(server, selector_fmt.format(entity_type=entity_type), positioned=positioned)
            for entity_type in plan['counts_by_type']
        }
        if counts_in_bounds != plan['counts_by_type']:
            raise RuntimeError(
                f'spawn plan position check failed: expected {plan["counts_by_type"]}, got {counts_in_bounds}')

    loaded_after_plan = None
    if kind == 'sunrise':
        # The supervisor refreshes `status --json` once per second; wait for a post-plan sample.
        status_deadline = time.monotonic() + 10.0
        total_entities = 0
        while True:
            try:
                status = status_fn(directory)
            except (subprocess.SubprocessError, OSError, ValueError):
                status = {}
            loaded_after_plan = status.get('chunks')
            total_entities = sum(level.get('entities', 0) for level in status.get('levels', []))
            if loaded_after_plan and total_entities >= plan['summon_count']:
                break
            if time.monotonic() >= status_deadline:
                raise RuntimeError(
                    f'spawn plan status check failed: chunks={loaded_after_plan}, entities={total_entities}')
            time.sleep(0.25)

    unfreeze_start = server.count()
    server.console('tick unfreeze')
    wait_lines_since(server, unfreeze_start, TICK_RUNNING.pattern, 30)

    admitted_types = [f'minecraft:{name.lower().replace(" ", "_")}' for name in admitted_sequence]
    return {
        'path': plan['path'],
        'sha256': plan['sha256'],
        'command_count': len(commands),
        'summon_count': plan['summon_count'],
        'planned_counts': plan['counts_by_type'],
        'planned_order_sha256': plan['order_sha256'],
        'admitted_count': len(admitted_sequence),
        'admitted_by_name': dict(sorted(admitted_by_name.items())),
        'admitted_order_sha256': hashlib.sha256('\n'.join(admitted_sequence).encode('utf-8')).hexdigest(),
        'admitted_alternation': plan_alternation(admitted_types),
        'alternation': plan['alternation'],
        'active_chunks': {
            'planned_chunk_offsets': plan['chunk_offsets'],
            'planned_chunk_count': len(plan['chunk_offsets']),
            'loaded_before_plan': loaded_before_plan,
            'loaded_after_plan': loaded_after_plan,
        },
        'counts_after_plan': counts_after_plan,
        'counts_in_bounds': counts_in_bounds,
        'capture_boundaries': {
            'warmup_seconds': args.warmup,
            'setup_seconds': round(time.monotonic() - setup_started, 2),
        },
    }


def spawn_plan_equal(left, right):
    """Compare two run records for equal spawn-plan workloads before comparing timings."""
    mismatches = []
    lp, rp = left.get('spawn_plan'), right.get('spawn_plan')
    if not isinstance(lp, dict) or not isinstance(rp, dict):
        return False, ['missing spawn_plan record']
    for key in ('sha256', 'admitted_count', 'admitted_by_name', 'admitted_order_sha256', 'admitted_alternation',
                'alternation', 'counts_after_plan', 'counts_in_bounds', 'counts_before_measure',
                'counts_after_measure'):
        if lp.get(key) != rp.get(key):
            mismatches.append(f'{key}: {lp.get(key)!r} != {rp.get(key)!r}')
    lc, rc = lp.get('active_chunks') or {}, rp.get('active_chunks') or {}
    for key in ('planned_chunk_count', 'loaded_before_measure', 'loaded_after_measure'):
        if lc.get(key) != rc.get(key):
            mismatches.append(f'active_chunks.{key}: {lc.get(key)!r} != {rc.get(key)!r}')
    lb, rb = lp.get('capture_boundaries') or {}, rp.get('capture_boundaries') or {}
    if lb.get('warmup_seconds') != rb.get('warmup_seconds'):
        mismatches.append(f'capture_boundaries.warmup_seconds: {lb.get("warmup_seconds")!r} != {rb.get("warmup_seconds")!r}')
    for side, b in (('left', lb), ('right', rb)):
        if b.get('gametime_start') is None or b.get('gametime_end') is None or (b.get('ticks_measured') or 0) <= 0:
            mismatches.append(f'{side} missing valid capture_boundaries gametime')
    lw, rw = lb.get('wall_seconds'), rb.get('wall_seconds')
    if lw is None or rw is None or abs(lw - rw) > max(0.1 * max(lw, rw), 2.0):
        mismatches.append(f'capture_boundaries.wall_seconds: {lw!r} vs {rw!r}')
    return not mismatches, mismatches


def prepare_entity_load(server, directory, bots, args, deadline):
    names = [f'Bot{i}' for i in range(bots)]
    players = {}
    while time.monotonic() < deadline:
        try:
            players = {p['name']: p for p in entity_load_status(directory).get('players', [])}
        except (subprocess.SubprocessError, OSError, ValueError):
            players = {}
        if all(name in players for name in names):
            break
        time.sleep(0.5)
    else:
        raise RuntimeError(f'entity load setup timed out waiting for bots: {sorted(set(names) - players.keys())}')

    x, y, z = map(math.floor, players[names[0]]['position'])
    # Keep idle survival bots alive and targetable throughout the run.
    server.console('effect give @a minecraft:resistance infinite 4 true')
    if args.spread_bots:
        server.console('time set midnight')
        server.console('gamerule advance_time false')
        width = math.isqrt(bots - 1) + 1
        for i, name in enumerate(names):
            dx = (i % width) * args.spread_bots
            dz = (i // width) * args.spread_bots
            server.console(f'teleport {name} {x + dx + 0.5} {y} {z + dz + 0.5}')
    else:
        # Soul sand keeps moving the stands after the warm-up. The stone rim holds the water.
        x += 4
        z += 4
        server.console(f'fill {x} {y} {z} {x + 9} {y + 4} {z + 9} stone outline')
        server.console(f'fill {x + 1} {y + 4} {z + 1} {x + 8} {y + 4} {z + 8} air')
        server.console(f'fill {x + 1} {y + 1} {z + 1} {x + 8} {y + 3} {z + 8} water')
        server.console(f'fill {x + 1} {y} {z + 1} {x + 8} {y} {z + 8} soul_sand')
        for i in range(args.water_stands):
            bx = x + 1.5 + i % 8
            bz = z + 1.5 + (i // 8) % 8
            by = y + 1.1 + (i % 7) / 4
            server.console(f'summon armor_stand {bx} {by} {bz}')
    ready = 'entity-load benchmark setup complete'
    server.console(f'say {ready}')
    server.wait_for(re.escape(ready), max(0, deadline - time.monotonic()))


def run_once(kind, bots, behaviour, args, out):
    name = f'{kind}-{behaviour}-{bots}'
    if args.spread_bots:
        name += f'-spread-{args.spread_bots}'
    elif args.water_stands:
        name += f'-water-stands-{args.water_stands}'
    elif args.spawn_plan:
        name += f'-plan-{args.spawn_plan.stem}'
        if args.out is not None:
            name += f'-{args.out.stem}'
    plan = parse_spawn_plan(args.spawn_plan) if args.spawn_plan else None
    directory = out / name
    shutil.rmtree(directory, ignore_errors=True)
    directory.mkdir(parents=True)
    port = args.port = lab.free_port()
    props = dict(PROPERTIES, **{'server-port': str(port), 'level-seed': str(args.seed)})
    props['view-distance'] = str(args.view_distance)
    props['simulation-distance'] = str(args.simulation_distance)
    if args.ground:
        props.update({'level-type': 'minecraft\\:flat', 'generate-structures': 'false', 'gamemode': 'survival'})
    if args.spread_bots:
        # A fixed spawn Y may be above the ground at some of the teleports.
        props['allow-flight'] = 'true'
    (directory / 'server.properties').write_text(''.join(f'{k}={v}\n' for k, v in props.items()))
    (directory / 'eula.txt').write_text('eula=true\n')
    command = server_command(kind, directory, args, props)
    if args.nice:
        command = ['nice', '-n', str(args.nice), *command]
    started = time.time()
    server = Server(command, directory, out / f'{name}.log')
    result = {'server': kind, 'bots': bots, 'behaviour': behaviour}
    entity_load = args.spread_bots or args.water_stands
    bot_process = None
    try:
        server.wait_for(PUMPKIN_READY if kind == 'pumpkin' else DONE, 600)
        result['start_seconds'] = round(time.time() - started, 2)
        # Every bot appears on the world spawn itself, not spread around it, so both servers see the same paths.
        server.console('gamerule respawn_radius 0')
        for rule in filter(None, args.gamerule.split(',')):
            server.console('gamerule ' + rule.replace('=', ' '))
        if args.water_stands:
            server.console('gamerule spawn_mobs false')
        if args.farm:
            # A farm of mobs ~100 blocks east of the spawn, inside the simulation distance and far from
            # the bots: the mobs a player is not near. Cows and villagers (zombies would burn in daylight), two blocks apart so cramming leaves them be.
            for i in range(args.farm):
                x, z = 90 + i % 40 * 2, -80 + i // 40 * 2
                kind = 'minecraft:villager' if i % 2 else 'minecraft:cow'
                server.console(f'summon {kind} {x} 100 {z} {{PersistenceRequired:1b}}')
        time.sleep(5)
        report = out / f'{name}-bots.json'
        plan_budget = max(15, math.ceil(len(plan['commands']) / 150) + 10) if plan else 0
        total = bots * args.join_every + plan_budget + args.warmup + args.seconds
        # The summary comes back on stdout after the per-second lines, so it works over ssh too.
        # No bots: the idle server, measured the same way.
        bots_started = time.monotonic()
        bot_process = subprocess.Popen(['true'] if bots == 0 else [
             *bots_command(args), '--server', f'{args.connect}:{port}', '--bots', str(bots),
             '--behaviour', behaviour, '--join-every', str(args.join_every), '--seconds', str(int(total)),
             '--seed', str(args.seed), '--report', '-',
             *(['--explore-speed', str(args.explore_speed)] if args.explore_speed else []),
             *(['--height', '0', '--ground'] if args.ground else []),
             *(['--capture', str(args.capture)] if args.capture else [])],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        bot_lines = []
        threading.Thread(target=lambda: bot_lines.extend(bot_process.stdout), daemon=True).start()
        # All bots in, then the warm-up.
        plan_record = None
        if entity_load:
            measure_at = bots_started + bots * args.join_every + args.warmup
            prepare_entity_load(server, directory, bots, args, measure_at)
            time.sleep(max(0, measure_at - time.monotonic()))
        elif plan is not None:
            plan_record = apply_spawn_plan(server, directory, kind, bots, args, plan)
            time.sleep(args.warmup)
            counts_before = query_plan_counts(server, plan['counts_by_type'])
            if counts_before != plan['counts_by_type']:
                raise RuntimeError(
                    f'spawn plan counts drifted during warmup: expected {plan["counts_by_type"]}, got {counts_before}')
            plan_record['counts_before_measure'] = counts_before
            if kind == 'sunrise':
                status_before = entity_load_status(directory)
                plan_record['active_chunks']['loaded_before_measure'] = status_before.get('chunks')
                plan_record['active_chunks']['levels_before_measure'] = status_before.get('levels', [])
            plan_record['capture_boundaries']['gametime_start'] = query_gametime(server)
            plan_record['capture_boundaries']['wall_start_unix'] = round(time.time(), 3)
        elif args.entities:
            time.sleep(bots * args.join_every)
            populate(server, args.entities, args.seed)
            time.sleep(args.warmup)
        else:
            time.sleep(bots * args.join_every + args.warmup)
        profiling = start_profile(server, kind, args)
        measure_start = time.time()
        rss, cpu, ticks = [], [], []
        load_samples, sample_failures = [], 0
        _, last_cpu = tree_usage(server.process.pid)
        last_time = time.time()
        next_query = time.time()
        while time.time() - measure_start < args.seconds:
            time.sleep(1)
            now = time.time()
            r, c = tree_usage(server.process.pid)
            rss.append(r)
            cpu.append((c - last_cpu) / (now - last_time) * 100)
            last_cpu, last_time = c, now
            if now >= next_query:
                if entity_load:
                    try:
                        game = entity_load_status(directory)
                        if not game:
                            raise ValueError('no game status sample')
                    except (subprocess.SubprocessError, OSError, ValueError):
                        sample_failures += 1
                    else:
                        ticks.append(game['mspt'])
                        load_samples.append({
                            'seconds': round(now - measure_start, 2),
                            'tps': game['tps'],
                            'mspt': game['mspt'],
                            'levels': game.get('levels', []),
                            'players': {
                                p['name']: {
                                    'ping_ms': p['ping_ms'],
                                    'position': p['position'],
                                    'pending_send_bytes': p.get('pending_send_bytes'),
                                }
                                for p in game['players']
                            },
                        })
                elif (t := tick_query(server)) is not None:
                    ticks.append(t)
                next_query = now + 5
        if plan_record is not None:
            wall_end = time.time()
            gametime_end = query_gametime(server)
            counts_after = query_plan_counts(server, plan['counts_by_type'])
            if counts_after != plan['counts_by_type']:
                raise RuntimeError(
                    f'spawn plan counts drifted during measurement: expected {plan["counts_by_type"]}, got {counts_after}')
            plan_record['counts_after_measure'] = counts_after
            if kind == 'sunrise':
                status_after = entity_load_status(directory)
                plan_record['active_chunks']['loaded_after_measure'] = status_after.get('chunks')
                plan_record['active_chunks']['levels_after_measure'] = status_after.get('levels', [])
            bounds_rec = plan_record['capture_boundaries']
            bounds_rec['gametime_end'] = gametime_end
            bounds_rec['ticks_measured'] = gametime_end - bounds_rec['gametime_start']
            bounds_rec['wall_end_unix'] = round(wall_end, 3)
            bounds_rec['wall_seconds'] = round(wall_end - bounds_rec['wall_start_unix'], 3)
            result['spawn_plan'] = plan_record
        bot_process.wait(timeout=total + 120)
        time.sleep(0.5)
        measured, rest = [], []
        for line in list(bot_lines):
            try:
                sample = json.loads(line)
            except ValueError:
                sample = None
            if isinstance(sample, dict) and 't' in sample:
                measured.append(sample)
            elif isinstance(sample, dict) and set(sample) == {'spawn'}:
                # The first bot's spawn position (sunrise-bots prints it for perf_bench --server-bots).
                continue
            else:
                rest.append(line)
        window = [l for l in measured if l['t'] >= measured[-1]['t'] - args.seconds] if measured else []
        summary_text = ''.join(rest)
        summary = json.loads(summary_text) if summary_text.strip() else {}
        report.write_text(json.dumps(summary, indent=2) + '\n')
        mean = lambda xs: round(statistics.fmean(xs), 2) if xs else None
        per_bot = summary.get('per_bot', [])
        by_behaviour = {}
        for b in per_bot:
            by_behaviour.setdefault(b['behaviour'], []).append(b)
        result.update({
            'mspt': {k: mean([t[k] for t in ticks]) for k in ('average', 'p50', 'p95', 'p99')},
            'mspt_worst_p99': max((t['p99'] for t in ticks), default=None),
            # /tick query reports times, not the rate: 20 while the average fits in 50 ms.
            'tps': round(min(20.0, 1000 / max(statistics.fmean([t['average'] for t in ticks]), 1e-9)), 2) if ticks else None,
            'rss_mb': {'mean': mean([r / 1e6 for r in rss]), 'max': round(max(rss) / 1e6, 1) if rss else None},
            'cpu_percent': mean(cpu),
            'chunks_per_second': mean([l['chunks_per_second'] for l in window]),
            # Over the measured window: different chunks reaching the bots, chunks they had dropped and got
            # again (walking back), and ticks the bots stood still waiting for their own chunk.
            **({k + '_per_second': round((window[-1][k] - window[0][k]) / max(len(window) - 1, 1), 2)
                for k in ('unique', 'forgotten', 'waited_ticks')} if len(window) > 1 else {}),
            'chunks_total': summary.get('chunks'),
            # Per bot over the whole run: every chunk received, the different ones, and those sent again
            # while the bot still held them.
            'chunks_per_bot': {k: mean([b['chunks'] for b in v]) for k, v in by_behaviour.items()},
            'unique_chunks_per_bot': {k: mean([b['unique_chunks'] for b in v]) for k, v in by_behaviour.items()},
            'resent': summary.get('resent'),
            'pulled_back': summary.get('pulled_back'),
            'moved_too_quickly': sum('moved too quickly!' in l for l in server.since(0)),
            'moved_wrongly': sum('moved wrongly!' in l for l in server.since(0)),
            'bots_joined': summary.get('joined'),
            # From the bot's first packet to its spawn position, in ms.
            'join_ms': summary.get('join_time'),
            'bots_failed': [b for b in summary.get('per_bot', []) if b.get('error')],
            'tick_queries': len(ticks),
        })
        if entity_load:
            if not load_samples:
                raise RuntimeError('entity load benchmark collected no server status samples')
            result['tps'] = mean([sample['tps'] for sample in load_samples])
            result['entity_load'] = {'samples': load_samples, 'failed_samples': sample_failures}
        if profiling:
            finish_profile(server, directory, result)
    except Exception as e:  # a failed run is reported, and the next one still runs
        result['error'] = str(e)
    finally:
        if bot_process is not None and bot_process.poll() is None:
            bot_process.kill()
            bot_process.wait()
        server.stop()
    return result


# How far apart two servers' chunks a second (sent, and new) may be and still count as the same work: 10 %,
# or a chunk a second when there are few.
EQUAL_WORK = 0.10


def work(runs):
    """Each pass and bot count that ran on more than one server: every server's chunks sent and new chunks a
    second as a share of the busiest one's, the ticks a second its bots stood waiting for their own chunk,
    and whether the work was equal (within EQUAL_WORK on both)."""
    groups = {}
    for r in runs:
        if 'error' not in r:
            groups.setdefault((r['behaviour'], r['bots'], r.get('round', 0)), []).append(r)
    rows = []
    for (behaviour, bots, round_), group in groups.items():
        if len(group) < 2:
            continue
        row = {'behaviour': behaviour, 'bots': bots, 'round': round_, 'servers': {}, 'equal': True}
        for key in ('chunks_per_second', 'unique_per_second'):
            top = max(r.get(key) or 0 for r in group)
            for r in group:
                value = r.get(key) or 0
                share = round(value / top, 3) if top else 1.0
                row['servers'].setdefault(r['server'], {})[key] = {'value': value, 'share': share}
                if top - value > max(EQUAL_WORK * top, 1.0):
                    row['equal'] = False
        for r in group:
            row['servers'][r['server']]['waited_ticks_per_second'] = r.get('waited_ticks_per_second')
        rows.append(row)
    return rows


def versions(kinds):
    """The Paper build and the Fabric loader and Lithium versions that ran, for the report."""
    out = {}
    if 'paper' in kinds:
        out['paper_build'] = paper_jar()[1]
    if 'fabric' in kinds:
        out.update(fabric_mods()[1])
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--servers', default='sunrise,vanilla', help='sunrise, vanilla, paper, fabric (Lithium), pumpkin')
    parser.add_argument('--bots', default='1,10,25,50')
    parser.add_argument('--behaviour', default='walk,explore', help='one pass per behaviour (comma-separated)')
    parser.add_argument('--join-every', type=float, default=1.0)
    parser.add_argument('--capture', type=Path, help='capture first bot play packets for protocol replay (overwritten each run)')
    parser.add_argument('--warmup', type=int, default=60)
    parser.add_argument('--seconds', type=int, default=300)
    parser.add_argument('--seed', type=int, default=12345)
    parser.add_argument('--view-distance', type=int, default=int(PROPERTIES['view-distance']),
                        help='server view distance in chunks')
    parser.add_argument('--simulation-distance', type=int, default=int(PROPERTIES['simulation-distance']),
                        help='server simulation distance in chunks')
    parser.add_argument('--explore-speed', type=float, default=0,
                        help='blocks a second the explore bots fly (default: the bots\' 22, as fast as chunks '
                             'come); a speed both servers keep up with makes the explore pass equal work')
    parser.add_argument('--gamerule', default='',
                        help="more game rules for both servers, 'name=value,...' (locator_bar=false: Sunrise has "
                             "no locator bar yet)")
    parser.add_argument('--entities', default='', metavar='ITEMS,CARTS,MOBS',
                        help='fill the level with this many dropped items, minecarts and chickens once the bots are in')
    parser.add_argument('--heap', default='4g', help='the Java heap, -Xms and -Xmx (vanilla, Paper, Fabric)')
    parser.add_argument('--out', type=Path, default=None, help='the report (JSON)')
    parser.add_argument('--nice', type=int, default=0, help='run the servers under nice -n N')
    parser.add_argument('--farm', type=int, default=0,
                        help='summon this many mobs ~100 blocks from the spawn, away from the bots')
    scenarios = parser.add_mutually_exclusive_group()
    scenarios.add_argument('--spread-bots', type=int, default=0, metavar='BLOCKS',
                           help='teleport idle bots onto a grid in a flat world for natural spawning')
    scenarios.add_argument('--water-stands', type=int, default=0, metavar='COUNT',
                           help='summon armor stands into a bubble-column tank near idle bots')
    scenarios.add_argument('--spawn-plan', type=Path, default=None, metavar='PATH',
                           help='replay a UTF-8 file of console commands in order while frozen before warm-up')
    parser.add_argument('--ground', action='store_true',
                        help='a flat survival world, the bots walking on its ground and saying so in every move')
    parser.add_argument('--bots-via', default='', help="a command prefix to run the bots elsewhere ('ssh host')")
    parser.add_argument('--bots-bin', default='', help='sunrise-bots (on the --bots-via machine)')
    parser.add_argument('--connect', default='127.0.0.1', help='the address the bots reach the server at')
    parser.add_argument('--pumpkin', type=Path, default=None, help='the Pumpkin binary (--servers pumpkin)')
    parser.add_argument('--profile', nargs='?', const='', default=None, metavar='ARGS',
                        help="record Sunrise's measure window with sunrise-report (ARGS: its flags, as "
                             "--profile=--no-samples) and attach the run's record to the capture")
    parser.add_argument('--repeat', type=int, default=1,
                        help='rounds: every server and bot count once per round, the servers alternated')
    args = parser.parse_args()
    if not 2 <= args.view_distance <= 32 or not 2 <= args.simulation_distance <= 32:
        parser.error('view and simulation distances must be between 2 and 32 chunks')
    if args.spread_bots < 0 or args.water_stands < 0:
        parser.error('entity load scenario values must be nonnegative')
    if args.spread_bots or args.water_stands:
        if args.servers != 'sunrise' or args.behaviour != 'idle' or not args.ground:
            parser.error('entity load scenarios require --servers sunrise --behaviour idle --ground')
        if args.entities or args.farm or any(int(n) < 1 for n in args.bots.split(',')):
            parser.error('entity load scenarios require at least one bot and their own entity setup')
    if args.spawn_plan is not None:
        if args.entities or args.farm:
            parser.error('--spawn-plan cannot be combined with --entities or --farm')
        if not args.spawn_plan.is_file():
            parser.error(f'--spawn-plan file not found: {args.spawn_plan}')
        try:
            parse_spawn_plan(args.spawn_plan)
        except (OSError, UnicodeDecodeError, ValueError) as e:
            parser.error(f'invalid --spawn-plan: {e}')
    args.pumpkin_files = None
    out = lab.LOCAL / 'server-bench'
    out.mkdir(parents=True, exist_ok=True)
    runs = []
    for round_ in range(args.repeat):
        for behaviour in args.behaviour.split(','):
            for bots in [int(b) for b in args.bots.split(',')]:
                for kind in args.servers.split(','):
                    print(f'{kind}, {bots} {behaviour} bots...', flush=True)
                    result = run_once(kind, bots, behaviour, args, out)
                    result['round'] = round_
                    runs.append(result)
                    print(json.dumps(result), flush=True)
    report = {
        'kind': 'sunrise-server-benchmark',
        'date': datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='seconds'),
        'machine': {'system': platform.system(), 'machine': platform.machine(), 'cpus': os.cpu_count()},
        'commit': subprocess.run(['git', 'rev-parse', 'HEAD'], cwd=ROOT, capture_output=True, text=True).stdout.strip(),
        'java': subprocess.run(['java', '--version'], capture_output=True, text=True).stdout.splitlines()[:1],
        'versions': versions(args.servers.split(',')),
        'settings': {**{k: v for k, v in vars(args).items() if k != 'pumpkin_files'}, 'out': str(args.out),
                     'pumpkin': str(args.pumpkin) if args.pumpkin else None,
                     'capture': str(args.capture) if args.capture else None,
                     'spawn_plan': str(args.spawn_plan) if args.spawn_plan else None,
                     'properties': {**PROPERTIES, 'view-distance': str(args.view_distance),
                                    'simulation-distance': str(args.simulation_distance)}},
        'runs': runs,
        'work': work(runs),
    }
    path = args.out or out / 'report.json'
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(report, indent=2) + '\n')
    print(f'\n{"server":8} {"pass":8} {"bots":>4} {"start s":>8} {"MSPT":>6} {"P95":>6} {"P99":>6} {"RSS MB":>7} '
          f'{"CPU %":>6} {"chunks/s":>8} {"/bot":>6} {"resent":>6} {"pulled":>6} {"joined":>6} {"join ms":>7}')
    for r in runs:
        if 'error' in r:
            print(f'{r["server"]:8} {r["behaviour"]:8} {r["bots"]:>4}  failed: {r["error"].splitlines()[0]}')
            continue
        # A mixed pass: every bot's.
        per_bot = r['chunks_per_bot'].get(r['behaviour']) or round((r['chunks_total'] or 0) / max(r['bots'], 1))
        print(f'{r["server"]:8} {r["behaviour"]:8} {r["bots"]:>4} {r["start_seconds"]:>8} {r["mspt"]["average"]!s:>6} '
              f'{r["mspt"]["p95"]!s:>6} {r["mspt"]["p99"]!s:>6} {r["rss_mb"]["mean"]!s:>7} {r["cpu_percent"]!s:>6} '
              f'{r["chunks_per_second"]!s:>8} {per_bot!s:>6} {r["resent"]!s:>6} {r["pulled_back"]!s:>6} '
              f'{r["bots_joined"]!s:>6} {(r.get("join_ms") or {}).get("p50_ms")!s:>7}')
    if report['work']:
        print(f'\nWork, against the busiest server (chunks a second sent, new; ticks a second bots waited):')
        for row in report['work']:
            cells = '  '.join(
                f'{server} {w["chunks_per_second"]["value"]} ({w["chunks_per_second"]["share"]:.0%}), '
                f'{w["unique_per_second"]["value"]} ({w["unique_per_second"]["share"]:.0%}), '
                f'{w["waited_ticks_per_second"]}' for server, w in row['servers'].items())
            print(f'{row["behaviour"]:8} {row["bots"]:>4}  {"equal" if row["equal"] else "NOT EQUAL"}  {cells}')
    print(f'\nWrote {path}')
    if args.spawn_plan is not None and any('error' in r for r in runs):
        return 1


if __name__ == '__main__':
    sys.exit(main())
