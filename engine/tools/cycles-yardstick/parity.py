#!/usr/bin/env python3
"""Check every matched still against the working similarity target."""
import argparse
import json
import math
from pathlib import Path
from statistics import mean

from matrix import BASES, cases

TARGET = 0.995


def validate(rows, size, samples, cycles_samples, seed):
    expected = set(cases(BASES, True))
    setup = set()
    for row in rows:
        if 'error' in row:
            raise ValueError(f"failed render for {row.get('scene')}")
        if row.get('diagnostic') or row.get('candidate', {}).get('diagnostic'):
            raise ValueError('diagnostic readbacks are excluded from the standard still matrix')
        if row.get('wet_beads'):
            raise ValueError('wet bead diagnostics are separate from the standard still matrix')
        if row.get('fiber_layers') is not None:
            raise ValueError('fiber layer diagnostics are separate from the standard still matrix')
        if row.get('closed_lamps', False):
            raise ValueError('closed-lamp diagnostics are separate from the standard still matrix')
        if row.get('outward_lamps'):
            raise ValueError('outward-lamp diagnostics are separate from the standard still matrix')
        key = row['scene'], row['variant'], row['pose']
        if key not in expected or row['index'] != 0:
            raise ValueError(f'unexpected or repeated still {key}')
        expected.remove(key)
        ref, candidate = row['cycles'], row['candidate']
        if (row['size'] != size or row['samples_setting'] != samples
                or ref['samples'] != cycles_samples or ref['seed'] != seed
                or ref['denoised'] is not True or not ref['device']
                or row['hardware_rt'] is not True or candidate['history'] is not False
                or candidate['gi_history_available'] is not False
                or row['frame_delta_mae'] is not None):
            raise ValueError(f'inconsistent render settings for {key}')
        setup.add((row['adapter'], ref['blender'], tuple(ref['device'])))
        if (not -1 <= row['ssim'] <= 1 or not 0 <= row['mae'] <= 1
                or (row['edge_mae'] is not None and not 0 <= row['edge_mae'] <= 1)
                or any(not math.isfinite(t) or t <= 0
                       for t in (ref['seconds'], candidate['seconds']))):
            raise ValueError(f'invalid measurements for {key}')
    if expected:
        raise ValueError(f'missing {len(expected)} stills, including {min(expected)}')
    if len(setup) != 1:
        raise ValueError('mixed hardware or Blender versions')


def report(rows):
    passed = sum(r['ssim'] >= TARGET for r in rows)
    w, h = rows[0]['size']
    ref = rows[0]['cycles']
    lines = [
        '# Still frame verification', '',
        f"**{'PASS' if passed == len(rows) else 'BELOW TARGET'}**  "
        f"{passed} of {len(rows)} views reached {TARGET} SSIM.",
        '',
        f"{len(BASES)} scenes at {w} × {h}, each with four camera poses and four lighting and lens combinations. "
        f"Blender {ref['blender']} ran Cycles with {ref['samples']} samples and denoising. "
        f"Powermove used the production strategy with a sample setting of {rows[0]['samples_setting']}. "
        "Native sampling is adaptive by material. Both images use the same display transform.",
        '',
        f"Mean SSIM was {mean(r['ssim'] for r in rows):.5f}. "
        "Each view has to meet the target individually. Error is mean absolute RGB difference "
        "in levels out of 255. Edge error uses strong edges in Cycles.",
        '',
        '| Scene | Mean SSIM | Lowest SSIM | Error | Edge error | Passed |',
        '|---|---:|---:|---:|---:|---:|',
    ]
    for name in BASES:
        group = [r for r in rows if r['scene'] == name]
        scores = [r['ssim'] for r in group]
        edges = [r['edge_mae'] for r in group if r['edge_mae'] is not None]
        edge = f'{255*mean(edges):.2f}' if edges else '—'
        lines.append(f'| {name} | {mean(scores):.5f} | {min(scores):.5f} | '
                     f"{255*mean(r['mae'] for r in group):.2f} | {edge} | "
                     f'{sum(s >= TARGET for s in scores)}/{len(scores)} |')
    lines += ['', '## Five lowest scores', '']
    for r in sorted(rows, key=lambda r: r['ssim'])[:5]:
        lines.append(f"- {r['scene']}, variant {r['variant']}, pose {r['pose']} scored {r['ssim']:.5f}")
    lines += ['', '## Scope', '',
              'These scores measure display similarity for the tested stills. They cannot establish '
              'physical accuracy, animation stability, export speed or performance on other scenes. '
              'The reference uses a baked sky and finite samples. The exporter reported these limitations.', '']
    lines += ['- ' + w for w in sorted({w for r in rows for w in r['cycles']['warnings']})]
    return '\n'.join(lines), passed == len(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('results', type=Path)
    parser.add_argument('--size', required=True)
    parser.add_argument('--samples', type=int, default=64)
    parser.add_argument('--cycles-samples', type=int, default=128)
    parser.add_argument('--seed', type=int, default=17)
    args = parser.parse_args()
    try:
        rows = [json.loads(line) for line in args.results.read_text().splitlines()]
        size = list(map(int, args.size.split('x')))
        if len(size) != 2 or min(size) < 1:
            raise ValueError('expected WIDTHxHEIGHT')
        validate(rows, size, args.samples, args.cycles_samples, args.seed)
        summary, ok = report(rows)
    except (ValueError, KeyError, OSError, TypeError) as e:
        parser.error(str(e))
    print(summary)
    raise SystemExit(0 if ok else 1)


if __name__ == '__main__':
    main()
