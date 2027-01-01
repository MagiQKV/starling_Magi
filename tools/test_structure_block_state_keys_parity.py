#!/usr/bin/env python3
"""Block states keyed `Name`/`Properties` against `id`/`properties`, in templates and entity NBT, against 26.3.

`BlockStateFieldNamesFix` (DataVersion 5006) renamed a block state compound's `Name` and `Properties` to `id` and
`properties`. 26.3 reads only the new keys: `NbtUtils.readBlockState` in `StructureTemplate.load`, and
`BlockState.CODEC` (a block name, or `id` with `properties`) in an entity's fields. Both set each property alone: a
missing, bad or unknown one leaves the others. Old data gets the rename from the data fixers:
`TemplateSource.readStructure` upgrades a template from its DataVersion, 500 when it has none. Command NBT skips them.

In one forceloaded chunk of a flat 26.3 world, with ticks frozen, vanilla's dedicated server and Sunrise's
(`sunrise-client --dedicated --nogui`) each place three templates from the world's `generated` folder (current,
unstamped, and one of 1.19.4 with `minecraft:grass`), test each placed block against a few states
(`execute if block`), summon block displays and falling blocks with each kind of state, merge states into falling
blocks (`data merge entity`), and read the states back (`data get entity`). Every reply must match vanilla's exactly.

    python3 tools/test_structure_block_state_keys_parity.py [--binary PATH]
"""
import argparse
import gzip
import os
from pathlib import Path
import re
import shutil
import struct
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, test_locator_bar_parity as net, test_rust_parity as base
from tools import test_redstone_reload_parity as reload

NAME = 'structure-block-state-keys-parity'
X, Y, Z = reload.X, reload.Y, reload.Z
DATA_VERSION = int(re.search(r'DATA_VERSION: i32 = (\d+);',
                             (ROOT / 'crates/sunrise-core/src/version.rs').read_text()).group(1))


def string(text):
    return (8, text.encode())


def compound(*fields):
    return (10, [(key.encode(), value) for key, value in fields])


def ints(*values):
    return (9, (3, [(3, v) for v in values]))


def state(key, name, properties=None, properties_key=None):
    fields = [(key, string(name))]
    if properties:
        fields.append((properties_key, compound(*((k, string(v)) for k, v in properties.items()))))
    return compound(*fields)


STAIRS = {'facing': 'east', 'half': 'bottom', 'shape': 'straight', 'waterlogged': 'false'}
# (file, DataVersion or None, palette): one block per palette entry, in a row along x.
TEMPLATES = [
    ('stamped', DATA_VERSION, [state('id', 'minecraft:stone'),
                               state('id', 'minecraft:oak_stairs', STAIRS, 'properties')]),
    ('unstamped', None, [state('Name', 'minecraft:stone'),
                         state('Name', 'minecraft:oak_stairs', {'facing': 'east'}, 'Properties')]),
    # 1.19.4's: its grass is 1.20.3's short grass.
    ('old', 3337, [state('Name', 'minecraft:grass'),
                   state('Name', 'minecraft:oak_stairs', STAIRS, 'Properties')]),
]
CANDIDATES = ['minecraft:air', 'minecraft:stone', 'minecraft:short_grass', 'minecraft:oak_stairs',
              'minecraft:oak_stairs[facing=east]']
# Stairs states with partial, bad, unknown or old-key properties (each one is read alone), and an unknown block.
ODD = {
    'partial': '{id:"minecraft:oak_stairs",properties:{facing:"east"}}',
    'bad_value': '{id:"minecraft:oak_stairs",properties:{facing:"up",half:"top"}}',
    'unknown_key': '{id:"minecraft:oak_stairs",properties:{facing:"east",color:"red"}}',
    'number_value': '{id:"minecraft:oak_stairs",properties:{facing:1,half:"top"}}',
    'mixed_keys': '{id:"minecraft:oak_stairs",Properties:{facing:"east"}}',
    'unknown_block': '{id:"minecraft:missing"}',
}
GRAVEL = '{id:"minecraft:gravel"}'
# (tag, entity, the state field, its SNBT): each summoned, then its field read back.
ENTITIES = [
    ('display_name', 'block_display', 'block_state', '{Name:"minecraft:stone"}'),
    ('display_id', 'block_display', 'block_state', '{id:"minecraft:stone"}'),
    ('display_text', 'block_display', 'block_state', '"minecraft:stone"'),
    ('falling_name', 'falling_block', 'BlockState', '{Name:"minecraft:gravel"}'),
    ('falling_merged', 'falling_block', 'BlockState', GRAVEL),
    *((f'display_{k}', 'block_display', 'block_state', v) for k, v in ODD.items()),
    *((f'falling_{k}', 'falling_block', 'BlockState', v) for k, v in ODD.items()),
    *((f'merged_{k}', 'falling_block', 'BlockState', GRAVEL) for k in ODD),
]
# (tag, the state merged into that falling block)
MERGES = [('falling_merged', '{Name:"minecraft:stone"}'), *((f'merged_{k}', v) for k, v in ODD.items())]


