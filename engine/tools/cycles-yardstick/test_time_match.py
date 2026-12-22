"""Time selection and reference independence without invoking either renderer."""
import json
from pathlib import Path
import tempfile
import unittest

import numpy as np
from PIL import Image

from time_match import cpu_exporter, evaluate, matrix_exporter, select, summarize, validate_seeds


def timed():
    candidate = dict(history=False, gi_history_available=False, seconds=1., strategy='Adaptive')
    cycles = dict(device=['GPU'], seed=17, denoised=True, samples=128, seconds=1.1,
                  blender='5.2', channel_renders=1, filter_glossy=0, reflective_caustics=True,
                  refractive_caustics=True, mnee_configured=False, warnings=[])
    return dict(scene='hero', variant=0, pose=0, index=0, adapter='GPU', hardware_rt=True,
                size=[16, 16], samples_setting=64, frame_delta_mae=None,
                cycles_sequence_wall_s=4., candidate_sequence_wall_s=2., candidate=candidate, cycles=cycles)


class TimeMatchTests(unittest.TestCase):
    def test_filter_is_symmetric_and_independent_of_quality(self):
        row = timed()
        self.assertEqual(len(select([row], 1.1)), 1)
        row['cycles']['seconds'] = 1.
        row['candidate']['seconds'] = 1.1
        self.assertEqual(len(select([row], 1.1)), 1)
        row['candidate']['seconds'] += .001
        self.assertFalse(select([row], 1.1))

    def test_reject_unusable_pairs(self):
        row = timed()
        for bad in [dict(cycles_sequence_wall_s=None), dict(cycles_sequence_wall_s=float('nan')),
                    dict(candidate_sequence_wall_s=None), dict(index=1), dict(diagnostic=True),
                    dict(candidate=dict(row['candidate'], history=True)),
                    dict(candidate=dict(row['candidate'], seconds=float('nan')))]:
            with self.assertRaises(ValueError):
                select([dict(row, **bad)], 1.1)
        with self.assertRaises(ValueError):
            select([row, row], 1.1)
        with self.assertRaises(ValueError):
            select([row, dict(row, variant=1, adapter='other')], 1.1)

    def test_references_must_be_independent_of_timed_seed_and_each_other(self):
        base = timed()['cycles']
        a = dict(base, denoised=False, samples=1024, seed=29, device=['CPU diagnostic'])
        b = dict(a, seed=31)
        validate_seeds(base, a, b)
        for x, y in [(a, a), (a, dict(b, seed=17)), (a, dict(b, warnings=['changed'])),
                     (a, dict(b, seed=-1)), (a, dict(b, seed=2**31)),
                     (dict(a, samples=128), dict(b, samples=128))]:
            with self.assertRaises(ValueError):
                validate_seeds(base, x, y)

    def test_lamp_mappings_must_match_across_all_poses(self):
        row = timed()
        other = dict(row, pose=4, outward_lamps=True)
        self.assertEqual(len(select([other], 1.1)), 1)
        with self.assertRaisesRegex(ValueError, 'lamp'):
            select([row, other], 1.1)
        self.assertNotEqual(cpu_exporter(), cpu_exporter(True))

    def test_no_win_when_one_seed_or_the_average_disagrees(self):
        a = dict(mae=.1, pooled_mae=.11, seed_mae=[.15, .15])
        b = dict(mae=.2, pooled_mae=.22, seed_mae=[.25, .25])
        cases = [(a, b), (b, a), (a, a), (a, dict(b, seed_mae=[.14, .3])),
                 (a, dict(b, mae=.08)), (a, dict(b, pooled_mae=.09))]
        report = summarize([dict(studio=x, cycles=y) for x, y in cases])
        self.assertEqual(report['lower_mae_on_both_seeds_and_both_averages'],
                         dict(studio=1, cycles=1, split_or_tied=4))
        self.assertAlmostEqual(report['mean_mae_255']['studio'], .7 / 6 * 255)

    def test_both_compared_to_the_same_target_and_changed_scenes_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            row = timed()
            scene = dict(exposure=1., backdrop=dict(x=0., y=0., z=0.))
            settings = {k: row[k] for k in ('scene', 'variant', 'size', 'candidate', 'adapter', 'hardware_rt')}
            case, first, second = [Path(directory)/n for n in ('pair', 'first', 'second')]
            for i, folder in enumerate((case, first, second)):
                folder.mkdir()
                meta = row['cycles'] if i == 0 else dict(row['cycles'], seed=19+i, samples=1024,
                                                          denoised=False, device=['CPU diagnostic'])
                (folder/'cycles-meta.json').write_text(json.dumps(meta))
                manifest = dict(settings, orbit_frame=0, time=0, samples=64, map={}, sun=None,
                                floor_albedo=.82, bounces=8, clamp=64)
                (folder/'manifest.json').write_text(json.dumps(manifest))
                (folder/'scene.json').write_text(json.dumps(scene))
                (folder/'render_cycles.py').write_text(cpu_exporter() if i else matrix_exporter())
                for file in ('placements.json', 'screen.png', 'world.exr'):
                    (folder/file).write_bytes(b'same')
                rgba = np.zeros((16, 16, 4), dtype=np.float32)
                rgba[..., 3] = 1.
                np.save(folder/'cycles.npy', rgba)
            Image.new('RGB', (16, 16), 'white').save(case/'candidate.png')
            row['mae'] = 1.
            result = evaluate(row, case, first, second)
            self.assertEqual(result['studio']['mae'], 1.)
            self.assertEqual(result['cycles']['mae'], 0.)
            self.assertEqual(result['pooling_shift'], 0.)
            # A rare bright path is compressed differently before pooling.
            bright = rgba.copy()
            bright[..., :3] = 5.
            timed_rgb = rgba.copy()
            timed_rgb[0, 0, :3] = 1e6
            np.save(case/'cycles.npy', timed_rgb)
            np.save(second/'cycles.npy', bright)
            result = evaluate(dict(row, mae=255 / 256), case, first, second)
            self.assertGreater(result['pooling_shift'], .4)
            self.assertLess(result['studio']['pooled_mae'], result['studio']['mae'])
            self.assertGreater(result['cycles']['pooled_mae'], result['cycles']['mae'])
            np.save(case/'cycles.npy', rgba)
            np.save(second/'cycles.npy', rgba)
            (second/'render_cycles.py').write_text(cpu_exporter(True))
            with self.assertRaisesRegex(ValueError, 'exporter'):
                evaluate(row, case, first, second)
            for folder in (first, second):
                (folder/'render_cycles.py').write_text(cpu_exporter(True))
            (case/'render_cycles.py').write_text(matrix_exporter(outward_lamps=True))
            row['outward_lamps'] = True
            self.assertEqual(evaluate(row, case, first, second)['cycles']['mae'], 0.)
            (second/'world.exr').write_bytes(b'diff')
            with self.assertRaisesRegex(ValueError, 'world.exr'):
                evaluate(row, case, first, second)
