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
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value):
        raise ValueError('invalid benchmark measurement')
    return value


def path_state(row):
    # Keep unknown distinct from disabled in reports from older binaries.
    candidate = row['candidate']
    strategy = candidate.get('strategy')
    if strategy is not None and (not isinstance(strategy, str) or not strategy.strip()):
        raise ValueError('invalid render strategy')
    flags = {k: candidate.get(k) for k in
             ('history', 'requested_indirect_reuse', 'gi_history_available')}
    if any(v is not None and not isinstance(v, bool) for v in flags.values()):
        raise ValueError('invalid history measurement')
    # GI availability describes the last dispatch, which may reuse a
    # warmup pass from this very frame. Only history spans output frames.
    if row['index'] == 0 and flags['history']:
        raise ValueError('first frame reused prior history')
    return dict(strategy=strategy, **flags)


def summarize(rows):
    cold, warm, memory = [], [], []
    # Reports can be concatenated out of order. Keep the original sequence
    # index so one long stall can be located even when p95 misses it.
    missed, runs = [], []
    previous = None
    streak = longest = 0
    for r in sorted(rows, key=lambda frame: frame['index']):
        state = path_state(r)
        if state != previous:
            runs.append(dict(start=r['index'], **state))
            previous = state
        ms = number(r['candidate']['seconds']) * 1000
        if ms <= 0:
            raise ValueError('invalid render time')
        if r['index']:
            warm.append(ms)
            if ms > 1000/30:
                missed.append(r['index'])
                streak += 1
                longest = max(longest, streak)
            else:
                streak = 0
        else:
            cold.append(ms)
        size = r['candidate']['device_bytes']
        if size is not None:
            memory.append(number(size))
    if not cold or (memory and len(memory) != len(rows)):
        raise ValueError('incomplete sequence or memory measurements')
    return dict(path_runs=runs, first_ms=statistics.median(cold),
                warm_mean_ms=statistics.fmean(warm) if warm else None,
                warm_p95_ms=sorted(warm)[math.ceil(.95*len(warm))-1] if warm else None,
                warm_max_ms=max(warm, default=None),
                warm_over_30fps_budget=len(missed),
                warm_over_budget_indices=missed,
                warm_longest_over_budget_run=longest,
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
        # A policy change can be intentional. Still expose it when every
        # image and timing threshold passes, including a mid-shot reset.
        changed = sorted(k[3] for k in keys if path_state(old[k]) != path_state(new[k]))
        cases.append(dict(view=group, before=a, after=b, path_changed_indices=changed))
        for metric, factor in [('max_device_bytes', 1.05), ('warm_p95_ms', 1.10)]:
            x, y = a[metric], b[metric]
            if x is None and y is None:
                continue
            if number(y) > number(x)*factor:
                failures.append(dict(view=group, metric=metric, before=x, after=y))
    return dict(frames=len(old), cases=cases, regressions=failures,
                path_changed_frames=sum(len(c['path_changed_indices']) for c in cases))


def compare_files(baseline, candidate):
    def read(path):
        with path.open() as stream:
            return [json.loads(line) for line in stream]
    return compare(read(baseline), read(candidate))
