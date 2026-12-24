"""Compare retained timed still pairs with independent, higher-sample Cycles images."""
import argparse
import json
import math
from pathlib import Path
import shutil

import numpy as np
from PIL import Image

from matrix import (check_candidate, display_rgb, matrix_exporter, metrics, reference,
                    reference_index, reference_rgba, verify_reference)
from repeatability import matched_metadata, paired_error
from run import ROOT, blender_path, run_logged


def select(rows, ratio):
    """Choose only by elapsed time, before opening any image."""
    if not math.isfinite(ratio) or ratio < 1:
        raise ValueError('time ratio must be at least 1')
    seen, devices, matched = set(), set(), {}
    for row in rows:
        walls = row.get('cycles_sequence_wall_s'), row.get('candidate_sequence_wall_s')
        if 'error' in row or not all(t and math.isfinite(t) and t > 0 for t in walls):
            raise ValueError('need original paired measurements without failures or reused timings')
        candidate, cycles = row['candidate'], row['cycles']
        key = row['scene'], row['variant'], row['pose']
        if (key in seen or row['index'] or row['frame_delta_mae'] is not None
                or candidate['history'] or candidate['gi_history_available']
                or candidate.get('diagnostic') or any(row.get(k) for k in
                ('diagnostic', 'closed_lamps', 'wet_beads', 'fiber_layers'))):
            raise ValueError(f'expected independent stills, got {key}')
        seen.add(key)
        devices.add((row['adapter'], row['hardware_rt'], tuple(cycles['device']), cycles['blender'],
                     tuple(row['size']), row['samples_setting'], cycles['samples'], cycles['denoised'],
                     cycles['seed'], row.get('outward_lamps', False)))
        a, b = candidate['seconds'], cycles['seconds']
        if not all(math.isfinite(s) and s > 0 for s in (a, b)):
            raise ValueError(f'invalid measurements for {key}')
        if max(a, b) <= ratio * min(a, b):
            matched[key] = row
    if len(devices) != 1:
        raise ValueError('need a single hardware, resolution, lamp and sample configuration')
    return matched


def cpu_exporter(outward_lamps=False):
    """Use the same mapping as the timed pair, changing only device selection."""
    source = matrix_exporter(outward_lamps=outward_lamps)
    start = source.index('    prefs = bpy.context.preferences')
    stop = source.index('    scene.cycles.samples', start)
    return source[:start] + """    from types import SimpleNamespace
    devices = [SimpleNamespace(name='CPU diagnostic')]
    scene.cycles.device = 'CPU'
    scene.cycles.denoising_use_gpu = False
""" + source[stop:]


def render_ref(case, out, seed, samples, blender, outward_lamps):
    if out.resolve().is_relative_to(ROOT):
        raise ValueError('render references outside Git')
    out.mkdir(parents=True, exist_ok=False)
    for name in ('manifest.json', 'scene.json', 'placements.json', 'screen.png', 'world.exr'):
        shutil.copyfile(case/name, out/name)
    script = out/'render_cycles.py'
    script.write_text(cpu_exporter(outward_lamps))
    run_logged([blender, '-b', '--factory-startup', '--threads', 2, '--python-exit-code', 1,
                '--python', script, '--', out, samples, '--seed', seed], out/'cycles.log', 1800)


def validate_seeds(timed, a, b):
    matched_metadata(a, b)
    if any(not 0 <= r['seed'] < 2**31 for r in (timed, a, b)):
        raise ValueError('expected nonnegative 32-bit signed Cycles seeds')
    if timed['seed'] in (a['seed'], b['seed']):
        raise ValueError('the timed Cycles seed must be independent of both references')
    if a['denoised'] or a['samples'] <= timed['samples']:
        raise ValueError('expected higher sample references without denoising')
    for field in ('blender', 'channel_renders', 'filter_glossy', 'reflective_caustics',
                  'refractive_caustics', 'mnee_configured', 'warnings'):
        if not timed[field] == a[field] == b[field]:
            raise ValueError(f'reference differs from timed render in {field}')


