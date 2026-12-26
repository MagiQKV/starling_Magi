#!/usr/bin/env python3
"""Compare what a player head keeps of its saved profile against vanilla 26.3 (#7106).

The Java oracle (VanillaSkullProfileOracle) loads a player head's block entity
with each `profile` SNBT through BlockEntity.loadStatic, so
SkullBlockEntity.loadAdditional reads it with ResolvableProfile.CODEC through
TagValueInput.read, which keeps an error's partial value. It prints whether
getOwnerProfile() is null, Static or Dynamic (with Dynamic's nameOrId),
partialProfile().id() (the key of the DefaultPlayerSkin.get fallback skin),
the first `textures` property value of partialProfile(), and the decoded
PlayerSkin.Patch fields (body, cape and elytra as `<id>|<texturePath>`, model
as `slim`/`wide`). The Rust example (skull_profile_fixture) answers with the
skin Skull::new gives the head (none for a dropped profile) and
sunrise_level::profile_lookup's skull_profile_nbt.
Compared for the list and old map forms of `properties` with and without a
name, at 16 and 17 properties, name-only and with an id; bad list elements and
map entries; the ExtraCodecs.PROPERTY lengths and a bad signature; invalid,
non-string and bare names (ExtraCodecs.PLAYER_NAME); short, long, string and
list ids (UUIDUtil.CODEC); empty and non-empty typed arrays; properties that
are neither a list nor a map; every PlayerSkin.Patch field readable, bad
(string, resource id and model), and mixed so one bad field keeps the others;
and the shapes of the profile_lookup unit tests. Each profile is compared once.
"""
import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import interaction_lab as lib

# {"textures":{"SKIN":{"url":"https://textures.minecraft.net/texture/abc123"}}}
V = 'eyJ0ZXh0dXJlcyI6IHsiU0tJTiI6IHsidXJsIjogImh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYzEyMyJ9fX0='
ID = 'id:[I;1,2,3,4],'
TEXTURES = '{name:"textures",value:"%s"}' % V
MAP_TEXTURES = 'textures:["%s"]' % V


def entries(n):
    return ['{name:"p%d",value:"x"}' % i for i in range(n)]


def names(n):
    return ['p%d:[]' % i for i in range(n)]


def profile(owner, properties):
    return '{%sname:"T",properties:%s}' % (owner, properties)


