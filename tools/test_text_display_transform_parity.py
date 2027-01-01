#!/usr/bin/env python3
"""Compare text-display matrices with the real Java client renderer (no window), as binary32 bits."""
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, test_rust_parity as base, oracle_harness as harness, test_text_display_parity as metadata


def main():
    metadata.main()
    build = lab.LOCAL / 'text-display-transform-parity'
    build.mkdir(exist_ok=True)
    (build / 'report.json').unlink(missing_ok=True)
    lock, jars, libraries = base.verify_artifacts()
    cp = os.pathsep.join(map(str, [jars['client'], jars['server'], *libraries]))
    classes = build / 'classes'
    classes.mkdir(exist_ok=True)
    oracle = lab.ROOT / 'mods/sunrise/src/test/java/dev/sunriselab/parity/VanillaTextDisplayTransformOracle.java'
    sources = [oracle, lab.ROOT/'crates/sunrise-client/src/display_render.rs',
        lab.ROOT/'crates/sunrise-client-gameplay/src/game/entities/text_displays.rs']
    tested = base.source_hashes(sources)
    source = lab.LOCAL / 'text-display-parity/java.jsonl'
    # Every billboard mode, coupled and independent entity/camera rotations.
    all_states = [json.loads(line) for line in source.read_text().splitlines()]
    cases = []
    for state in all_states[1:5]:
        for yaw in (-180, 0, 37):
            for pitch in (-45, 0, 75):
                for camera in ((0, 0), (97, -60), (-150, 42)):
                    cases.append(dict(state, angles=[yaw, pitch, *camera]))
    inputs = build / 'cases.jsonl'
    inputs.write_text(''.join(json.dumps(case) + '\n' for case in cases))
    harness.run_logged(['javac','--release',lock['minecraft']['java_major'],'-proc:none','-sourcepath',lab.ROOT/'mods/sunrise/src/test/java','-cp',cp,'-d',classes,oracle],build,'compile-java')
    harness.run_logged(['java','-Xmx1G','-cp',str(classes)+os.pathsep+cp,'dev.sunriselab.parity.VanillaTextDisplayTransformOracle',inputs,build/'java.jsonl'],build,'java')
    command = harness.build_probe(build,'text_display_fixture')
    harness.run_logged([*command,inputs,build/'rust.jsonl'],build,'rust')
    java = [lab.exact_json(line) for line in (build/'java.jsonl').read_text().splitlines()]
    rust = [lab.exact_json(line) for line in (build/'rust.jsonl').read_text().splitlines()]
    assert len(java) == len(rust) == len(cases)
    bad = []
    for i,(a,b) in enumerate(zip(java,rust)):
        differing = [(k, x, y, lab.ulps(lab.f32_bits(x), lab.f32_bits(y))) for k,(x,y) in enumerate(zip(a,b))
                     if lab.f32_bits(x) != lab.f32_bits(y)]
        if len(a) != len(b) or differing:
            bad.append((i, cases[i]['angles'], differing))
    for i, angles, differing in bad[:5]:
        print(f'MISMATCH case {i} angles {angles}: (entry, vanilla, Sunrise, ulp) {differing}')
    if bad:
        raise SystemExit(f'{len(bad)}/{len(cases)} text-display matrices differ from the native client renderer')
    base.ensure_sources_unchanged(sources, tested)
    lab.write_json(build/'report.json', {'pass':True,'cases':len(cases),'comparison':'binary32 bits',
        'sources_sha256':tested})
    print(f'Text-display transforms: {len(cases)} cases match the native client renderer')


if __name__ == '__main__':
    main()
