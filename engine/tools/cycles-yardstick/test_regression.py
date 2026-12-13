import copy
import unittest

from regression import compare


def sequence():
    return [dict(scene='hero', variant=0, pose=0, index=i, independent_poses=False,
                 size=[320, 180], adapter='test', hardware_rt=True, samples_setting=64,
                 sequence_length=3, reference_sha256=str(i),
                 cycles=dict(samples=512, seed=13, blender='5', device=['gpu'], denoised=True),
                 candidate=dict(seconds=t, device_bytes=1000),
                 mae=.01, edge_mae=.03, ssim=.98, frame_delta_mae=.01 if i else None,
                 stroke_contrast_mae=None, stroke_delta_mae=None)
            for i, t in enumerate((.8, .02, .035))]


class RegressionTests(unittest.TestCase):
    def setUp(self):
        self.old = sequence()
        self.new = copy.deepcopy(self.old)

    def test_separates_first_frame_from_motion(self):
        report = compare(self.old, reversed(self.new))
        self.assertFalse(report['regressions'])
        stats = report['cases'][0]['after']
        self.assertEqual(stats['first_ms'], 800)
        self.assertEqual(stats['warm_frames'], 2)
        self.assertEqual(stats['warm_p95_ms'], 35)
        self.assertEqual(stats['warm_over_30fps_budget'], 1)

    def test_flags_individual_quality_speed_and_memory_losses(self):
        self.new[1]['frame_delta_mae'] = .02
        self.new[2]['frame_delta_mae'] = 0.
        self.new[1]['candidate'] = dict(seconds=.1, device_bytes=1200)
        self.new[0]['ssim'] -= .01
        changes = compare(self.old, self.new)['regressions']
        self.assertEqual({c['metric'] for c in changes},
                         {'frame_delta_mae', 'ssim', 'warm_p95_ms', 'max_device_bytes'})

    def test_mismatched_references_and_diagnostics_fail_closed(self):
        for change in [dict(reference_sha256='different'), dict(samples_setting=32),
                       dict(diagnostic=True), dict(error='fail'), dict(hardware_rt=False),
                       dict(mae=float('nan')), dict(edge_mae=None), dict(frame_delta_mae=None)]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                compare(self.old, [self.old[0], {**self.old[1], **change}, self.old[2]])

    def test_rejects_truncated_or_duplicated_sequences(self):
        for frames in ([], self.old[1:], self.old[:2], self.old + self.old):
            with self.assertRaises(ValueError):
                compare(frames, frames)

    def test_independent_poses_have_no_warm_timing(self):
        for i, row in enumerate(self.old):
            row.update(index=0, pose=i, independent_poses=True, frame_delta_mae=None)
            row['candidate']['device_bytes'] = None
        with self.assertRaisesRegex(ValueError, 'incomplete independent poses'):
            compare(self.old[:-1], self.old[:-1])
        report = compare(self.old, self.old)
        self.assertEqual(len(report['cases']), 3)
        for case in report['cases']:
            self.assertIsNone(case['before']['warm_p95_ms'])
            self.assertIsNone(case['before']['max_device_bytes'])

    def test_overlapping_orbits_retain_their_own_reference(self):
        import json
        import tempfile
        from pathlib import Path
        from matrix import reference_index
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, start in [('a', 0), ('b', 4)]:
                for i in range(6):
                    folder = root/name/f'{i:03}'
                    folder.mkdir(parents=True)
                    data = dict(scene='hero', variant=0, orbit_frame=start+i)
                    (folder/'manifest.json').write_text(json.dumps(data))
            with self.assertRaisesRegex(ValueError, 'ambiguous'):
                reference_index(root)
            refs = reference_index(root, by_sequence=True)
            self.assertEqual(len(refs), 12)
            self.assertEqual(refs['hero', 0, 4, 0], root/'a'/'004')
            self.assertEqual(refs['hero', 0, 4, 4], root/'b'/'000')
