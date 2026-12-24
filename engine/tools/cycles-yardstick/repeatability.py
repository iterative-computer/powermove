"""Compare a fixed production render with two independent Cycles seeds."""
import argparse
import json
from statistics import fmean
from pathlib import Path

import numpy as np
from PIL import Image

from matrix import check_candidate, metrics, reference, reference_index, verify_reference
from metrics import LUMA


def paired_error(candidate, a, b):
    # With independent seeds A and B, E[(C-A)(C-B)] = (C-E[A])².
    # This estimates disagreement with the expected denoised render, not
    # error against ground truth. A noisy estimate may legitimately be negative.
    result = dict(mean_bias_255=float(np.mean(candidate - (a+b)/2) * 255),
                  cycles_variance_255=float(np.mean((a-b)**2) * 255**2 / 2),
                  residual_mse_255=float(np.mean((candidate-a)*(candidate-b)) * 255**2))
    # Selecting lines from either noisy seed would condition the estimate
    # on its own noise. Use every complete three-pixel stencil in the crop.
    errors = [np.sum((candidate-ref) * LUMA, axis=-1) * 255 for ref in (a, b)]
    total = variance = 0.
    count = 0
    for axis in (0, 1):
        ea, eb = (-.5 * np.diff(y, n=2, axis=axis) for y in errors)
        count += ea.size
        total += float(np.sum(ea * eb))
        variance += float(np.sum((ea-eb)**2)) * .5
    result.update(contrast_count=count, contrast_mse_255=total/count if count else None,
                  cycles_contrast_variance_255=variance/count if count else None)
    return result


def paired_scores(candidate, a, b, region, *, measure=paired_error):
    scores = measure(candidate, a, b)
    if region is not None:
        x, y, w, h = region
        if x < 0 or y < 0 or min(w, h) < 1 or x+w > a.shape[1] or y+h > a.shape[0]:
            raise ValueError('region must lie inside the frame and have positive area')
        crop = np.s_[y:y+h, x:x+w]
        scores['region'] = dict(xywh=list(region), **measure(candidate[crop], a[crop], b[crop]))
    return scores


def compare_seeds(candidate, a, b, region=None):
    check_candidate(candidate, a)
    check_candidate(candidate, b)
    ab = metrics(a, b)
    ca = metrics(candidate, a)
    cb = metrics(candidate, b)
    return dict(cycles_ssim=ab['ssim'], candidate_ssim=[ca['ssim'], cb['ssim']],
                **paired_scores(candidate, a, b, region))


def motion_error(candidate, a, b):
    scores = paired_error(candidate, a, b)
    # Independent RGB changes share the underlying signal but not seed noise.
    # Regress against that signal, retaining the sign of a reversed transition.
    signal = float(np.mean(a*b)) * 255**2
    projection = float(np.mean(candidate*(a+b))) * (255**2 / 2)
    scores.update(change_power_255=signal, aligned_change_255=projection,
                  change_response=projection/signal if signal > scores['cycles_variance_255'] else None)
    return scores


def motion_scores(previous, current, region=None):
    # Signed changes can be zero or negative. Validate the source frames
    # before subtraction, then measure the change without clipping it.
    if any(p.shape != q.shape for p, q in zip(previous, current)):
        raise ValueError('frame dimensions changed within a sequence')
    return paired_scores(*(q - p for p, q in zip(previous, current)), region, measure=motion_error)


def pooled_motion(changes):
    """Fit one response across a contiguous sequence of equally sized frames."""
    scores = {key: fmean(c[key] for c in changes) for key in
              ('change_power_255', 'aligned_change_255', 'cycles_variance_255', 'residual_mse_255')}
    signal = scores['change_power_255']
    response = response_error = remaining = None
    if signal > scores['cycles_variance_255']:
        response = scores['aligned_change_255'] / signal
        # Project the error onto the reference change. Keep the signed
        # remainder since estimates from two noisy seeds may be negative.
        response_error = signal * (response - 1)**2
        remaining = scores['residual_mse_255'] - response_error
    scores.update(change_response=response, response_mse_255=response_error,
                  remaining_mse_255=remaining)
    if 'region' in changes[0]:
        scores['region'] = dict(xywh=changes[0]['region']['xywh'],
                                **pooled_motion([c['region'] for c in changes]))
    return scores


