"""Compare a fixed production render with two independent Cycles seeds."""
import argparse
import json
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


def compare_seeds(candidate, a, b, region=None):
    check_candidate(candidate, a)
    check_candidate(candidate, b)
    ab = metrics(a, b)
    ca = metrics(candidate, a)
    cb = metrics(candidate, b)
    scores = dict(cycles_ssim=ab['ssim'], candidate_ssim=[ca['ssim'], cb['ssim']],
                  **paired_error(candidate, a, b))
    if region is not None:
        x, y, w, h = region
        if x < 0 or y < 0 or min(w, h) < 1 or x+w > a.shape[1] or y+h > a.shape[0]:
            raise ValueError('region must lie inside the frame and have positive area')
        crop = np.s_[y:y+h, x:x+w]
        scores['region'] = dict(xywh=list(region), **paired_error(candidate[crop], a[crop], b[crop]))
    return scores


def matched_metadata(a, b):
    if a['seed'] == b['seed']:
        raise ValueError('use independent Cycles seeds')
    for field in ('blender', 'device', 'samples', 'denoised', 'channel_renders',
                  'filter_glossy', 'reflective_caustics', 'refractive_caustics',
                  'mnee_configured'):
        if a[field] != b[field]:
            raise ValueError(f'Cycles settings differ in {field}')


def evaluate(studio, first, second, scene=None, region=None):
    candidates, refs, repeats = map(reference_index, (studio, first, second))
    if scene is not None:
        repeats = {key: path for key, path in repeats.items() if key[0] == scene}
    if not repeats:
        raise ValueError('no retained repeat frames')
    for key, folder in sorted(repeats.items()):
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
        yield dict(scene=key[0], variant=key[1], pose=key[2], samples=a['samples'],
                   seeds=[a['seed'], b['seed']], size=manifest['size'],
                   **compare_seeds(pixels, reference(refs[key]), reference(folder), region))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('studio', 'first', 'second'):
        parser.add_argument(name, type=Path)
    parser.add_argument('--scene', help='compare just this scene across the retained poses')
    parser.add_argument('--region', type=int, nargs=4, metavar=('X', 'Y', 'WIDTH', 'HEIGHT'),
                        help='also measure this fixed region in pixels from the top left')
    args = parser.parse_args()
    print(json.dumps(list(evaluate(args.studio, args.first, args.second, args.scene, args.region)),
                     allow_nan=False, indent=2))