def write_template(path, version, palette):
    blocks = [compound(('pos', ints(i, 0, 0)), ('state', (3, i))) for i in range(len(palette))]
    fields = [('size', ints(len(palette), 1, 1)), ('palette', (9, (10, palette))), ('blocks', (9, (10, blocks))),
              ('entities', (9, (10, [])))]
    if version is not None:
        fields.insert(0, ('DataVersion', (3, version)))
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(gzip.compress(b'\x0a' + struct.pack('>H', 0) + reload.write_tag(compound(*fields))))


def run_side(label, command, build, world):
    directory = build / label
    net.server_dir(directory, world)
    for name, version, palette in TEMPLATES:
        write_template(directory / 'world/generated/sunrise_keys/structure' / f'{name}.nbt', version, palette)
    server, console = reload.start(command, directory, label)
    lines = []
    try:
        for i, (name, version, palette) in enumerate(TEMPLATES):
            z = Z + 2 * i
            place = reload.overworld(f'place template sunrise_keys:{name} {X} {Y} {z}')
            lines += [f'{name}: {l}' for l in console(place)]
            for x in range(len(palette)):
                for candidate in CANDIDATES:
                    test = reload.overworld(f'execute if block {X + x} {Y} {z} {candidate}')
                    lines += [f'{name} {x} {candidate}: {l}' for l in console(test)]
        for i, (tag, entity, field, value) in enumerate(ENTITIES):
            # Eight to a row, two blocks apart, in the chunk's rows z 8 to 12.
            summon = (f'summon {entity} {X + 2 * (i % 8) + 0.5} {Y} {Z + 8.5 + 2 * (i // 8)} '
                      f'{{NoGravity:1b,Tags:["{tag}"],{field}:{value}}}')
            lines += [f'{tag} summon: {l}' for l in console(reload.overworld(summon))]
            console.until(reload.overworld(f'execute if entity @e[tag={tag}]'), 'Test passed')
        for tag, value in MERGES:
            merge = f'data merge entity @e[tag={tag},limit=1] {{BlockState:{value}}}'
            lines += [f'{tag} merge: {l}' for l in console(reload.overworld(merge))]
        for tag, entity, field, value in ENTITIES:
            read = reload.overworld(f'data get entity @e[tag={tag},limit=1] {field}')
            lines += [f'{tag}: {l}' for l in console(read)]
    finally:
        server.stop()
    # The replies only: a server's log lines (vanilla's codec errors) are not compared.
    return [l for l in lines if 'System chat: ' in l]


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
    world = net.generate_world(vanilla, build)
    expected = run_side('vanilla', vanilla, build, world)
    actual = run_side('sunrise', sunrise, build, world)
    (build / 'vanilla.txt').write_text('\n'.join(expected) + '\n')
    (build / 'sunrise.txt').write_text('\n'.join(actual) + '\n')
    plain = [c for c in CANDIDATES if '[' not in c]
    loaded_ok = all(
        any(l.startswith(f'{name}: ') and 'Loaded template' in l for l in expected)
        for name, _, _ in TEMPLATES
    )
    # Each placed block matches exactly one plain candidate, and every template's stairs face east.
    blocks_ok = all(
        sum(any(l.startswith(f'{name} {x} {c}: ') and 'Test passed' in l for l in expected) for c in plain) == 1
        for name, _, palette in TEMPLATES
        for x in range(len(palette))
    )
    stairs_ok = all(
        any(l.startswith(f'{name} 1 minecraft:oak_stairs[facing=east]: ') and 'Test passed' in l for l in expected)
        for name, _, _ in TEMPLATES
    )
    entities_ok = all(
        any(l.startswith(f'{tag}: ') and 'has the following entity data:' in l for l in expected)
        for tag, _, _, _ in ENTITIES
    )
    if not (loaded_ok and blocks_ok and stairs_ok and entities_ok):
        raise AssertionError(f'vanilla placed or read too little (see {build}/vanilla.txt)')
    if expected != actual:
        import difflib
        raise AssertionError('the replies differ:\n' + '\n'.join(
            difflib.unified_diff(expected, actual, 'vanilla', 'sunrise', n=0, lineterm='')))
    print(f'structure block state keys: {len(expected)} replies the same')
    return 0


if __name__ == '__main__':
    sys.exit(main())