def motion_summary(rows):
    """Each null motion starts a new run, including gaps in retained frames."""
    run = []
    for row in rows:
        if row['motion'] is None:
            if run:
                yield summarize_run(run)
            run = []
        run.append(row)
    if run:
        yield summarize_run(run)


def summarize_run(run):
    first = run[0]
    changes = [r['motion'] for r in run[1:]]
    identity = {k: first[k] for k in ('scene', 'variant', 'start', 'size', 'samples', 'seeds')}
    return dict(**identity, first_pose=first['pose'], last_pose=run[-1]['pose'],
                transitions=len(changes), motion=pooled_motion(changes) if changes else None)


def matched_metadata(a, b):
    if a['seed'] == b['seed']:
        raise ValueError('use independent Cycles seeds')
    for field in ('blender', 'device', 'samples', 'denoised', 'channel_renders',
                  'filter_glossy', 'reflective_caustics', 'refractive_caustics',
                  'mnee_configured'):
        if a[field] != b[field]:
            raise ValueError(f'Cycles settings differ in {field}')


def evaluate(studio, first, second, scene=None, region=None, motion=False):
    candidates, refs, repeats = (reference_index(root, by_sequence=motion)
                                  for root in (studio, first, second))
    if scene is not None:
        repeats = {key: path for key, path in repeats.items() if key[0] == scene}
    if not repeats:
        raise ValueError('no retained repeat frames')
    previous = None
    # Group by orbit start before sorting by pose. Overlapping camera
    # sequences can reach the same pose with different temporal histories.
    for key in sorted(repeats, key=lambda k: (*k[:2], *k[3:], k[2])):
        folder = repeats[key]
        if key not in candidates or key not in refs:
            raise ValueError(f'missing matching frame for {key}')
        out = candidates[key]
        manifest = json.loads((out/'manifest.json').read_text())
        script = out/'render_cycles.py'
        if not script.exists():
            script = out.parent/'render_cycles.py'
        for ref in (refs[key], folder):
            verify_reference(ref, out, manifest, script)
        a, b = [json.loads((f/'cycles-meta.json').read_text()) for f in (refs[key], folder)]
        matched_metadata(a, b)
        with Image.open(out/'candidate.png') as image:
            pixels = np.asarray(image.convert('RGB'), dtype=float)/255
        frames = (pixels, reference(refs[key]), reference(folder))
        row = dict(scene=key[0], variant=key[1], pose=key[2], samples=a['samples'],
                   seeds=[a['seed'], b['seed']], size=manifest['size'],
                   **compare_seeds(*frames, region))
        if motion:
            row.update(start=key[3], motion=None)
            run = (out.parent, refs[key].parent, folder.parent)
            if previous is not None:
                last_run, pose, meta, previous_seed, prior = previous
                if run == last_run and key[2] == pose + 1:
                    if meta['seed'] != a['seed'] or previous_seed != b['seed']:
                        raise ValueError('Cycles seed changed within a sequence')
                    matched_metadata(meta, b)
                    row['motion'] = motion_scores(prior, frames, region)
            previous = run, key[2], a, b['seed'], frames
        yield row


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('studio', 'first', 'second'):
        parser.add_argument(name, type=Path)
    parser.add_argument('--scene', help='compare just this scene across the retained poses')
    parser.add_argument('--motion', action='store_true',
                        help='also compare signed changes between adjacent poses within each run')
    parser.add_argument('--motion-summary', action='store_true',
                        help='return frames and pooled motion scores for each contiguous run')
    parser.add_argument('--region', type=int, nargs=4, metavar=('X', 'Y', 'WIDTH', 'HEIGHT'),
                        help='also measure this fixed region in pixels from the top left')
    args = parser.parse_args()
    frames = list(evaluate(args.studio, args.first, args.second, args.scene, args.region,
                           args.motion or args.motion_summary))
    report = dict(frames=frames, runs=list(motion_summary(frames))) if args.motion_summary else frames
    print(json.dumps(report, allow_nan=False, indent=2))
