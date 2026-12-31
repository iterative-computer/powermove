#!/usr/bin/env python3
"""Exercise the denoised renderer against matched Cycles frames."""
import argparse
import filecmp
import hashlib
import io
import itertools
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile
import textwrap
import time
import zlib

import numpy as np
from PIL import Image

from metrics import neutral, srgb, ssim_map, LUMA
from run import ROOT, SCENES, blender_path, exporter_script, run_logged

BASES = [s for s in SCENES if s != 'env-landscape'] + [
    'macbook', 'interior', 'interior-night', 'interior-white', 'fiber', 'skin', 'smoke', 'glass']
POSES = (0, 4, 171, 176)


def cases(scenes, full):
    return itertools.product(scenes, range(4 if full else 1), POSES if full else [0])


def stroke_mask(y):
    slopes = np.diff(y, axis=1)
    left, right = slopes[:, :-1], slopes[:, 1:]
    return ((left > .06) & (right < -.06)) | ((left < -.06) & (right > .06))


def thin_detail(reference_y, error_y, previous_y=None):
    """Contrast error across one-pixel strokes. Keep the legacy edge score intact."""
    total, count = 0., 0
    for axis in (1, 0):
        y, error = (x.swapaxes(axis, 1) for x in (reference_y, error_y))
        # The central gradient vanishes at a line with equal neighbours.
        # Select ridges and troughs in Cycles alone, even if completely erased.
        strokes = stroke_mask(y)
        if previous_y is not None:
            # Include vacated pixels so a lingering highlight is still measured.
            strokes |= stroke_mask(previous_y.swapaxes(axis, 1))
        count += int(strokes.sum())
        # Error in centre minus mean of neighbours cancels uniform exposure offsets.
        total += float(np.abs(np.diff(error, n=2, axis=1)[strokes]).sum()) * .5
    return dict(stroke_count=count, stroke_contrast_mae=total/count if count else None)


def adaptive_detail(before, after, target, counts):
    """Measure signed stroke contrast on the same Cycles pixels at both stages."""
    if (counts.shape != target.shape[:2] or before.shape != target.shape
            or after.shape != target.shape or not np.issubdtype(counts.dtype, np.integer)
            or np.any(counts <= 0)):
        raise ValueError('invalid adaptive diagnostic images or sample counts')
    # Absolute error can decrease when noise is removed even if a fine shadow
    # disappears. Align both troughs and ridges to the reference polarity.
    ys = [np.sum(image * LUMA, axis=-1) for image in (target, before, after)]
    sums = np.zeros(4)
    count = 0
    for axis in (1, 0):
        planes = [y.swapaxes(axis, 1) for y in ys]
        mask = stroke_mask(planes[0])
        count += int(mask.sum())
        contrasts = [-.5 * np.diff(y, n=2, axis=1)[mask] for y in planes]
        polarity = np.sign(contrasts[0])
        sums[:3] += [np.sum(polarity * c) for c in contrasts]
        sums[3] += counts.swapaxes(axis, 1)[:, 1:-1][mask].sum()
    fields = ('reference_contrast', 'before_contrast', 'after_contrast', 'stroke_center_samples')
    return dict(stroke_count=count, mean_samples=float(counts.mean()),
                **{key: float(value/count) if count else None for key, value in zip(fields, sums)})


def highlight_error(reference_y, error_y):
    """Signed error in display luma above 60% white, including newly lit pixels."""
    return np.maximum(reference_y + error_y - .6, 0.) - np.maximum(reference_y - .6, 0.)


def worst_patch(error):
    """Locate small, concentrated errors even when they straddle a tile edge."""
    height, width = error.shape
    h, w = min(32, height), min(32, width)
    # Roll the vertical sum one row at a time. Only the width of one scan
    # line is needed for prefix sums, even on high-resolution sequences.
    columns = np.abs(error[:h]).sum(axis=0, dtype=np.float64)
    prefix = np.zeros(width + 1, dtype=np.float64)
    best = 0.
    location = None
    for y in range(height - h + 1):
        if y:
            columns -= np.abs(error[y - 1])
            columns += np.abs(error[y + h - 1])
        np.cumsum(columns, out=prefix[1:])
        sums = prefix[w:] - prefix[:-w]
        x = int(sums.argmax())
        if sums[x] > best:
            best = float(sums[x])
            location = [x, y, w, h]
    return dict(mae=best / (w * h), xywh=location)


