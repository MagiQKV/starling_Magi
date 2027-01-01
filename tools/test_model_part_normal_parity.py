#!/usr/bin/env python3
"""Compare a model part polygon's normal, bit for bit, with 26.3's ModelPart.compile (#6414).

The oracle runs vanilla's own ModelPart.translateAndRotate over a PoseStack (after an optional
root PoseStack.scale) and PoseStack.Pose.transformNormal; the probe steps Sunrise's ModelNormals
the same way (the step `draw_model_part` and the entity draw both use). Cases: rigid poses that
keep a supplied normal's length (a zero one included), winding-opposed normals, turns, uniform and
negative scales, and nonuniform scales, including ones that cancel in the geometry matrix but
leave the normal pose untrusted, so the result is normalized."""
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, oracle_harness as harness

HALF_PI = 1.5707964
PI = 3.1415927


def make_input(build):
    normals = ['0 1 0', '0 -1 0', '0 0.25 0', '1 0 0', '0 0 -1', '0.6 0.8 0', '1 0 -1', '0 0 0']
    # (stack, trusted): a nonuniform scale anywhere leaves the normal pose untrusted.
    stacks = [
        ('-', True),
        (f'- ; {PI} 0 0 1 1 1', True),
        (f'- ; 0 {HALF_PI} 0 1 1 1', True),
        ('- ; 0.3 -1.1 2.2 1 1 1', True),
        ('- ; 0.3 -1.1 2.2 1 1 1 ; -0.7 0.4 0.05 1 1 1', True),
        ('- ; 0 0 0 2 2 2', True),
        ('- ; 0 0 0 -1 -1 -1', True),
        ('-1 -1 1 ; 0 0 0 1 1 1', True),
        ('0.5 0.5 0.5 ; 0.9 0 0 1 1 1', True),
        ('- ; 0 0 0 2 1 1', False),
        ('- ; 0 0 0 2 1 1 ; 0 0 0 0.5 1 1', False),
        ('2 1 1 ; 0 0 0 0.5 1 1', False),
        ('2 1 1 ; 0.3 -1.1 2.2 0.5 1 1', False),
        ('- ; 0.5 0.25 -0.75 1 3 1 ; 0.1 0 0 1 0.3333333 1', False),
        ('- ; 0 0 0 -1 1 1', False),
    ]
    cases = [f'{stack} | {normal}\n' for stack, _ in stacks for normal in normals]
    inputs = build / 'inputs.txt'
    inputs.write_text(''.join(cases))
    return inputs, len(cases)


def main():
    harness.differential('model-part-normal-parity', 'VanillaModelPartNormalOracle', 'model_part_normal_fixture',
                         make_input,
                         "ModelPart.translateAndRotate's normal pose and PoseStack.Pose.transformNormal, bit for bit; "
                         'not the vertex packing or shading.',
                         sources=[lab.ROOT / 'crates/sunrise-client/src/mobs/model.rs'])


if __name__ == '__main__':
    main()