def cases():
    out = []
    for owner in ('', ID):
        for others in (15, 16):
            out.append(profile(owner, '[%s]' % ','.join([TEXTURES] + entries(others))))
            out.append(profile(owner, '{%s}' % ','.join([MAP_TEXTURES] + names(others))))
        # A 17th entry after textures, and textures as the 17th: the first 16 that decode are kept.
        out.append(profile(owner, '[%s]' % ','.join(entries(16) + [TEXTURES])))
        out.append(profile(owner, '[%s]' % ','.join(['{name:"x"}'] + entries(15) + [TEXTURES])))
        # Bad list elements and map entries.
        out.append(profile(owner, '[{name:"x"},%s]' % TEXTURES))
        out.append(profile(owner, '[{value:"x"},%s]' % TEXTURES))
        out.append(profile(owner, '[{name:1,value:"x"},%s]' % TEXTURES))
        out.append(profile(owner, '{%s,bad:"x"}' % MAP_TEXTURES))
        out.append(profile(owner, '{%s,bad:{}}' % MAP_TEXTURES))
        out.append(profile(owner, '{textures:[1]}'))
        out.append(profile(owner, '{%s,%s}' % (MAP_TEXTURES, ','.join('b%d:"x"' % i for i in range(16)))))
        # ExtraCodecs.PROPERTY's lengths (the map form has none) and a bad signature.
        for name, value, signature in (('textures', 'a' * 32767, None), ('textures', 'a' * 32768, None),
                                       ('n' * 64, 'x', None), ('n' * 65, 'x', None),
                                       ('textures', V, 's' * 1024), ('textures', V, 's' * 1025)):
            sig = ',signature:"%s"' % signature if signature else ''
            out.append(profile(owner, '[{name:"%s",value:"%s"%s},%s]' % (name, value, sig, TEXTURES)))
        out.append(profile(owner, '[{name:"textures",value:"%s",signature:1}]' % V))
        out.append(profile(owner, '{textures:["%s"]}' % ('a' * 32768)))
        # Typed arrays: an empty one is an empty list.
        for array in ('[B;]', '[I;]', '[L;]', '[I;1]'):
            out.append(profile(owner, array))
            out.append(profile(owner, '{textures:%s}' % array))
        out.append(profile(owner, '"x"'))
        out.append(profile(owner, '[]'))
        out.append(profile(owner, '{}'))
        out.append(profile(owner, '{textures:[]}'))
    # Map form without a name, and with neither name nor id.
    out += ['{properties:{%s}}' % MAP_TEXTURES, '{properties:[%s]}' % TEXTURES, '{}',
            '{id:[I;1,2,3,4],properties:{%s}}' % MAP_TEXTURES, '{properties:{textures:[]}}']
    # ExtraCodecs.PLAYER_NAME.
    for name in ('"T"', '""', '"bad name!"', '"SeventeenLetters1"', '"Sixteen_Letters1"', '"café"', '1'):
        out += ['{name:%s}' % name, '{name:%s,properties:{%s}}' % (name, MAP_TEXTURES),
                '{%sname:%s,properties:[%s]}' % (ID, name, TEXTURES)]
    out += ['"T"', '"bad name!"', '""', '1', '[]']
    # PlayerSkin.Patch's four strict optional fields keep partial values so bad fields drop alone.
    for field in ('texture', 'cape', 'elytra'):
        for value in ('"foo"', '"minecraft:foo/bar"', '":foo"', '"ns:path"', '"foo:"', '""',
                      '"Not An Id!"', '"MineCraft:foo"', '"a:b:c"', '"..:foo"', '"a//b"', '1', '{}'):
            out.append('{name:"T",%s:%s}' % (field, value))
    for model in ('"slim"', '"wide"', '"classic"', '"SLIM"', '""', '1', '{}'):
        out.append('{name:"T",model:%s}' % model)
    out += ['{name:"T",texture:"t",cape:"c",elytra:"e",model:"slim"}',
            '{name:"T",texture:"t",cape:"c",elytra:"e",model:"wide",unknown:1}',
            '{name:"T",texture:"bad id",cape:"cap",elytra:"ely",model:"slim"}',
            '{name:"T",texture:"t",cape:"bad id",elytra:1,model:"slim"}',
            '{id:[I;1,2,3,4],name:"T",texture:"t",cape:"bad id",elytra:1,model:"slim"}',
            '{name:"T",properties:[%s],elytra:1}' % TEXTURES,
            '{texture:"t"}', '{texture:"bad id",model:"slim"}']
    # The profile_lookup unit tests' shapes (their textures value is dGV4dHVyZXM=).
    for owner in ('', ID):
        out += [profile(owner, '[{name:"x"}]'),
                profile(owner, '[{name:"textures",value:"%s"}]' % ('a' * 32768)),
                profile(owner, '[{name:"textures",value:"dGV4dHVyZXM=",signature:1}]')]
    # UUIDUtil.CODEC: exactly 4 ints (a list or typed array of numbers too, as Number.intValue); a longer stream
    # keeps the first 4. No case uses a mixed-type list, which the two SNBT readers hold differently.
    for uid in ('[I;1,2,3,4]', '[I;1,2,3]', '[I;1,2,3,4,5]', '[1,2,3,4]', '[1b,2b,3b,4b]', '[B;1b,2b,3b,4b]',
                '[L;1L,2L,3L,4L]', '[1.0d,2.0d,3.0d,4.9d]', '["a","b","c","d"]', '"00000001-0000-0002-0000-000300000004"', '{}'):
        out += ['{id:%s}' % uid, '{id:%s,name:"T"}' % uid, '{id:%s,name:"T",properties:[%s]}' % (uid, TEXTURES),
                '{id:%s,properties:{%s}}' % (uid, MAP_TEXTURES)]
    return [{'profile': p} for p in dict.fromkeys(out)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--limit', type=int, default=4)
    args = parser.parse_args()
    work = lib.work_dir('skull-profile-parity')
    vanilla = lib.Vanilla(work)
    vanilla.compile('ParityData', 'VanillaSkullProfileOracle')
    all_cases = cases()
    (work / 'cases.jsonl').write_text(''.join(json.dumps(c) + '\n' for c in all_cases), encoding='utf-8')
    vanilla.run('VanillaSkullProfileOracle', work / 'cases.jsonl', work / 'native.txt')
    lib.cargo_example('sunrise-client', 'skull_profile_fixture', work / 'cases.jsonl', work / 'rust.txt')
    native_lines = (work / 'native.txt').read_text(encoding='utf-8').splitlines()
    rust_lines = (work / 'rust.txt').read_text(encoding='utf-8').splitlines()
    if not all_cases or len(native_lines) != len(all_cases) or len(rust_lines) != len(all_cases):
        sys.exit(f'expected {len(all_cases)} lines, got native={len(native_lines)} rust={len(rust_lines)}')
    errors = sum(line == 'error' for line in native_lines)
    if errors:
        print(f'{errors} cases fail in vanilla')
    total = lib.compare(all_cases, work / 'native.txt', work / 'rust.txt',
                        lambda case, line: line.split(' ')[0],
                        lambda case: case['profile'][:200], args.limit)
    raise SystemExit(1 if total or errors else 0)


if __name__ == '__main__':
    main()
