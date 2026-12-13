"""Fast tests for the comparison matrix without invoking either renderer."""
import unittest

import numpy as np

from matrix import BASES, cases, metrics


class MatrixTests(unittest.TestCase):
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
