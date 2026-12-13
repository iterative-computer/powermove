"""Compare matched matrix runs, keeping cold and warm rendering separate."""
import json
import math
import statistics
from collections import defaultdict


def index(rows):
    result = {}
    for row in rows:
        if 'error' in row or row.get('diagnostic') or row['candidate'].get('diagnostic'):
            raise ValueError('failed or diagnostic frame in benchmark')
        key = (row['scene'], row['variant'], row['pose'], row['index'])
        if key in result:
            raise ValueError(f'duplicate frame {key}')
        if not row.get('reference_sha256'):
            raise ValueError('rerun baseline with reference fingerprints')
        result[key] = row
    if not result:
        raise ValueError('empty benchmark')
    return result


def number(value):
    if not isinstance(value, (int, float)) or not math.isfinite(value):
        raise ValueError('invalid benchmark measurement')
    return value


def summarize(rows):
    cold, warm, memory = [], [], []
    for r in rows:
        ms = number(r['candidate']['seconds']) * 1000
        if ms <= 0:
            raise ValueError('invalid render time')
        (warm if r['index'] else cold).append(ms)
        size = r['candidate']['device_bytes']
        if size is not None:
            memory.append(number(size))
    if not cold or (memory and len(memory) != len(rows)):
        raise ValueError('incomplete sequence or memory measurements')
    return dict(first_ms=statistics.median(cold),
                warm_p95_ms=sorted(warm)[math.ceil(.95*len(warm))-1] if warm else None,
                warm_over_30fps_budget=sum(t > 1000/30 for t in warm),
                warm_frames=len(warm),
                max_device_bytes=max(memory, default=None))


def compare(before, after):
    old, new = index(before), index(after)
    if old.keys() != new.keys():
        raise ValueError('unmatched benchmark frames')
    failures, groups = [], defaultdict(list)
    # Errors are in display RGB units. Enforce each frame individually so
    # a disappearing stroke cannot be hidden by a better average elsewhere.
    for key, a in old.items():
        b = new[key]
        for field in ('size', 'adapter', 'hardware_rt', 'samples_setting', 'sequence_length',
                      'reference_sha256', 'independent_poses', 'fiber_layers', 'wet_beads', 'outward_lamps', 'closed_lamps'):
            if a.get(field) != b.get(field):
                raise ValueError(f'{key} mismatched {field}')
        for field in ('samples', 'seed', 'blender', 'device', 'denoised'):
            if a['cycles'][field] != b['cycles'][field]:
                raise ValueError(f'{key} mismatched Cycles {field}')
        for metric in ('mae', 'edge_mae', 'stroke_contrast_mae', 'frame_delta_mae', 'stroke_delta_mae'):
            x, y = a[metric], b[metric]
            if metric == 'frame_delta_mae' and ((x is None) != (key[3] == 0)):
                raise ValueError(f'{key} missing or unexpected transition')
            if x is None and y is None and metric != 'mae':
                continue
            if number(y) - number(x) > max(0.25/255, 0.03*x):
                failures.append(dict(frame=key, metric=metric, before=x, after=y))
        if number(a['ssim']) - number(b['ssim']) > .002:
            failures.append(dict(frame=key, metric='ssim', before=a['ssim'], after=b['ssim']))
        groups[key[:3]].append(key)
    poses = defaultdict(list)
    for key, row in old.items():
        if row['independent_poses']:
            poses[key[:2]].append(row['sequence_length'])
    for name, lengths in poses.items():
        if any(length != len(lengths) for length in lengths):
            raise ValueError(f'{name} incomplete independent poses')
    cases = []
    for group, keys in sorted(groups.items()):
        steps = sorted(k[3] for k in keys)
        independent = old[keys[0]]['independent_poses']
        expected = 1 if independent else old[keys[0]]['sequence_length']
        if (steps != list(range(expected))
                or any(old[k]['sequence_length'] != old[keys[0]]['sequence_length']
                       or old[k]['independent_poses'] != independent for k in keys)):
            raise ValueError(f'{group} incomplete motion sequence')
        a, b = (summarize([run[k] for k in keys]) for run in (old, new))
        cases.append(dict(view=group, before=a, after=b))
        for metric, factor in [('max_device_bytes', 1.05), ('warm_p95_ms', 1.10)]:
            x, y = a[metric], b[metric]
            if x is None and y is None:
                continue
            if number(y) > number(x)*factor:
                failures.append(dict(view=group, metric=metric, before=x, after=y))
    return dict(frames=len(old), cases=cases, regressions=failures)


def compare_files(baseline, candidate):
    def read(path):
        with path.open() as stream:
            return [json.loads(line) for line in stream]
    return compare(read(baseline), read(candidate))