def metrics(a, b, previous=None, previous_reference=None):
    if a.shape != b.shape or not np.isfinite(a).all() or not np.isfinite(b).all():
        raise ValueError('invalid or mismatched images')
    error = a-b
    mse = float(np.mean(error**2))
    # Use reference gradients only so a blurred candidate cannot shrink its mask.
    reference_y = np.sum(b * LUMA, axis=-1)
    error_y = np.sum(error * LUMA, axis=-1)
    highlights = highlight_error(reference_y, error_y)
    luma_delta_patch = None
    highlight_delta = None
    highlight_delta_patch = None
    dy, dx = np.gradient(reference_y)
    edges = np.hypot(dx, dy) > 0.06
    changes = dict(stroke_delta_count=0, stroke_delta_mae=None)
    if previous is not None and (previous.shape != a.shape or not np.isfinite(previous).all()):
        raise ValueError('invalid previous frame error')
    if previous is not None:
        # Compare signed residuals before taking magnitudes. Two equally
        # dark frames may hide a moving shadow or a patch that changes sign.
        old_error_y = np.sum(previous * LUMA, axis=-1)
        delta_y = error_y - old_error_y
        luma_delta_patch = worst_patch(delta_y)
    if previous_reference is not None:
        if (previous is None or previous_reference.shape != b.shape
                or not np.isfinite(previous_reference).all()):
            raise ValueError('expected matching previous error and reference')
        old_reference_y = np.sum(previous_reference * LUMA, axis=-1)
        old_highlights = highlight_error(old_reference_y, old_error_y)
        delta = highlights - old_highlights
        highlight_delta = float(np.abs(delta).mean())
        highlight_delta_patch = worst_patch(delta)
        detail = thin_detail(reference_y, delta_y, old_reference_y)
        changes = dict(stroke_delta_count=detail['stroke_count'],
                       stroke_delta_mae=detail['stroke_contrast_mae'])
    return dict(ssim=float(ssim_map(a, b).mean()),
                psnr_db=-10*math.log10(mse) if mse else None,
                mae=float(np.abs(error).mean()),
                luma_patch=worst_patch(error_y),
                luma_delta_patch=luma_delta_patch,
                edge_mae=float(np.abs(error[edges]).mean()) if edges.any() else None,
                frame_delta_mae=float(np.abs(error-previous).mean()) if previous is not None else None,
                highlight_loss=float(np.maximum(-highlights, 0.).mean()),
                highlight_excess=float(np.maximum(highlights, 0.).mean()),
                highlight_delta_mae=highlight_delta,
                highlight_delta_patch=highlight_delta_patch,
                **changes, **thin_detail(reference_y, error_y))


def check_candidate(candidate, reference_rgb):
    """Retain failed renders for diagnosis even without --keep."""
    if not candidate.any() and reference_rgb.mean() > 1 / 255:
        raise ValueError('all-black candidate against a nonblack Cycles reference')


def reference_rgba(folder):
    rgba = np.load(folder/'cycles.npy')
    if rgba.ndim != 3 or rgba.shape[-1] != 4 or not np.isfinite(rgba).all():
        raise ValueError('expected finite RGBA reference')
    return rgba


def display_rgb(rgba, data):
    alpha = rgba[..., 3:4]
    rgb = srgb(neutral(rgba[..., :3]/np.maximum(alpha, 1e-6)*data['exposure']))*alpha
    bg = np.array([data['backdrop'][k] for k in 'xyz'])
    return np.clip(rgb+bg*(1-alpha), 0, 1)


