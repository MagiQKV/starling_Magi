#!/usr/bin/env python3
"""Block entity number fields loaded from disk in another type, saved and reloaded, against vanilla 26.3.

Vanilla reads a block entity's number fields with `get*Or` (any number type, through the number tag's own
conversion, and a default for anything else) and saves them in the field's type: a hopper's `TransferCooldown` and a
comparator's `OutputSignal` with `getIntOr` and `putInt` (`HopperBlockEntity`, `ComparatorBlockEntity`), a shelf's
`align_items_to_bottom` and a sign's `is_waxed` with `getBooleanOr`, a spawner's `Delay` with `getShortOr` and an end
gateway's `Age` with `getLongOr`. A lectern's `Page` is clamped into its book (`Mth.clamp(Page, 0, pages - 1)`) and a
beacon's `Levels` is never loaded (0 until `updateBase`). A world holds them in another type when a tool, an old save or
an edited file wrote it so. Vanilla 26.3 makes one flat world and saves these block entities far from spawn, then this
script rewrites their values in the region file in other number types and as strings. Vanilla's dedicated server and
Sunrise's (`sunrise-client --dedicated --nogui`) each load a copy, with no player on it and ticks frozen: the console
forceloads the chunk (its first load, from disk), reads each value back (`data get block <pos> <key>`), changes a block
of the chunk away from them (so the chunk is saved), saves (`save-all flush`) and stops. The script reads the saved
fields, typed, from the region file (and checks the chunk was written again), then the server starts once more and reads
them back. Every reply and every saved field must match vanilla's exactly, number type included.

    python3 tools/test_redstone_reload_parity.py [--binary PATH]
"""
import argparse
import os
from pathlib import Path
import re
import shutil
import struct
import sys
import time
import zlib

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, test_locator_bar_parity as net, test_rust_parity as base
from tools.test_dedicated_server_parity import Server

NAME = 'redstone-reload-parity'
# The block entities sit in one chunk (992..1007 on x and z), a row each, two blocks apart so none reads another.
X, Y, Z = 992, -60, 992
INTS = ['7', '23s', '-1b', '4294967297L', '-1.5f', '15.75d', '"wrong"']
# (block, block entity key, the values it is given by SNBT): one block entity per value.
CASES = [
    ('minecraft:hopper', 'TransferCooldown', INTS),
    ('minecraft:comparator', 'OutputSignal', INTS),
    ('minecraft:oak_shelf', 'align_items_to_bottom', ['256', '2b', '1.5d', '-0.5f', '"true"']),
    ('minecraft:spawner', 'Delay', ['10000000000d', '23', '70000', '-1.5f', '"wrong"']),
    ('minecraft:end_gateway', 'Age', ['-1.5d', '-1.5f', '7', '23s', '"wrong"']),
    ('minecraft:oak_sign', 'is_waxed', ['2b', '256', '1.5d', '"wrong"']),
    ('minecraft:lectern[has_book=true]', 'Page', ['10s', '10', '-1', '1.5d', '"wrong"']),
    ('minecraft:beacon', 'Levels', ['4s', '4', '-1', '1.5d', '"wrong"']),
]
# The other fields a block is placed with: a lectern's two-page book.
PLACED = {
    'minecraft:lectern[has_book=true]':
        'Book:{id:"minecraft:writable_book",count:1,components:{"minecraft:writable_book_content":{pages:["a","b"]}}},',
}
# A block of the chunk away from the block entities: setting it makes the chunk unsaved.
DIRT = (X + 15, Y, Z + 15)
KINDS = {1: 'byte', 2: 'short', 3: 'int', 4: 'long', 5: 'float', 6: 'double', 8: 'string'}


def say(line):
    """A console reply without the log prefix (vanilla's `[time] [thread/LEVEL]: `, Sunrise's own)."""
    return re.sub(r'^.*?\]: ', '', line).strip()


