"""End-to-end synthetic pipeline tests for score.py using generated WAV + JSON.

    python3 -m unittest discover -s apps/native/tools/editing-eval
"""
import json
import math
import random
import subprocess
import sys
import tempfile
import unittest
import wave
from pathlib import Path

EVAL_DIR = Path(__file__).resolve().parent
SCORE_PY = EVAL_DIR / "score.py"

SAMPLE_RATE = 16_000
DURATION = 12.0

# Word schedule (source seconds):
#   0: um (filler)
#   1..2: hello world.
#   [1.30 s dead air: 2.00..3.30]
#   3..4: we need (abandoned restart; gap before "need" lets a cut test doubled "we")
#   5..8: we need clean edits.
#   [1.25 s dead air: 5.85..7.10]
#   9..10: stay sharp.
WORDS = [
    ("um", 0.30, 0.65),
    ("hello", 1.00, 1.45),
    ("world.", 1.55, 2.00),
    ("we", 3.30, 3.55),
    ("need", 3.75, 4.05),
    ("we", 4.30, 4.55),
    ("need", 4.60, 4.95),
    ("clean", 5.00, 5.35),
    ("edits.", 5.40, 5.85),
    ("stay", 7.10, 7.45),
    ("sharp.", 7.50, 7.95),
]


def write_synthetic_wav(path: Path) -> None:
    """Write a 16 kHz mono 16-bit WAV with speech bursts and quiet room noise."""
    rng = random.Random(42)
    total_samples = int(SAMPLE_RATE * DURATION)
    frames = bytearray()
    for i in range(total_samples):
        t = i / SAMPLE_RATE
        # Subtle -65 dBFS room floor so audio isn't digital zero.
        sample = rng.randint(-18, 18)
        if any(start <= t < end for _, start, end in WORDS):
            # Speech-like harmonic burst around -18 dBFS.
            voice = sum(
                (3600.0 / h) * math.sin(2.0 * math.pi * 165.0 * h * t)
                for h in range(1, 5)
            )
            sample += int(voice)
        sample = max(-32767, min(32767, sample))
        frames.extend(sample.to_bytes(2, "little", signed=True))

    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(SAMPLE_RATE)
        wf.writeframes(bytes(frames))


def build_reference() -> dict:
    return {
        "media": {"name": "synthetic.wav", "duration": DURATION},
        "words": [{"text": w, "start": s, "end": e} for w, s, e in WORDS],
        "sentenceEnds": [2, 8, 10],
        "marks": [
            {"kind": "filler", "from": 0, "to": 0},
            {"kind": "restart", "from": 3, "to": 4},
        ],
    }


def build_project(keep_ranges: list[tuple[float, float]]) -> dict:
    layers = []
    tl = 0.0
    for idx, (src_in, src_out) in enumerate(keep_ranges):
        dur = src_out - src_in
        layers.append(
            {
                "id": f"clip_{idx}",
                "type": "video",
                "from": tl,
                "dur": dur,
                "on": True,
                "d": {
                    "asset": "A",
                    "trim": {"v": src_in, "kf": [], "expr": None},
                    "speed": 1,
                    "embeddedAudio": True,
                },
            }
        )
        tl += dur
    return {
        "assets": {"A": {"name": "synthetic.wav", "dur": DURATION}},
        "comps": {
            "C_MAIN": {
                "name": "Main",
                "w": 1920,
                "h": 1080,
                "dur": tl,
                "layers": layers,
            }
        },
    }


class PipelineE2ETests(unittest.TestCase):
    def run_score_cli(
        self, tmp: Path, project_doc: dict, tag: str
    ) -> dict:
        wav_path = tmp / "synthetic.wav"
        if not wav_path.exists():
            write_synthetic_wav(wav_path)
        ref_path = tmp / "reference.json"
        if not ref_path.exists():
            ref_path.write_text(json.dumps(build_reference()))
        proj_path = tmp / f"project_{tag}.json"
        out_path = tmp / f"result_{tag}.json"
        proj_path.write_text(json.dumps(project_doc))

        proc = subprocess.run(
            [
                sys.executable,
                str(SCORE_PY),
                str(proj_path),
                "--reference",
                str(ref_path),
                "--audio",
                str(wav_path),
                "--no-video",
                "--out",
                str(out_path),
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertTrue(out_path.exists(), proc.stderr)
        return json.loads(out_path.read_text())

    def test_clean_edit_is_watchable_and_flawed_edit_fails_with_expected_flags(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)

            # Clean edit: filler, restart, and >1s pauses cut cleanly in room silence.
            clean_doc = build_project([(0.90, 2.08), (4.22, 5.93), (7.02, 8.05)])
            clean_res = self.run_score_cli(tmp, clean_doc, "clean")
            clean_totals = clean_res["totals"]

            self.assertTrue(clean_res["watchable"]["pass"], clean_res["watchable"])
            self.assertEqual(clean_totals["restartsLeft"], 0)
            self.assertEqual(clean_totals["edgeInWord"], 0)
            self.assertEqual(clean_totals["deadAirOver1s"], 0)
            self.assertEqual(clean_totals["doubledAtJoin"], 0)
            self.assertEqual(clean_totals["fillerRecall"], 1.0)

            # Flawed edit: leaves filler "um", >1s dead air, restart "we", and doubled "we" at join.
            flawed_doc = build_project([(0.20, 3.62), (4.22, 8.05)])
            flawed_res = self.run_score_cli(tmp, flawed_doc, "flawed")
            flawed_totals = flawed_res["totals"]
            failing = set(flawed_res["watchable"]["failing"])

            self.assertFalse(flawed_res["watchable"]["pass"])
            self.assertGreaterEqual(flawed_totals["restartsLeft"], 1)
            self.assertGreaterEqual(flawed_totals["deadAirOver1s"], 1)
            self.assertGreaterEqual(flawed_totals["doubledAtJoin"], 1)
            self.assertEqual(flawed_totals["fillerRecall"], 0.0)
            self.assertTrue(
                {"restarts", "dead-air", "doubled-at-join", "fillers"}.issubset(failing),
                f"unexpected failing flags: {failing}",
            )


if __name__ == "__main__":
    unittest.main()