def reference(folder):
    return display_rgb(reference_rgba(folder), json.loads((folder/'scene.json').read_text()))


def reference_index(root, *, by_sequence=False):
    """Index only retained frames. Never infer identity from a folder name."""
    index = {}
    starts = {}
    for path in root.glob('*/**/manifest.json'):
        manifest = json.loads(path.read_text())
        key = tuple(manifest[k] for k in ('scene', 'variant', 'orbit_frame'))
        if by_sequence:
            # Overlapping orbits can reach the same pose at different points
            # in their history. Keep each run paired with its own reference.
            sequence = path.parent.parent
            if sequence not in starts:
                starts[sequence] = json.loads((sequence/'000'/'manifest.json').read_text())
            first = starts[sequence]
            if (first['scene'], first['variant']) != key[:2]:
                raise ValueError('inconsistent retained sequence')
            key += (first['orbit_frame'],)
        if key in index:
            raise ValueError(f'ambiguous retained frame {key}')
        index[key] = path.parent
    return index


def screen_identity(path):
    """Ignore only lossless recompression of the renderer's RGBA8 sRGB PNG."""
    data = path.read_bytes()
    if not data.startswith(b'\x89PNG\r\n\x1a\n'):
        raise ValueError('invalid screen.png signature')
    chunks = []
    pos = 8
    while pos < len(data):
        size = int.from_bytes(data[pos:pos+4], 'big')
        end = pos + 12 + size
        body = data[pos+4:end-4]
        if end > len(data) or zlib.crc32(body) != int.from_bytes(data[end-4:end], 'big'):
            raise ValueError('invalid screen.png chunk')
        # Retain all metadata in order, collapsing only consecutive IDATs.
        if body[:4] == b'IDAT':
            if not chunks or chunks[-1] != b'IDAT':
                chunks.append(b'IDAT')
        else:
            chunks.append(body)
        pos = end
    if ([chunk[:4] for chunk in chunks] != [b'IHDR', b'sRGB', b'IDAT', b'IEND']
            or chunks[0][12:] != bytes([8, 6, 0, 0, 0]) or chunks[-1] != b'IEND'):
        raise ValueError('unexpected screen.png format')
    try:
        with Image.open(io.BytesIO(data)) as image:
            return chunks, image.tobytes()
    except (OSError, SyntaxError, zlib.error) as exc:
        raise ValueError('invalid screen.png') from exc


def verify_reference(old, new, manifest, script):
    parent = old if (old/'render_cycles.py').is_file() else old.parent
    if (parent/'render_cycles.py').read_bytes() != script.read_bytes():
        raise ValueError('Cycles exporter changed')
    previous = json.loads((old/'manifest.json').read_text())
    if previous.get('fiber_layers') != manifest.get('fiber_layers'):
        raise ValueError('reference mismatch in fiber layers')
    for key in ('scene', 'variant', 'orbit_frame', 'time', 'size', 'map', 'sun',
                'floor_albedo', 'bounces', 'clamp'):
        if previous[key] != manifest[key]:
            raise ValueError(f'reference mismatch in {key}')
    for name in ('scene.json', 'placements.json', 'screen.png', 'world.exr'):
        if filecmp.cmp(old/name, new/name, shallow=False):
            continue
        if name == 'screen.png' and screen_identity(old/name) == screen_identity(new/name):
            continue
        raise ValueError(f'reference mismatch in {name}')


def wet_exporter(script):
    """Embed the planar droplet control so retained replays need no checkout."""
    marker = "warnings.append(f'material {i}: procedural Studio droplet normals unsupported by Principled mapping')"
    if script.count(marker) != 1:
        raise ValueError('cannot locate the droplet mapping in the Cycles exporter')
    body = """validate_wet_plane(data, i)
            apply_beads(bpy, mat, n, m['droplets'])
            warnings.append(f'material {i}: planar water bead normal control, no droplet geometry')"""
    return Path(__file__).with_name('wet_nodes.py').read_text() + '\n' + script.replace(marker, body)