class Console:
    def __init__(self, server):
        self.server, self.n = server, 0

    def __call__(self, *commands, timeout=60):
        self.n += 1
        mark = f'RELOADMARK{self.n}X'
        start = len(self.server.lines)
        for command in commands:
            self.server.console(command)
        self.server.console('say ' + mark)
        end = time.time() + timeout
        while time.time() < end:
            lines = self.server.lines[start:]
            for i, line in enumerate(lines):
                if mark in line:
                    return [say(l) for l in lines[:i]]
            if self.server.process.poll() is not None:
                raise AssertionError(f'{self.server.log_path.name}: the server exited')
            time.sleep(0.02)
        raise AssertionError(f'{self.server.log_path.name}: no reply to {commands[:1]} in {timeout} s')

    def until(self, command, reply, timeout=120):
        end = time.time() + timeout
        while time.time() < end:
            if any(reply in l for l in self(command)):
                return
            time.sleep(0.25)
        raise AssertionError(f'{self.server.log_path.name}: {command!r} never answered {reply!r}')


def overworld(command):
    # Sunrise keeps the level an `execute in` named for the next plain command: name the level every time.
    return 'execute in minecraft:overworld run ' + command


def positions():
    for row, (block, key, values) in enumerate(CASES):
        for i, value in enumerate(values):
            yield block, key, value, (X + i, Y, Z + 2 * row)


def read(console):
    return [line for block, key, value, (x, y, z) in positions()
            for line in console(overworld(f'data get block {x} {y} {z} {key}'))]


# NBT, kept exact: (tag id, value) for every tag, so a rewrite changes only what it is told to.
def read_tag(data, at, tag):
    def take(fmt):
        nonlocal at
        size = struct.calcsize(fmt)
        value = struct.unpack_from(fmt, data, at)
        at += size
        return value
    if tag in (1, 2, 3, 4, 5, 6):
        return (tag, take('>' + 'bhiqfd'[tag - 1])[0]), at
    if tag in (7, 11, 12):
        (n,) = take('>i')
        return (tag, list(take(f'>{n}' + {7: 'b', 11: 'i', 12: 'q'}[tag]))), at
    if tag == 8:
        (n,) = take('>H')
        text = data[at:at + n]
        return (8, text), at + n
    if tag == 9:
        inner, n = take('>bi')
        items = []
        for _ in range(max(n, 0)):
            item, at = read_tag(data, at, inner)
            items.append(item)
        return (9, (inner, items)), at
    if tag == 10:
        out = []
        while True:
            (t,) = take('>b')
            if t == 0:
                return (10, out), at
            (n,) = take('>H')
            name = data[at:at + n]
            at += n
            value, at = read_tag(data, at, t)
            out.append((name, value))
    raise ValueError(f'bad NBT tag {tag}')


def write_tag(tag):
    kind, value = tag
    if kind in (1, 2, 3, 4, 5, 6):
        return struct.pack('>' + 'bhiqfd'[kind - 1], value)
    if kind in (7, 11, 12):
        return struct.pack('>i', len(value)) + struct.pack(f'>{len(value)}' + {7: 'b', 11: 'i', 12: 'q'}[kind], *value)
    if kind == 8:
        return struct.pack('>H', len(value)) + value
    if kind == 9:
        inner, items = value
        return struct.pack('>bi', inner, len(items)) + b''.join(write_tag(item) for item in items)
    return b''.join(struct.pack('>bH', v[0], len(n)) + n + write_tag(v) for n, v in value) + b'\0'


def snbt_tag(text):
    """The few SNBT values CASES holds, as tags."""
    if text.startswith('"'):
        return (8, text.strip('"').encode())
    kind = {'b': 1, 's': 2, 'L': 4, 'f': 5, 'd': 6}.get(text[-1], 3)
    number = text[:-1] if kind != 3 else text
    return (kind, float(number) if kind in (5, 6) else int(number))


def region_path(world):
    # 26.3 keeps each level's regions under dimensions/<namespace>/<path>/ (the Overworld's too).
    return world / 'dimensions' / 'minecraft' / 'overworld' / 'region' / f'r.{X >> 9}.{Z >> 9}.mca'