def evaluate(row, case, first, second):
    outward = row.get('outward_lamps', False)
    manifest = json.loads((case/'manifest.json').read_text())
    timed = json.loads((case/'cycles-meta.json').read_text())
    script = case/'render_cycles.py'
    if not script.is_file():
        script = case.parent/script.name
    if (script.read_text() != matrix_exporter(outward_lamps=outward) or timed != row['cycles']
            or manifest['candidate'] != row['candidate'] or manifest['samples'] != row['samples_setting']
            or any(manifest[k] != row[k] for k in ('size', 'scene', 'variant', 'adapter', 'hardware_rt'))
            or manifest['orbit_frame'] != row['pose']):
        raise ValueError(f'timed render provenance mismatch in {case}')
    meta = []
    for folder in (first, second):
        ref_script = folder/'render_cycles.py'
        if ref_script.read_text() != cpu_exporter(outward):
            raise ValueError('unexpected reference exporter')
        verify_reference(folder, case, manifest, ref_script)
        meta.append(json.loads((folder/'cycles-meta.json').read_text()))
    validate_seeds(timed, *meta)
    data = json.loads((case/'scene.json').read_text())
    left, right = reference_rgba(first), reference_rgba(second)
    a, b = display_rgb(left, data), display_rgb(right, data)
    cycles = reference(case)
    with Image.open(case/'candidate.png') as image:
        studio = np.asarray(image.convert('RGB'), dtype=float)/255
    if (studio.shape != a.shape or cycles.shape != a.shape or a.shape != b.shape
            or list(studio.shape[:2][::-1]) != row['size']):
        raise ValueError('mismatched image dimensions')
    if not math.isclose(float(abs(studio-cycles).mean()), row['mae'], abs_tol=1e-8):
        raise ValueError('retained images do not reproduce timed pair')
    target = (a+b)/2
    # A rare bright path may clip when each seed is mapped separately.
    # Pool equal sample counts in premultiplied linear space as a control.
    pooled = display_rgb((left.astype(float) + right) * .5, data)

    def score(image):
        check_candidate(image, target)
        return dict(**metrics(image, target), **paired_error(image, a, b),
                    pooled_mae=float(abs(image-pooled).mean()),
                    seed_mae=[float(abs(image-ref).mean()) for ref in (a, b)])

    # The retained Studio PNG has 8-bit channels. Score the timed Cycles
    # output at that same precision, keeping both references unquantized.
    cycles = np.rint(cycles * 255)/255
    return dict(scene=row['scene'], variant=row['variant'], pose=row['pose'],
                studio_s=row['candidate']['seconds'], cycles_s=timed['seconds'],
                strategy=row['candidate']['strategy'], warnings=timed['warnings'],
                reference_samples=meta[0]['samples'], reference_seeds=[r['seed'] for r in meta],
                reference_mae=float(abs(a-b).mean()), pooling_shift=float(abs(pooled-target).mean()),
                studio=score(studio), cycles=score(cycles))


def summarize(report):
    """Weight each pose once. Keep ties and disagreements visible."""
    counts = dict(studio=0, cycles=0, split_or_tied=0)
    for result in report:
        studio, cycles = result['studio'], result['cycles']
        delta = [studio[key] - cycles[key] for key in ('mae', 'pooled_mae')]
        delta.extend(studio['seed_mae'][i] - cycles['seed_mae'][i] for i in (0, 1))
        if max(delta) < 0:
            counts['studio'] += 1
        elif min(delta) > 0:
            counts['cycles'] += 1
        else:
            counts['split_or_tied'] += 1
    return dict(lower_mae_on_both_seeds_and_both_averages=counts,
                mean_mae_255={name: 255 * math.fsum(r[name]['mae'] for r in report)/len(report)
                              for name in ('studio', 'cycles')})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('matrix', type=Path)
    parser.add_argument('references', type=Path)
    parser.add_argument('--max-ratio', type=float, default=1.1)
    parser.add_argument('--seeds', type=int, nargs=2, default=[3779, 7789])
    parser.add_argument('--samples', type=int, default=1024)
    parser.add_argument('--render-missing', action='store_true')
    parser.add_argument('--blender')
    args = parser.parse_args()
    rows = [json.loads(s) for s in (args.matrix/'results.jsonl').read_text().splitlines()]
    selected = select(rows, args.max_ratio)
    if not selected:
        parser.error('no pairs within time tolerance')
    if (len(set(args.seeds)) != 2 or any(not 0 <= s < 2**31 for s in args.seeds)
            or any(row['cycles']['seed'] in args.seeds or args.samples <= row['cycles']['samples']
                   for row in selected.values())):
        parser.error('use two independent seeds and more samples than the timed render')
    blender = blender_path(args.blender)
    if args.render_missing and (not blender or args.references.resolve().is_relative_to(ROOT)):
        parser.error('provide Blender and a reference folder outside Git')
    cases = reference_index(args.matrix)
    report = []
    for key, row in selected.items():
        folders = []
        for seed in args.seeds:
            path = args.references/f'ref{seed}'/'-'.join(map(str, key))
            if args.render_missing and not path.exists():
                render_ref(cases[key], path, seed, args.samples, blender, row.get('outward_lamps', False))
            folders.append(path)
        result = evaluate(row, cases[key], *folders)
        if result['reference_seeds'] != args.seeds or result['reference_samples'] != args.samples:
            raise ValueError('retained reference settings differ from request')
        report.append(result)
    print(json.dumps(dict(max_ratio=args.max_ratio, total=len(rows), matched=len(report),
                          size=rows[0]['size'], adapter=rows[0]['adapter'],
                          outward_lamps=rows[0].get('outward_lamps', False),
                          cycles_device=rows[0]['cycles']['device'], cycles_version=rows[0]['cycles']['blender'],
                          studio_setting=rows[0]['samples_setting'], cycles_samples=rows[0]['cycles']['samples'],
                          cycles_denoised=rows[0]['cycles']['denoised'], cycles_seed=rows[0]['cycles']['seed'],
                          summary=summarize(report), cases=report), indent=2, allow_nan=False))


if __name__ == '__main__':
    main()