def matrix_exporter(closed_lamps=False, outward_lamps=False):
    """Keep the original reference script byte-identical for ordinary runs."""
    script = exporter_script()
    if outward_lamps:
        if closed_lamps:
            raise ValueError('select only one lamp control')
        # Extend the existing one-sided panel emission to the outward normals
        # of sphere and spot meshes. Keep shadow visibility and falloff intact.
        start = '        if rim:\n            # Studio panels emit only toward u cross v.\n'
        end = "        else:\n            links.new(emit.outputs[0], output.inputs['Surface'])\n"
        if script.count(start) != 1 or script.count(end) != 1:
            raise ValueError('cannot locate emitter sides in the Cycles exporter')
        before, branch = script.split(start)
        one_sided, after = branch.split(end)
        return before + textwrap.indent(textwrap.dedent(one_sided), ' ' * 8) + after
    if not closed_lamps:
        return script
    # A double-sided mesh with shadow visibility off can illuminate a point
    # through both the near and far sides. A closed sphere hides the far side.
    # This control also lets one bulb occlude another, unlike Studio's lights.
    marker = "obj.visible_shadow = False  # Studio's visibility traversal excludes explicit lights."
    if script.count(marker) != 1:
        raise ValueError('cannot locate emitter visibility in the Cycles exporter')
    return script.replace(marker, 'obj.visible_shadow = not rim')


