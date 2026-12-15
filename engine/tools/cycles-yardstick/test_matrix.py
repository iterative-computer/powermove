"""Fast tests for the comparison matrix without invoking either renderer."""
import unittest

import numpy as np

from matrix import BASES, cases, metrics


class MatrixTests(unittest.TestCase):
    def test_local_shadow_change_below_highlight_threshold(self):
        reference = np.full((72, 80, 3), .25)
        frame = reference.copy()
        frame[19:51, 33:65] -= .125
        first = metrics(frame, reference)
        self.assertIsNone(first['luma_delta_patch'])
        self.assertEqual(first['luma_patch']['xywh'], [33, 19, 32, 32])
        self.assertAlmostEqual(first['luma_patch']['mae'], .125)
        old_error = reference - frame
        changed = metrics(frame, reference, old_error, reference)
        self.assertEqual(changed['highlight_delta_patch']['mae'], 0.)
        self.assertEqual(changed['luma_delta_patch']['xywh'], [33, 19, 32, 32])
        self.assertAlmostEqual(changed['luma_delta_patch']['mae'], .25)
        same = metrics(frame, reference, frame - reference)
        self.assertEqual(same['luma_delta_patch'], {'mae': 0., 'xywh': None})

    def test_shifted_lights_cannot_cancel_each_other(self):
        reference = np.full((8, 12, 3), .2)
        reference[:, 1] = .9
        shifted = np.roll(reference, 1, axis=1)
        score = metrics(shifted, reference)
        self.assertAlmostEqual(score['highlight_loss'], .3 / 12)
        self.assertAlmostEqual(score['highlight_excess'], .3 / 12)
        self.assertIsNone(score['highlight_delta_mae'])
        self.assertEqual(metrics(reference, reference)['highlight_loss'], 0.)

    def test_fading_and_lingering_highlights(self):
        dark = np.full((8, 12, 3), .1)
        old = dark.copy()
        old[:, 5] = 1.
        # Light persisted for one extra frame. The following frame clears it.
        self.assertAlmostEqual(metrics(old, dark, old-old, old)['highlight_delta_mae'], .4 / 12)
        self.assertAlmostEqual(metrics(dark, dark, old-dark, dark)['highlight_delta_mae'], .4 / 12)
        self.assertEqual(metrics(old, dark, old-dark, dark)['highlight_delta_mae'], 0.)
        self.assertEqual(metrics(dark+.2, dark)['highlight_excess'], 0.)

    def test_highlight_change_localizes_an_error_across_tile_boundaries(self):
        ref = np.zeros((68, 77, 3))
        frame = ref.copy()
        frame[15:47, 19:51] = 1.
        self.assertIsNone(metrics(frame, ref)['highlight_delta_patch'])
        change = metrics(frame, ref, ref, ref)['highlight_delta_patch']
        self.assertEqual(change['xywh'], [19, 15, 32, 32])
        self.assertAlmostEqual(change['mae'], .4)
        # An error that persists unchanged has no temporal residual.
        static = metrics(frame, ref, frame, ref)['highlight_delta_patch']
        self.assertEqual(static, {'xywh': None, 'mae': 0.})

    def test_patch_at_last_pixel_in_a_short_frame(self):
        from matrix import worst_patch
        delta = np.zeros((11, 51))
        delta[-1, -1] = -.25
        self.assertEqual(worst_patch(delta), {'xywh': [19, 0, 32, 11], 'mae': .25 / (11 * 32)})

    def test_adaptive_detail_keeps_polarity_orientation_and_center_samples(self):
        from matrix import adaptive_detail
        for horizontal in (False, True):
            for sign in (-1, 1):
                target = np.full((6, 9, 3), .5)
                counts = np.full((6, 9), 16, dtype=np.uint16)
                target[:, 2] += sign * .25
                counts[:, 2] = 512
                if horizontal:
                    target, counts = target.swapaxes(0, 1), counts.T
                before = 1. - target
                after = target * .5 + .25
                score = adaptive_detail(before, after, target, counts)
                self.assertEqual(score['stroke_count'], 6)
                self.assertEqual(score['stroke_center_samples'], 512)
                self.assertAlmostEqual(score['reference_contrast'], .25)
                self.assertAlmostEqual(score['before_contrast'], -.25)
                self.assertAlmostEqual(score['after_contrast'], .125)

    def test_adaptive_detail_handles_no_strokes_and_rejects_incomplete_frames(self):
        from matrix import adaptive_detail
        a = np.ones((6, 9, 3))
        counts = np.ones((6, 9), dtype=np.uint16)
        score = adaptive_detail(a, a, a, counts)
        self.assertEqual(score['stroke_count'], 0)
        self.assertIsNone(score['before_contrast'])
        self.assertIsNone(score['stroke_center_samples'])
        for invalid in (counts.T, counts * 0, counts * .5):
            with self.assertRaises(ValueError):
                adaptive_detail(a, a, a, invalid)

    def test_repeated_cycles_frames_must_use_independent_seeds(self):
        from repeatability import matched_metadata
        meta = dict(seed=17, samples=128, device=['GPU'], blender='5.2',
                    denoised=True, channel_renders=1, filter_glossy=0,
                    reflective_caustics=True, refractive_caustics=True,
                    mnee_configured=False)
        matched_metadata(meta, dict(meta, seed=823))
        with self.assertRaisesRegex(ValueError, 'independent'):
            matched_metadata(meta, meta)
        for key in meta.keys() - {'seed'}:
            with self.assertRaisesRegex(ValueError, key):
                matched_metadata(meta, dict(meta, seed=823, **{key: None}))

    def test_seed_diagnostic_does_not_clip_negative_estimates(self):
        from repeatability import compare_seeds
        mid = np.full((16, 16, 3), 0.5)
        a, b = mid - 1/255, mid + 1/255
        scores = compare_seeds(mid, a, b)
        self.assertAlmostEqual(scores['cycles_variance_255'], 2.)
        self.assertAlmostEqual(scores['residual_mse_255'], -1.)
        self.assertAlmostEqual(compare_seeds(mid + 3/255, a, b)['residual_mse_255'], 8.)

    def test_paired_motion_keeps_signed_changes_and_cancels_static_bias(self):
        from repeatability import motion_scores
        flat = np.full((3, 6, 3), 0.5)
        start = (flat + .1, flat, flat)
        self.assertEqual(motion_scores(start, start)['residual_mse_255'], 0.)
        a, b = flat.copy(), flat.copy()
        a[:, 2] -= 5/255
        b[:, 2] -= 7/255
        end = (flat + .1, a, b)
        scores = motion_scores(start, end, (2, 0, 1, 3))
        self.assertAlmostEqual(scores['mean_bias_255'], 1.)
        self.assertAlmostEqual(scores['region']['residual_mse_255'], 35.)
        self.assertAlmostEqual(scores['region']['cycles_variance_255'], 2.)
        self.assertAlmostEqual(motion_scores(end, start)['mean_bias_255'], -1.)
        with self.assertRaisesRegex(ValueError, 'dimensions'):
            motion_scores(start, (flat[:1], a, b))

    def test_rgb_change_response_is_signed_and_local_to_the_crop(self):
        from repeatability import motion_scores
        flat = np.full((4, 5, 3), .5)
        delta = np.zeros_like(flat)
        delta[:, 1] = [.25, 0., -.25]
        # Exact movement elsewhere must not hide an attenuated color change.
        delta[:, 3] = .25
        for scale in (-1., 0., .25, 1., 1.5):
            candidate = flat + delta
            candidate[:, 1] = flat[:, 1] + scale*delta[:, 1]
            scores = motion_scores((flat, flat, flat), (candidate, flat+delta, flat+delta),
                                   (1, 0, 1, 4))
            crop = scores['region']
            self.assertAlmostEqual(crop['change_response'], scale)
            self.assertAlmostEqual(crop['change_power_255'], 2*(255*.25)**2/3)
            self.assertAlmostEqual(crop['aligned_change_255'], scale*crop['change_power_255'])
            self.assertAlmostEqual(scores['change_response'], (2*scale+3)/5)

    def test_change_response_omitted_on_static_and_noise_dominated_frames(self):
        from repeatability import motion_scores
        flat = np.full((4, 5, 3), .5)
        for a, b in [(0., 0.), (.1, -.1), (.01, .1)]:
            scores = motion_scores((flat, flat, flat), (flat+.1, flat+a, flat+b))
            self.assertIsNone(scores['change_response'])
            self.assertAlmostEqual(scores['change_power_255'], a*b*255**2)

    def test_motion_summary_pools_energy_and_separates_unrelated_changes(self):
        from repeatability import motion_error, pooled_motion
        # Reference moves by 3 then 4 levels. Changes orthogonal to (3, 4)
        # contribute to residual error even at a perfect fitted response.
        def change(observed, expected):
            c, r = (np.full((2, 2, 3), v/255.) for v in (observed, expected))
            return motion_error(c, r, r)

        for gain in (0., .5, 1., -1.):
            scores = pooled_motion([change(3*gain-4, 3), change(4*gain+3, 4)])
            self.assertAlmostEqual(scores['change_response'], gain)
            self.assertAlmostEqual(scores['response_mse_255'], 12.5*(gain-1)**2)
            self.assertAlmostEqual(scores['remaining_mse_255'], 12.5)
        static = pooled_motion([change(2., 0.)])
        self.assertAlmostEqual(static['residual_mse_255'], 4.)
        for k in ('change_response', 'response_mse_255', 'remaining_mse_255'):
            self.assertIsNone(static[k])

    def test_motion_summary_measures_crops_and_keeps_noisy_transitions(self):
        from repeatability import motion_scores, pooled_motion
        flat = np.full((2, 2, 3), .5)
        def change(c, a, b):
            frames = [flat.copy() for _ in range(3)]
            for img, value in zip(frames, (c, a, b)):
                img[0, 0] += value / 255.
            return motion_scores((flat,)*3, frames, (0, 0, 1, 1))
        noisy = change(5, 0, 2)
        self.assertIsNone(noisy['change_response'])
        scores = pooled_motion([noisy, change(4, 4, 4)])
        self.assertEqual(scores['region']['xywh'], [0, 0, 1, 1])
        self.assertAlmostEqual(scores['region']['change_response'], 21/16)
        self.assertAlmostEqual(scores['region']['residual_mse_255'], 7.5)
        self.assertAlmostEqual(scores['residual_mse_255'], 7.5/4)

    def test_paired_motion_keeps_overlapping_runs_separate_and_skips_gaps(self):
        import json
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from unittest.mock import patch
        from PIL import Image
        from repeatability import evaluate, motion_summary
        meta = dict(samples=128, device=['CPU'], blender='5.2', denoised=False,
                    channel_renders=1, filter_glossy=0, reflective_caustics=True,
                    refractive_caustics=True, mnee_configured=False)
        with TemporaryDirectory() as tmp, patch('repeatability.verify_reference'), \
                patch('repeatability.reference', return_value=np.full((16, 16, 3), .5)):
            roots = [Path(tmp)/name for name in ('candidate', 'a', 'b')]
            for root, seed in zip(roots, (0, 17, 823)):
                for start, poses in [(0, [0, 1, 3]), (1, [1, 2])]:
                    for index, pose in enumerate(poses):
                        folder = root/str(start)/f'{index:03}'
                        folder.mkdir(parents=True)
                        manifest = dict(scene='hero', variant=0, orbit_frame=pose, size=[16, 16])
                        (folder/'manifest.json').write_text(json.dumps(manifest))
                        if seed:
                            (folder/'cycles-meta.json').write_text(json.dumps(dict(meta, seed=seed)))
                        else:
                            Image.new('RGB', (16, 16), (128, 128, 128)).save(folder/'candidate.png')
            rows = list(evaluate(*roots, motion=True))
            self.assertEqual([(r['start'], r['pose']) for r in rows if r['motion'] is not None],
                             [(0, 1), (1, 2)])
            runs = list(motion_summary(rows))
            self.assertEqual([(r['start'], r['first_pose'], r['last_pose'], r['transitions'])
                              for r in runs], [(0, 0, 1, 1), (0, 3, 3, 0), (1, 1, 2, 1)])
            self.assertIsNone(runs[1]['motion'])
            (roots[2]/'1/001/cycles-meta.json').write_text(json.dumps(dict(meta, seed=42)))
            with self.assertRaisesRegex(ValueError, 'seed changed'):
                list(evaluate(*roots, motion=True))

    def test_paired_contrast_separates_missing_lines_from_reference_noise(self):
        from repeatability import paired_error
        flat = np.full((1, 3, 3), .5)
        a, b = flat.copy(), flat.copy()
        a[:, 1] -= 9/255
        b[:, 1] -= 11/255
        for transpose in (False, True):
            c, x, y = [v.swapaxes(0, 1) if transpose else v for v in (flat, a, b)]
            result = paired_error(c + .1, x, y)
            self.assertEqual(result['contrast_count'], 1)
            self.assertAlmostEqual(result['contrast_mse_255'], 99.)
            self.assertAlmostEqual(result['cycles_contrast_variance_255'], 2.)
            self.assertAlmostEqual(paired_error((x+y)/2, x, y)['contrast_mse_255'], -1.)
        point = flat[:, :1]
        self.assertIsNone(paired_error(point, point, point)['contrast_mse_255'])

    def test_region_noise_keeps_the_full_frame_and_rejects_invalid_inputs(self):
        from repeatability import compare_seeds
        ref = np.full((16, 16, 3), .5)
        candidate = ref.copy()
        candidate[4:8, 2:10] -= 8/255
        scores = compare_seeds(candidate, ref - 1/255, ref + 1/255, (2, 4, 8, 4))
        self.assertAlmostEqual(scores['mean_bias_255'], -1.)
        self.assertAlmostEqual(scores['region']['mean_bias_255'], -8.)
        self.assertAlmostEqual(scores['region']['residual_mse_255'], 63.)
        for box in [(-1, 4, 8, 4), (2, 4, 15, 4), (2, 4, 0, 4), (2, 14, 8, 4)]:
            with self.assertRaisesRegex(ValueError, 'region'):
                compare_seeds(candidate, ref, ref, box)
        with self.assertRaisesRegex(ValueError, 'all-black'):
            compare_seeds(np.zeros_like(ref), ref, ref, (2, 4, 8, 4))

    def test_stage_diagnostics_do_not_count_as_benchmarks(self):
        from parity import validate
        for row in [dict(diagnostic=True), dict(candidate=dict(diagnostic=True))]:
            with self.assertRaisesRegex(ValueError, 'diagnostic readbacks'):
                validate([row], [160, 90], 64, 128, 17)

    def test_wet_control_does_not_change_the_standard_reference(self):
        from matrix import exporter_script, wet_exporter, matrix_exporter
        from parity import validate
        original = matrix_exporter()
        wet = wet_exporter(original)
        self.assertEqual(matrix_exporter(), exporter_script())
        self.assertNotIn('def bead_table', original)
        self.assertIn('def bead_table', wet)
        self.assertNotIn('droplet normals unsupported', wet)
        compile(wet, 'render_cycles.py', 'exec')
        with self.assertRaisesRegex(ValueError, 'droplet mapping'):
            wet_exporter(wet)
        with self.assertRaisesRegex(ValueError, 'wet bead'):
            validate([dict(wet_beads=True)], [160, 90], 64, 128, 17)

    def test_bead_cell_centers_and_radii_match_float_bit_hash(self):
        from wet_nodes import bead_table
        table = bead_table(.55)
        self.assertEqual(table.shape, (40, 40, 4))
        self.assertEqual(table.dtype, np.float32)
        # Cell (0,0), an occupied neighbor whose center is outside the UV
        # boundary, and an absent cell. The texture includes a two-cell border.
        np.testing.assert_allclose(table[2, 2, :3], [.48079467, .66274065, .1853152], atol=1e-6)
        np.testing.assert_allclose(table[2, 1, :3], [-.5544065, .5877136, .34917492], atol=1e-6)
        self.assertEqual(table[3, 9, 2], 0.)
        self.assertEqual(np.count_nonzero(table[..., 2]), 908)
        self.assertTrue(np.all(bead_table(1.)[..., 2] >= table[..., 2]))
        with self.assertRaises(ValueError):
            bead_table(float('nan'))

    def test_planar_beads_reject_unsupported_uvs_and_orientations(self):
        from wet_nodes import validate_wet_plane
        mesh = dict(normals=[dict(x=0, y=1, z=0)], uvs=[(0., 1.)])
        data = dict(objects=[dict(material=2, mesh=mesh)])
        validate_wet_plane(data, 2)
        with self.assertRaisesRegex(ValueError, 'untransformed'):
            validate_wet_plane(dict(data, instances=[dict(object=0)]), 2)
        mesh['uvs'] = [(0., -1.)]
        with self.assertRaisesRegex(ValueError, 'UVs'):
            validate_wet_plane(data, 2)
        mesh['normals'][0]['y'] = -1
        with self.assertRaisesRegex(ValueError, 'normals'):
            validate_wet_plane(data, 2)

    def test_closed_lamps_are_a_separate_control(self):
        from matrix import exporter_script, matrix_exporter
        from parity import validate
        self.assertEqual(matrix_exporter(), exporter_script())
        closed = matrix_exporter(True)
        self.assertNotEqual(closed, exporter_script())
        self.assertIn('obj.visible_shadow = not rim', closed)
        compile(closed, 'render_cycles.py', 'exec')
        with self.assertRaisesRegex(ValueError, 'closed-lamp'):
            validate([dict(closed_lamps=True)], [160, 90], 64, 128, 17)

    def test_outward_lamps_do_not_introduce_shadows_or_replace_the_baseline(self):
        from matrix import matrix_exporter
        from parity import validate
        outward = matrix_exporter(outward_lamps=True)
        compile(outward, 'render_cycles.py', 'exec')
        self.assertIn("obj.visible_shadow = False", outward)
        self.assertIn("        links.new(geometry.outputs['Backfacing'], mix.inputs[0])", outward)
        self.assertNotIn("links.new(emit.outputs[0], output.inputs['Surface'])", outward)
        self.assertIn("elif spot:", outward)
        self.assertNotEqual(outward, matrix_exporter())
        with self.assertRaisesRegex(ValueError, 'only one lamp control'):
            matrix_exporter(closed_lamps=True, outward_lamps=True)
        with self.assertRaisesRegex(ValueError, 'outward-lamp'):
            validate([dict(outward_lamps=True)], [160, 90], 64, 128, 17)

    def test_fiber_controls_cannot_replace_a_standard_reference(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from matrix import verify_reference
        from parity import validate
        with TemporaryDirectory() as folder:
            root = Path(folder)
            script = root/'render_cycles.py'
            script.write_text('# identical exporter')
            (root/'manifest.json').write_text('{}')
            for mode in ['base', 'sheen', 'anisotropy']:
                with self.assertRaisesRegex(ValueError, 'fiber layer'):
                    verify_reference(root, root, dict(fiber_layers=mode), script)
                with self.assertRaisesRegex(ValueError, 'fiber layer'):
                    validate([dict(fiber_layers=mode)], [160, 90], 64, 128, 17)

    def test_black_render_is_a_failed_case_unless_the_scene_is_dark(self):
        from matrix import check_candidate
        black = np.zeros((16, 16, 3))
        check_candidate(black, black)
        check_candidate(black, black + .25 / 255)
        check_candidate(black + .1, black + .5)
        with self.assertRaisesRegex(ValueError, "all-black"):
            check_candidate(black, black + .5)

    def test_coverage(self):
        keys = list(cases(BASES, True))
        self.assertEqual(len(set(keys)), 288)
        self.assertEqual(len(keys), 288)
        self.assertIn(('fiber', 3, 171), keys)
        self.assertIn(('smoke', 1, 0), keys)

    def test_frame_change_and_edges(self):
        a = np.zeros((16, 16, 3))
        a[:, 8:] = 0.5
        b = a + 0.1
        self.assertAlmostEqual(metrics(a, a)['ssim'], 1)
        self.assertAlmostEqual(metrics(b, a)['edge_mae'], 0.1)
        self.assertIsNone(metrics(a, b)['frame_delta_mae'])
        self.assertAlmostEqual(metrics(a, b, a-b)['frame_delta_mae'], 0)
        self.assertAlmostEqual(metrics(b, a, a-b)['frame_delta_mae'], 0.2)
        with self.assertRaises(ValueError):
            metrics(a, b[:, :-1])
        b[8, 8] = np.nan
        with self.assertRaises(ValueError):
            metrics(a, b)

    def test_moving_strokes_score_both_departure_and_arrival(self):
        for axis in (0, 1):
            for delta in (-.3, .3):
                base = np.full((16, 16, 3), .5)
                old, new = base.copy(), base.copy()
                old.swapaxes(0, axis)[4] += delta
                new.swapaxes(0, axis)[10] += delta
                # The candidate hangs on to the old line for an extra frame.
                ghost = metrics(old, new, old-old, old)
                self.assertEqual(ghost['stroke_delta_count'], 32)
                self.assertAlmostEqual(ghost['stroke_delta_mae'], .3)
                # A constant exposure offset does not change stroke contrast.
                correct = metrics(new+.1, new, old-old, old)
                self.assertAlmostEqual(correct['stroke_delta_mae'], 0)
                self.assertAlmostEqual(metrics(old, base, old-old, old)['stroke_delta_mae'], .3)

    def test_stroke_animation_resets_on_independent_poses(self):
        a = np.full((16, 16, 3), .5)
        a[:, 7] = .9
        self.assertIsNone(metrics(a, a)['stroke_delta_mae'])
        self.assertEqual(metrics(a, a, a-a, a)['stroke_delta_count'], 16)
        with self.assertRaisesRegex(ValueError, 'matching previous'):
            metrics(a, a, a-a, a[:1])

    def test_erased_single_pixel_strokes_and_softening(self):
        base = np.full((16, 16, 3), .5)
        for delta in (-.3, .3):
            for axis in (0, 1):
                reference = base.copy()
                reference.swapaxes(0, axis)[8] += delta
                erased = metrics(base, reference)
                self.assertEqual(erased['edge_mae'], 0.)
                self.assertEqual(erased['stroke_count'], 16)
                self.assertAlmostEqual(erased['stroke_contrast_mae'], .3)
                softened = (base + reference) / 2
                self.assertAlmostEqual(metrics(softened, reference)['stroke_contrast_mae'], .15)
                self.assertAlmostEqual(metrics(reference + .1, reference)['stroke_contrast_mae'], 0.)
                self.assertIsNone(metrics(reference, base)['stroke_contrast_mae'])

    def test_single_edge_does_not_wrap_into_a_stroke(self):
        reference = np.zeros((16, 16, 3))
        reference[:, 1:] = .5
        self.assertEqual(metrics(reference, reference)['stroke_count'], 0)

    def test_gate_requires_every_still_individually(self):
        from parity import validate, report
        rows = [dict(scene=s, variant=v, pose=p, index=0, size=[160, 90],
                     hardware_rt=True, adapter='GPU', samples_setting=64, frame_delta_mae=None,
                     candidate=dict(seconds=1, history=False, gi_history_available=False),
                     cycles=dict(samples=128, seed=17, denoised=True, blender='5', seconds=2,
                                 device=['GPU'], warnings=[]),
                     ssim=1., mae=0., edge_mae=None) for s, v, p in cases(BASES, True)]

        def check():
            validate(rows, [160, 90], 64, 128, 17)

        check()
        self.assertTrue(report(rows)[1])
        rows[0]['ssim'] = .9949
        self.assertFalse(report(rows)[1])
        for field, value in [('size', [320, 180]), ('ssim', np.nan), ('error', 'failed'),
                             ('index', 1), ('pose', 4), ('samples_setting', 63)]:
            with self.subTest(field=field):
                original = rows[0]
                rows[0] = dict(original, **{field: value})
                with self.assertRaises(ValueError):
                    check()
                rows[0] = original
        rows[0]['cycles']['denoised'] = False
        with self.assertRaises(ValueError):
            check()
        rows.pop(0)
        with self.assertRaises(ValueError):
            check()

    def test_replay_checks_pixels_geometry_and_exporter(self):
        import json
        import tempfile
        from pathlib import Path
        from matrix import verify_reference, reference_index
        with tempfile.TemporaryDirectory() as root:
            old, new = Path(root)/'a', Path(root)/'b'
            old.mkdir()
            new.mkdir()
            manifest = dict(variant=0, orbit_frame=0, scene='hero', size=[10, 20], time=0,
                            map={}, sun=None, floor_albedo=.82, bounces=8, clamp=64)
            (old/'manifest.json').write_text(json.dumps(manifest))
            self.assertEqual(reference_index(Path(root))[('hero', 0, 0)], old)
            names = ['scene.json', 'placements.json', 'screen.png', 'world.exr', 'render_cycles.py']
            for name in names:
                for folder in (old, new):
                    (folder/name).write_bytes(b'abc')
            verify_reference(old, new, manifest, new/'render_cycles.py')
            for name in names:
                (new/name).write_bytes(b'xyz')
                with self.assertRaises(ValueError):
                    verify_reference(old, new, manifest, new/'render_cycles.py')
                (new/name).write_bytes(b'abc')
            with self.assertRaises(ValueError):
                verify_reference(old, new, dict(manifest, sun=True), new/'render_cycles.py')

            # Different PNG encoders can represent the very same display map.
            from PIL import Image, PngImagePlugin
            def save(folder, level, alpha=255, intent=0, extra=False):
                image = Image.new('RGBA', (32, 32), (17, 32, 49, alpha))
                metadata = PngImagePlugin.PngInfo()
                metadata.add(b'sRGB', bytes([intent]))
                if extra:
                    metadata.add_text('description', 'new metadata')
                image.save(folder/'screen.png', compress_level=level, pnginfo=metadata)

            save(old, 0)
            save(new, 9)
            self.assertNotEqual((old/'screen.png').read_bytes(), (new/'screen.png').read_bytes())
            verify_reference(old, new, manifest, new/'render_cycles.py')
            for change in (dict(alpha=254), dict(intent=1), dict(extra=True)):
                save(new, 9, **change)
                with self.assertRaisesRegex(ValueError, 'screen.png'):
                    verify_reference(old, new, manifest, new/'render_cycles.py')
            save(new, 9)
            broken = bytearray((new/'screen.png').read_bytes())
            broken[-13] ^= 1  # IDAT CRC, leaving the compressed pixels intact.
            (new/'screen.png').write_bytes(broken)
            with self.assertRaisesRegex(ValueError, 'screen.png'):
                verify_reference(old, new, manifest, new/'render_cycles.py')