def region_chunks(data):
    """Each saved chunk of a region file's bytes: its index, its root tag's header and its root tag."""
    for i in range(1024):
        offset = int.from_bytes(data[i * 4:i * 4 + 3], 'big')
        if offset == 0:
            continue
        start = offset * 4096
        (length,) = struct.unpack_from('>i', data, start)
        if data[start + 4] != 2:
            raise AssertionError(f'chunk {i} is not zlib-compressed')
        raw = zlib.decompress(bytes(data[start + 5:start + 4 + length]))
        (root_kind,) = struct.unpack_from('>b', raw, 0)
        (name_size,) = struct.unpack_from('>H', raw, 1)
        root, _ = read_tag(raw, 3 + name_size, root_kind)
        yield i, raw[:3 + name_size], root


def chunk_index(x, z):
    return (x >> 4 & 31) + (z >> 4 & 31) * 32


def block_entities(root):
    """Each block entity of a chunk's root tag: its position and its fields (a list the caller may change)."""
    for name, (_, rows) in root[1]:
        if name == b'block_entities':
            for _, fields in rows[1]:
                ints = {n: v[1] for n, v in fields if v[0] == 3}
                yield (ints.get(b'x'), ints.get(b'y'), ints.get(b'z')), fields


def rewrite_region(region, wanted):
    """Every chunk of `region` again, with the block entities at the positions of `wanted` given those values."""
    data = region.read_bytes()
    chunks, done = {}, set()
    for i, head, root in region_chunks(data):
        for pos, fields in block_entities(root):
            if pos in wanted:
                key, value = wanted[pos]
                if not any(n == key.encode() for n, _ in fields):
                    raise AssertionError(f'{region}: the block entity at {pos} has no {key}')
                fields[:] = [(n, snbt_tag(value) if n == key.encode() else v) for n, v in fields]
                done.add(pos)
        chunks[i] = head + write_tag(root)
    missing = set(wanted) - done
    if missing:
        raise AssertionError(f'{region}: no saved block entity at {sorted(missing)}')
    header, body = bytearray(8192), bytearray()
    header[4096:8192] = data[4096:8192]
    for i, raw in sorted(chunks.items()):
        packed = zlib.compress(raw)
        entry = struct.pack('>ib', len(packed) + 1, 2) + packed
        entry += b'\0' * (-len(entry) % 4096)
        sector = 2 + len(body) // 4096
        header[i * 4:i * 4 + 4] = (sector << 8 | len(entry) // 4096).to_bytes(4, 'big')
        body += entry
    region.write_bytes(bytes(header + body))


def saved_chunk(region):
    """The root tag of the tested chunk as `region` holds it."""
    for i, _, root in region_chunks(region.read_bytes()):
        if i == chunk_index(X, Z):
            return root
    raise AssertionError(f'{region}: the chunk at {X} {Z} is not saved')


def saved_fields(root):
    """Each tested field as the chunk saved it, typed: `disk <block> <pos> <key> <type>:<value>`."""
    entities = dict(block_entities(root))
    lines = []
    for block, key, _, pos in positions():
        fields = dict(entities.get(pos, ()))
        kind, value = fields.get(key.encode(), (0, None))
        lines.append(f'disk {block} {" ".join(map(str, pos))} {key} {KINDS.get(kind, kind)}:{value!r}')
    return lines


def saved_world(command, build, world):
    """The flat world with the block entities placed by vanilla, saved, then given the other types on disk."""
    directory = build / 'placed'
    net.server_dir(directory, world)
    server = Server(command, directory, 'placed')
    try:
        server.wait_for(r'Done \(')
        console = Console(server)
        console(overworld(f'forceload add {X} {Z}'))
        console.until(overworld(f'execute if loaded {X} {Y} {Z}'), 'Test passed')
        console(*(overworld(f'setblock {x} {y} {z} {block}{{{PLACED.get(block, "")}{key}:0}}')
                  for block, key, _, (x, y, z) in positions()))
        console(overworld(f'forceload remove {X} {Z}'))
        start = len(server.lines)
        server.console('save-all flush')
        server.wait_for('Saved the game', timeout=120, after=start)
    finally:
        server.stop()
    out = build / 'world'
    shutil.rmtree(out, ignore_errors=True)
    shutil.copytree(directory / 'world', out)
    rewrite_region(region_path(out), {(x, y, z): (key, value) for _, key, value, (x, y, z) in positions()})
    return out


def start(command, directory, label):
    server = Server(command, directory, label)
    server.wait_for(r'Done \(')
    console = Console(server)
    console('tick freeze', 'gamerule random_tick_speed 0')
    console(overworld(f'forceload add {X} {Z}'))
    console.until(overworld(f'execute if loaded {X} {Y} {Z}'), 'Test passed')
    return server, console


def run_side(label, command, build, world):
    """The replies after the first load, the saved fields after a save, and the replies after a restart."""
    directory = build / label
    net.server_dir(directory, world)
    region = region_path(directory / 'world')
    before = saved_chunk(region)
    server, console = start(command, directory, label)
    try:
        loaded = read(console)
        console(overworld(f'setblock {" ".join(map(str, DIRT))} minecraft:stone'))
        at = len(server.lines)
        server.console('save-all flush')
        server.wait_for('Saved the game', timeout=120, after=at)
        # The ticket is saved with the world: kept, the restart would load and tick the chunk before `tick freeze`.
        console(overworld(f'forceload remove {X} {Z}'))
    finally:
        server.stop()
    after = saved_chunk(region)
    if after == before:
        raise AssertionError(f'{label}: the chunk at {X} {Z} was not saved again (see {server.log_path})')
    # A new process: the second read loads the chunk from the region file the first one wrote.
    server, console = start(command, directory, label + '-restarted')
    try:
        reloaded = read(console)
    finally:
        server.stop()
    return ['loaded ' + l for l in loaded] + saved_fields(after) + ['reloaded ' + l for l in reloaded]


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    parser.add_argument('--binary', type=Path, help='an existing sunrise-client')
    args = parser.parse_args()
    lock, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / NAME
    shutil.rmtree(build, ignore_errors=True)
    build.mkdir(parents=True)
    dependencies = os.pathsep.join(map(str, [jars['server'], *libraries]))
    vanilla = ['java', '-Xmx2g', '-Duser.timezone=UTC', '-cp', dependencies, 'net.minecraft.server.Main', 'nogui']
    if args.binary:
        binary = args.binary.resolve(strict=True)
    else:
        import subprocess
        # One line, as CI's warm-up step (parity.yml) finds this build by it.
        cargo = ['cargo', 'build', '--locked', '--profile', 'fast', '-p']
        subprocess.run([*cargo, 'sunrise-game', '--bin', 'sunrise-client', *lab.VANILLA_GAME], cwd=lab.ROOT, check=True)
        binary = lab.binary(lab.cargo_target() / 'fast', 'sunrise-client').resolve(strict=True)
    sunrise = [binary, '--resources', lab.RESOURCES, '--dedicated', '--nogui']
    world = saved_world(vanilla, build, net.generate_world(vanilla, build))
    expected = run_side('vanilla', vanilla, build, world)
    actual = run_side('sunrise', sunrise, build, world)
    (build / 'vanilla.txt').write_text('\n'.join(expected) + '\n')
    (build / 'sunrise.txt').write_text('\n'.join(actual) + '\n')
    wanted = sum(len(values) for _, _, values in CASES)
    if sum('has the following block data' in l for l in expected) != 2 * wanted:
        raise AssertionError(f'vanilla did not answer every read (see {build}/vanilla.txt)')
    if any(l.startswith('disk ') and ' 0:None' in l for l in expected):
        raise AssertionError(f'vanilla did not save every tested field (see {build}/vanilla.txt)')
    if expected != actual:
        import difflib
        raise AssertionError('the replies or saved fields differ:\n' + '\n'.join(
            difflib.unified_diff(expected, actual, 'vanilla', 'sunrise', n=0, lineterm='')))
    print(f'redstone reload: {wanted} block entity fields read, saved and read again after a restart the same')
    return 0


if __name__ == '__main__':
    sys.exit(main())