def execute(options, blender, folder, scene, variant, pose):
    poses = pose if isinstance(pose, tuple) else None
    count = len(poses) if poses else options.frames
    camera = ['--poses', ','.join(map(str, poses))] if poses else [
        '--orbit-frame', pose, '--frames', count]
    start = time.perf_counter()
    command = [options.studio, '--candidate', '--scene', scene, '--size', options.size,
               '--spp', options.samples, *camera, '--variant', variant, '--out', folder]
    fiber_layers = getattr(options, 'fiber_layers', None)
    if fiber_layers:
        command.extend(['--fiber-layers', fiber_layers])
    if getattr(options, 'comparable', False):
        command.append('--comparable')
    if getattr(options, 'diagnose', False):
        command.append('--diagnose')
    if getattr(options, 'export', None) is not None:
        command.extend(['--export', options.export])
    # macOS strips DYLD variables when launching /usr/bin/nice. Set them in its child.
    if os.environ.get('OIDN_DIR'):
        command = ['env', f"DYLD_LIBRARY_PATH={os.environ['OIDN_DIR']}/lib", *command]
    run_logged(command, folder/'studio.log', 600)
    wall = time.perf_counter()-start
    previous = previous_reference = None
    first = folder if count == 1 else folder/'000'
    if fiber_layers:
        info = json.loads((first/'manifest.json').read_text())
        if info.get('fiber_layers') != fiber_layers or info['candidate']['strategy'] != 'Adaptive':
            raise ValueError('fiber control or sampling policy mismatch, rebuild studio-yardstick')
    script = folder/'render_cycles.py'
    closed_lamps = getattr(options, 'closed_lamps', False)
    outward_lamps = getattr(options, 'outward_lamps', False)
    wet_beads = getattr(options, 'wet_beads', False)
    source = matrix_exporter(closed_lamps, outward_lamps)
    script.write_text(wet_exporter(source) if wet_beads else source)
    cycles_wall = None
    if options.reuse is None:
        start = time.perf_counter()
        run_logged([blender, '-b', '--factory-startup', '--threads', 2, '--python-exit-code', 1,
                    '--python', script, '--', first, options.cycles_samples, '--seed', options.seed,
                    '--batch', count, *(['--denoise'] if options.denoise_cycles else [])],
                   folder/'cycles.log', 600*count)
        cycles_wall = time.perf_counter()-start
    for index in range(count):
        out = folder if count == 1 else folder/f'{index:03}'
        manifest = json.loads((out/'manifest.json').read_text())
        if manifest['candidate'].get('diagnostic', False) != getattr(options, 'diagnose', False):
            raise ValueError('diagnostic mode mismatch, rebuild studio-yardstick')
        frame = poses[index] if poses else pose+index
        key = (scene, variant, frame)
        if (manifest['samples'] != options.samples or manifest['orbit_frame'] != frame
                or manifest['scene'] != scene or manifest['variant'] != variant
                or manifest['size'] != list(map(int, options.size.split('x')))):
            raise ValueError('mismatched candidate settings')
        ref = out
        if options.reuse is not None:
            if getattr(options, 'all', False) and not poses and count > 1:
                key += (pose,)
            ref = options.reuse[key]
            verify_reference(ref, out, manifest, script)
        cycles = json.loads((ref/'cycles-meta.json').read_text())
        if (cycles['denoised'] != options.denoise_cycles or cycles['seed'] != options.seed
                or cycles['samples'] != options.cycles_samples):
            raise ValueError('mismatched Cycles settings')
        a = np.asarray(Image.open(out/'candidate.png').convert('RGB'), dtype=float)/255
        if list(a.shape[:2][::-1]) != manifest['size']:
            raise ValueError('unexpected output resolution')
        b = reference(ref)
        # Pin the actual target, including exposure, alpha and display transform.
        # This works even when the bulky intermediate images are discarded.
        reference_id = hashlib.sha256(np.ascontiguousarray(b, dtype='<f4')).hexdigest()
        check_candidate(a, b)
        score = metrics(a, b, previous, previous_reference)
        if manifest['candidate'].get('diagnostic') and manifest['candidate']['strategy'] == 'Adaptive':
            before = np.asarray(Image.open(out/'before-denoise.png').convert('RGB'), dtype=float)/255
            counts = np.asarray(Image.open(out/'sample-counts.png'))
            score['adaptive_detail'] = adaptive_detail(before, a, b, counts)
        if not poses:
            previous, previous_reference = a-b, b
        yield dict(pose=poses[index] if poses else pose, index=0 if poses else index,
                   reference_sha256=reference_id, independent_poses=bool(poses),
                   size=manifest['size'], candidate=manifest['candidate'], closed_lamps=closed_lamps,
                   outward_lamps=outward_lamps, fiber_layers=fiber_layers,
                   diagnostic=getattr(options, 'diagnose', False), wet_beads=wet_beads,
                   adapter=manifest['adapter'], hardware_rt=manifest['hardware_rt'],
                   samples_setting=options.samples, cycles=cycles, **score,
                   candidate_sequence_wall_s=wall, cycles_sequence_wall_s=cycles_wall, sequence_length=count)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--studio', type=Path, default=ROOT/'engine/target/release/studio-yardstick')
    parser.add_argument('--blender')
    parser.add_argument('--size', default='320x180')
    parser.add_argument('--frames', type=int, default=1)
    parser.add_argument('--samples', type=int, default=64)
    parser.add_argument('--denoise-cycles', action='store_true',
                        help='compare finished frames using Cycles OIDN with color, albedo and normals')
    parser.add_argument('--seed', type=int, default=17)
    lamps = parser.add_mutually_exclusive_group()
    lamps.add_argument('--closed-lamps', action='store_true',
                       help='Separate diagnostic with shadow-casting Cycles sphere emitters')
    lamps.add_argument('--outward-lamps', action='store_true',
                       help='Separate diagnostic with outward-only sphere emission and no bulb shadows')
    parser.add_argument('--wet-beads', action='store_true',
                        help='Separate Cycles reference with the planar wet scene droplet normals')
    parser.add_argument('--fiber-layers', choices=['base', 'sheen', 'anisotropy'],
                        help='Keep neither optional fiber layer or only the selected one in both renderers')
    parser.add_argument('--comparable', action='store_true',
                        help='leave out what the renderers define differently: lamps before other lamps, extreme brushing')
    parser.add_argument('--cycles-samples', type=int, default=128)
    parser.add_argument('--scenes', nargs='+', choices=BASES)
    parser.add_argument('--all', action='store_true', help='four lighting/lens variants and four poses per scene')
    parser.add_argument('--list', action='store_true')
    parser.add_argument('--reuse', type=Path, help='reuse a --keep run after checking every exported input')
    parser.add_argument('--diagnose', action='store_true',
                        help='retain per-stage Studio output diagnostics, excluding this run from timing comparisons')
    parser.add_argument('--export', type=int, nargs='?', const=8, metavar='FRAMES',
                        help='judge a frame of a slow camera move drawn as a video export, after this many others')
    parser.add_argument('--keep', action='store_true', help='retain all intermediate geometry and frames')
    parser.add_argument('--baseline', type=Path,
                        help='check this run against matched baseline results.jsonl')
    parser.add_argument('--out', type=Path)
    args = parser.parse_args()
    if args.baseline and (args.diagnose or not args.baseline.is_file()):
        parser.error('--baseline requires a results file and normal rendering')
    if args.export is not None and (args.export < 0 or args.diagnose or args.fiber_layers):
        parser.error('--export takes a frame count and normal rendering')
    if args.diagnose:
        args.keep = True
    if not 1 <= args.frames <= 180 or not 1 <= args.samples <= 4096 or args.cycles_samples < 1:
        parser.error('invalid frame or sample count')
    scenes = args.scenes or (BASES if args.all else ['hero', 'interior', 'fiber', 'skin', 'smoke', 'glass'])
    if args.wet_beads and scenes != ['wet']:
        parser.error('--wet-beads requires --scenes wet')
    if args.fiber_layers and scenes != ['fiber']:
        parser.error('--fiber-layers requires --scenes fiber')
    matrix = list(cases(scenes, args.all))
    if args.list:
        for name, v, p in matrix:
            print(name, v, p)
        return
    if args.all and args.frames == 1:
        matrix = [(s, v, POSES) for s in scenes for v in range(4)]
    blender = blender_path(args.blender)
    if args.reuse is not None:
        args.reuse = reference_index(args.reuse, by_sequence=args.all and args.frames > 1)
        if not args.reuse:
            parser.error('no retained frames found')
    if (args.reuse is None and not blender) or not args.studio.is_file():
        parser.error('build studio-yardstick with yardstick,oidn,metalfx and provide Blender')
    if not args.out or args.out.resolve().is_relative_to(ROOT):
        parser.error('--out must be a new directory outside the repository')
    args.out.mkdir(parents=True, exist_ok=False)
    failures = 0
    with (args.out/'results.jsonl').open('x') as report:
        for scene, variant, pose in matrix:
            key = dict(scene=scene, variant=variant, pose=pose)
            group = 'poses' if isinstance(pose, tuple) else pose
            folder = Path(tempfile.mkdtemp(prefix=f'{scene}-{variant}-{group}-', dir=args.out))
            try:
                for row in execute(args, blender, folder, **key):
                    print(json.dumps({**key, **row}, allow_nan=False), file=report, flush=True)
                    print(scene, variant, row["pose"], row['index'], row['candidate']['strategy'],
                          round(row['ssim'], 4), flush=True)
            except (OSError, subprocess.SubprocessError, ValueError, KeyError) as error:
                failures += 1
                print(json.dumps({**key, 'error': str(error), 'folder': str(folder)}),
                      file=report, flush=True)
                print('Failed', scene, folder, flush=True)
            else:
                if not args.keep:
                    import shutil
                    shutil.rmtree(folder)
    if failures:
        raise SystemExit(f'{failures} failed cases; see results.jsonl')

    if args.baseline:
        from regression import compare_files
        comparison = compare_files(args.baseline, args.out/'results.jsonl')
        (args.out/'comparison.json').write_text(json.dumps(comparison, indent=2, allow_nan=False))
        if comparison['path_changed_frames']:
            print(f"Render path or history differs on {comparison['path_changed_frames']} "
                  "frames. See path_changed_indices in comparison.json.")
        if comparison['regressions']:
            raise SystemExit('regression detected, see comparison.json')


if __name__ == '__main__':
    main()
