"""Unit tests for score.py: one per metric, on synthetic transcripts, levels and documents.

    python3 -m unittest discover -s apps/native/tools/editing-eval
"""
import hashlib
import json
import struct
import tempfile
import unittest
from pathlib import Path

import score

# A clip of three sentences, 20 s long:
#   0 um | 1 hello 2 there 3 friends. | 4 so 5 i 6 so 7 i 8 started 9 again. | 10 bye 11 now.
# "so i" (4-5) is a restart said again at 6; 0 is a filler; a 1.6 s pause sits between 3 and 4.
WORDS = [
    ("um", 0.5, 0.8), ("hello", 1.0, 1.4), ("there", 1.45, 1.8), ("friends", 1.85, 2.4),
    ("so", 4.0, 4.2), ("i", 4.25, 4.35), ("so", 5.0, 5.2), ("i", 5.25, 5.35), ("started", 5.4, 5.9), ("again", 5.95, 6.5),
    ("bye", 8.0, 8.3), ("now", 8.35, 8.7),
]
DURATION = 20.0


def reference():
    return score.Reference.build({
        "media": {"name": "clip.mov", "duration": DURATION},
        "words": [{"text": t, "start": s, "end": e} for t, s, e in WORDS],
        "sentenceEnds": [3, 9, 11],
        "marks": [{"kind": "filler", "from": 0}, {"kind": "restart", "from": 4, "to": 5}],
    })


def audio():
    """-60 dB room, -20 dB inside every word (10 ms frames)."""
    levels = [-60.0] * int(DURATION * 100)
    for _, s, e in WORDS:
        for i in range(int(round(s * 100)), int(round(e * 100))):
            levels[i] = -20.0
    return score.Audio(levels)


def doc(keep, comp_extra=None, layers_extra=()):
    """A document playing the source ranges `keep` end to end."""
    layers, t = [], 0.0
    for i, (a, b) in enumerate(keep):
        layers.append({"id": f"L{i}", "type": "video", "from": t, "dur": b - a, "on": True,
                       "d": {"asset": "A", "trim": {"v": a, "kf": [], "expr": None}, "speed": 1, "embeddedAudio": True}})
        t += b - a
    comp = {"name": "Main", "w": 1080, "h": 1920, "dur": t, "layers": list(layers_extra) + layers, **(comp_extra or {})}
    return {"assets": {"A": {"name": "clip.mov", "dur": DURATION}}, "comps": {"C": comp}}


def run(document, with_audio=True, scope=None):
    with tempfile.TemporaryDirectory() as d:
        p = Path(d) / "p.json"
        p.write_text(json.dumps(document))
        return score.score(p, reference(), audio() if with_audio else None, scope=scope)["comps"][0]


EVERYTHING = [(0.0, DURATION)]
CLEAN = [(0.95, 2.5), (4.9, 4.95), (4.95, 6.6), (7.9, 8.8)]  # filler, restart and pauses gone


class Restarts(unittest.TestCase):
    def test_left_in_when_played(self):
        self.assertEqual(run(doc(EVERYTHING))["restartsLeft"], 1)

    def test_gone_when_cut(self):
        c = run(doc([(0.95, 2.5), (4.9, 6.6)]))
        self.assertEqual(c["restartsLeft"], 0)
        self.assertEqual(c["repeatFlags"], [])

    def test_gone_when_the_second_copy_is_cut(self):
        # "so i so i started": keeping the first "so i" and cutting the second plays it once.
        c = run(doc([(0.95, 2.5), (3.9, 4.4), (5.38, 6.6)]))
        self.assertEqual(c["restartsLeft"], 0)
        self.assertEqual(c["repeatFlags"], [])

    def test_gone_when_the_abandoned_delivery_before_the_mark_is_cut(self):
        # "like i actually [pause] i read now", marked on the second "i": cutting "i actually" whole plays one delivery.
        words = [("like", 1.0, 1.3), ("i", 1.4, 1.5), ("actually", 1.6, 2.0), ("i", 3.0, 3.1), ("read", 3.2, 3.5), ("now", 3.55, 3.9)]
        ref = score.Reference.build({"media": {"name": "clip.mov", "duration": DURATION},
                                     "words": [{"text": t, "start": a, "end": b} for t, a, b in words],
                                     "sentenceEnds": [5], "marks": [{"kind": "restart", "from": 3}]})
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "p.json"
            for keep, left in (([(0.9, 1.35), (2.9, 4.0)], 0), ([(0.9, 4.0)], 1), ([(0.9, 1.35), (1.55, 2.05), (2.9, 4.0)], 1)):
                p.write_text(json.dumps(doc(keep)))
                self.assertEqual(score.score(p, ref, None)["comps"][0]["restartsLeft"], left, keep)

    def test_repeat_flag_reads_the_edit(self):
        self.assertEqual(run(doc(EVERYTHING))["repeatFlags"][0]["text"], "so i so i")


class Fillers(unittest.TestCase):
    def test_recall(self):
        self.assertEqual(run(doc(EVERYTHING))["fillers"]["recall"], 0.0)
        self.assertEqual(run(doc(CLEAN))["fillers"]["recall"], 1.0)


class EdgeInWord(unittest.TestCase):
    def test_edge_through_a_sounding_word(self):
        c = run(doc([(0.95, 1.6), (4.9, 6.6)]))  # out-edge at 1.6, inside "there"
        self.assertEqual(c["edgeInWord"], 1)
        self.assertEqual(c["detail"]["edgeInWord"][0]["word"], "there")

    def test_edges_in_silence_are_clean(self):
        self.assertEqual(run(doc(CLEAN))["edgeInWord"], 0)

    def test_word_onset_is_not_a_clip(self):
        # An in-edge 10 ms before a word: sound on one side only.
        self.assertEqual(run(doc([(0.99, 2.5)]))["edgeInWord"], 0)

    def test_transcript_rule_without_audio(self):
        self.assertEqual(run(doc([(0.95, 1.6), (4.9, 6.6)]), with_audio=False)["edgeInWord"], 1)


class DeadAir(unittest.TestCase):
    def test_kept_pause_over_a_second(self):
        c = run(doc([(0.95, 6.6)]))  # 1.6 s pause between "friends" and "so"
        self.assertEqual(c["deadAirOver1s"], 1)
        self.assertAlmostEqual(c["detail"]["deadAir"][0]["seconds"], 1.6, places=2)

    def test_head_silence_counts(self):
        self.assertEqual(run(doc([(5.8, 6.6), (6.6, 8.8)]))["deadAirOver1s"], 1)

    def test_tight_edit_has_none(self):
        self.assertEqual(run(doc(CLEAN))["deadAirOver1s"], 0)


class ProgrammeSound(unittest.TestCase):
    """Wordless stretches read from the clip's samples (w251): steady noise, a steady hum and silence are dead air; a
    music bed (chords changing every 0.5 s over the noise) is programme sound the edit keeps, not dead air."""

    DUR = 14.0
    WORDS = [("one", 0.5, 1.5), ("two", 3.5, 4.5), ("three", 6.5, 7.5), ("four", 9.5, 10.5), ("five", 12.5, 13.3)]
    NOISE, MUSIC, SILENCE, HUM = (1.5, 3.5), (4.5, 6.5), (7.5, 9.5), (10.5, 12.5)
    CHORDS = [(262, 330, 392), (349, 440, 523), (392, 494, 587), (440, 523, 659)]
    _cache = {}

    @classmethod
    def clip(cls):
        if "audio" not in cls._cache:
            import math, random
            rate, rnd = 16000, random.Random(11)
            x = []
            for k in range(int(rate * cls.DUR)):
                t = k / rate
                inside = lambda span: span[0] <= t < span[1]
                if inside(cls.SILENCE):
                    x.append(0)
                    continue
                v = 400 * (rnd.random() * 2 - 1)  # room noise
                if any(a <= t < b for _, a, b in cls.WORDS):  # a voice: 140 Hz and its harmonics
                    v += sum(2500 / h * math.sin(2 * math.pi * 140 * h * t) for h in range(1, 6))
                elif inside(cls.MUSIC):
                    chord = cls.CHORDS[int((t - cls.MUSIC[0]) / 0.5) % len(cls.CHORDS)]
                    v += sum(1200 * math.sin(2 * math.pi * f * t) for f in chord)
                elif inside(cls.HUM):  # a steady hum: fixed harmonics of 240 Hz
                    v += sum(800 * math.sin(2 * math.pi * 240 * h * t) for h in (1, 2, 3))
                x.append(int(v))
            cls._cache["audio"] = score.Audio.from_samples(x, rate)
        return cls._cache["audio"]

    def score_it(self, audio):
        ref = score.Reference.build({"media": {"name": "clip.mov", "duration": self.DUR},
                                     "words": [{"text": w, "start": a, "end": b} for w, a, b in self.WORDS],
                                     "sentenceEnds": [len(self.WORDS) - 1], "marks": []})
        d = doc([(0.0, self.DUR)])
        d["assets"]["A"]["dur"] = self.DUR
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "p.json"
            p.write_text(json.dumps(d))
            return score.score(p, ref, audio)["comps"][0]

    def gaps(self, rows):
        """Which wordless stretch of the clip each row is (by its middle)."""
        names = {"noise": self.NOISE, "music": self.MUSIC, "silence": self.SILENCE, "hum": self.HUM}
        mid = lambda r: r["timeline"] + r["seconds"] / 2
        return sorted(n for r in rows for n, (a, b) in names.items() if a <= mid(r) < b)

    def test_music_is_kept_programme_and_noise_hum_silence_are_dead_air(self):
        c = self.score_it(self.clip())
        self.assertEqual(self.gaps(c["detail"]["deadAirRaw"]), ["hum", "music", "noise", "silence"])
        self.assertEqual(self.gaps(c["detail"]["programmeKept"]), ["music"])
        self.assertEqual(self.gaps(c["detail"]["deadAir"]), ["hum", "noise", "silence"])
        self.assertEqual(c["deadAirOver1s"], 3)
        kept = c["detail"]["programmeKept"][0]
        self.assertGreaterEqual(kept["share"], 0.8)
        self.assertIn("music", kept["why"])
        for d in c["detail"]["deadAir"]:
            self.assertLess(d["programmeShare"], 0.2)

    def test_levels_alone_keep_the_old_rule(self):
        c = self.score_it(score.Audio(self.clip().levels))
        self.assertEqual(c["deadAirOver1s"], 4)
        self.assertEqual(c["detail"]["programmeKept"], [])


class BrokenSentences(unittest.TestCase):
    def test_piece_without_its_end(self):
        c = run(doc([(0.95, 1.9), (4.9, 6.6)]))  # "hello there" without "friends"
        self.assertEqual(c["brokenSentences"], 1)
        self.assertEqual(c["detail"]["broken"][0]["playing"], "hello there")

    def test_missing_start_is_counted_apart(self):
        c = run(doc([(1.42, 2.5), (4.9, 6.6)]))
        self.assertEqual((c["brokenSentences"], c["missingStart"]), (0, 1))

    def test_marked_words_do_not_break_a_sentence(self):
        self.assertEqual(run(doc(CLEAN))["brokenSentences"], 0)


class Pacing(unittest.TestCase):
    def test_join_gaps_inside_and_between(self):
        c = run(doc(CLEAN))
        # "friends ‖ so" crosses sentences; "again ‖ bye" too.
        self.assertEqual(c["pacing"]["between"]["n"], 2)
        self.assertAlmostEqual(c["pacing"]["between"]["median"], 0.2, places=2)

    def test_untouched_short_gaps_are_not_pauses(self):
        self.assertEqual(run(doc([(0.95, 2.5)]))["pacing"]["inside"]["n"], 0)

    def test_gaps_are_measured_from_the_voice(self):
        # w246: the reference starts "bye" at 8.00, but its voice starts at 7.80 (a short closure at 7.90 stops the
        # word-edge refinement at 7.93). The join "friends ‖ bye" plays 0.10 s of air after "friends" and 0.05 s before
        # the voice: 0.15 s heard, where the words' times say 0.28 s.
        a = audio()
        for i in range(780, 800):
            a.levels[i] = -20.0
        for i in range(790, 793):
            a.levels[i] = -60.0
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "p.json"
            p.write_text(json.dumps(doc([(0.95, 2.5), (7.75, 8.8)])))
            c = score.score(p, reference(), a)["comps"][0]
        self.assertEqual(c["pacing"]["by"], "sound")
        self.assertAlmostEqual(c["pacing"]["between"]["median"], 0.15, places=2)


class DoubledAtJoin(unittest.TestCase):
    def test_not_across_a_sentence_end(self):
        # "the right people. Because like I said, people will": cutting the aside leaves "people. People will", the
        # speaker's figure across a sentence end (w233), not a restart. Without the sentence end it is doubled.
        words = [("right", 1.0, 1.3), ("people.", 1.35, 1.7), ("because", 2.0, 2.3), ("people", 2.5, 2.8), ("will", 2.85, 3.0)]
        for ends, doubled in (([1, 4], 0), ([4], 1)):
            ref = score.Reference.build({"media": {"name": "clip.mov", "duration": DURATION},
                                         "words": [{"text": t, "start": a, "end": b} for t, a, b in words],
                                         "sentenceEnds": ends, "marks": []})
            with tempfile.TemporaryDirectory() as d:
                p = Path(d) / "p.json"
                p.write_text(json.dumps(doc([(0.9, 1.8), (2.4, 3.1)])))
                c = score.score(p, ref, None)["comps"][0]
                self.assertEqual((c["doubledAtJoin"], len(c["repeatFlags"])), (doubled, doubled))

    def test_same_word_either_side(self):
        c = run(doc([(3.9, 4.4), (4.9, 6.6)]))  # "so i ‖ so i started": "i" then "so"
        self.assertEqual(c["doubledAtJoin"], 0)
        c = run(doc([(3.9, 4.22), (4.9, 6.6)]))  # "so ‖ so i started"
        self.assertEqual(c["doubledAtJoin"], 1)


class Captions(unittest.TestCase):
    def captions(self, cues, style):
        return {"id": "K", "type": "captions", "from": 0, "dur": 10, "on": True, "d": {"cues": cues, "style": style}}

    def test_sync_ghosts_and_safe_zone(self):
        # CLEAN plays: hello 0.05, there .5, friends .9 | so 1.65 i 1.9 started 2.05 again 2.6 | bye 3.35 now 3.7
        cues = [{"start": 0.0, "end": 1.5, "text": "hello there friends"},
                {"start": 1.9, "end": 3.0, "text": "so i started again um"},  # 0.25 s late, "um" never plays
                {"start": 3.1, "end": 4.0, "text": "bye now"}]
        good = {"placement": "middle", "size": 80, "maxWidth": 76, "safeMargin": 8, "maxLines": 2}
        c = run(doc(CLEAN, layers_extra=[self.captions(cues, good)]))["captions"]
        self.assertEqual(c["cues"], 3)
        self.assertEqual(c["ghostWords"], 1)
        self.assertAlmostEqual(c["syncErrorMax"], 0.25, places=2)
        self.assertEqual(c["safeZoneViolations"], 0)
        low = {**good, "placement": "bottom", "safeMargin": 2}
        c = run(doc(CLEAN, layers_extra=[self.captions(cues, low)]))["captions"]
        self.assertEqual(c["safeZoneViolations"], 3)

    def test_no_captions_layer(self):
        self.assertIsNone(run(doc(CLEAN))["captions"])


class CutsAndTime(unittest.TestCase):
    def test_counts(self):
        c = run(doc(CLEAN))
        self.assertEqual(c["pieces"], 4)
        self.assertEqual(c["cuts"], 2)  # 4.9-4.95-6.6 is one source-continuous piece pair
        self.assertAlmostEqual(c["secondsRemoved"], DURATION - 4.15, places=2)
        self.assertAlmostEqual(c["shortestPiece"], 0.05, places=3)

    def test_span_scope_for_reels(self):
        c = run(doc([(4.9, 6.6)]), scope="span")
        self.assertEqual(c["scope"], [4.9, 6.6])
        self.assertEqual(c["fillers"]["total"], 0)  # the filler lies outside this reel


class Selection(unittest.TestCase):
    def test_scope_and_cuts_outside_it(self):
        # Tighten "here" = 3.5-9 s: part of the pause before "so" is cut (inside); cutting the filler at 0.5 s is outside.
        c = run(doc([(0.0, 3.6), (3.9, 8.8)]), scope="3.5:9")
        self.assertEqual((c["scope"], c["cutsOutsideScope"]), ([3.5, 9.0], 0))
        self.assertEqual(c["fillers"]["total"], 0)
        c = run(doc([(0.95, 3.6), (3.9, 8.8)]), scope="3.5:9")
        self.assertEqual(c["cutsOutsideScope"], 0)  # a trimmed head is not a join
        c = run(doc([(0.0, 0.45), (0.85, 3.6), (3.9, 8.8)]), scope="3.5:9")
        self.assertEqual(c["cutsOutsideScope"], 1)


class RunLog(unittest.TestCase):
    def test_failed_calls_and_wall_time(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "calls.jsonl"
            p.write_text("\n".join(json.dumps(r) for r in [
                {"ts": 100.0, "secs": 2.0, "tool": "run_script", "error": False},
                {"ts": 103.0, "secs": 1.0, "tool": "run_script", "error": True, "result": "Line 2: nope"},
                {"ts": 110.0, "secs": 5.0, "tool": "save_project", "error": False}]))
            r = score.run_log_metrics(p, None)
        self.assertEqual((r["calls"], r["failedCalls"], r["scriptCalls"], r["wallSeconds"]), (3, 1, 2, 15.0))


class Documents(unittest.TestCase):
    def test_pmv4_container(self):
        body = json.dumps(doc(CLEAN)).encode()
        head = b"PMV4\n"
        index = json.dumps({"document": {"offset": len(head), "length": len(body), "sha256": hashlib.sha256(body).hexdigest()}}).encode()
        at = len(head) + len(body)
        footer = b"PMV4END\n" + struct.pack("<d", float(at)) + struct.pack("<I", len(index)) + b"\0" * 12 + hashlib.sha256(index).digest()
        self.assertEqual(score.read_pmv(head + body + index + footer)["comps"]["C"]["name"], "Main")

    def test_checkpoint_and_journal(self):
        with tempfile.TemporaryDirectory() as d:
            cp = Path(d) / "checkpoint-00000001.json"
            cp.write_text(json.dumps({"base": "x", "format": "powermove-kernel-checkpoint", "revision": 5}) + "\n" + json.dumps(doc(EVERYTHING)) + "\n")
            (Path(d) / "journal-00000001.log").write_text("\n".join([
                "h0 " + json.dumps({"t": "head", "revision": 5}),
                "h1 " + json.dumps({"t": "rev", "b": 5, "r": 6, "ops": [{"exists": True, "path": ["comps", "C", "name"], "value": "Cut"}]}),
                "h2 " + json.dumps({"t": "rev", "b": 6, "r": 7, "ops": [{"exists": False, "path": ["comps", "C", "layers", 0]}]}),
            ]))
            d2 = score.load_document(cp)
        self.assertEqual(d2["comps"]["C"]["name"], "Cut")
        self.assertEqual(d2["comps"]["C"]["layers"], [])

    def test_untouched_source_is_not_an_edit(self):
        d = doc(EVERYTHING)
        d["comps"]["R"] = doc(CLEAN)["comps"]["C"] | {"name": "Reel 1"}
        with tempfile.TemporaryDirectory() as t:
            p = Path(t) / "p.json"
            p.write_text(json.dumps(d))
            r = score.score(p, reference(), audio())
        self.assertEqual([c["name"] for c in r["comps"]], ["Reel 1"])


class Scoreboard(unittest.TestCase):
    def test_row_and_header(self):
        with tempfile.TemporaryDirectory() as t:
            p = Path(t) / "doc.json"
            p.write_text(json.dumps(doc(CLEAN)))
            r = score.score(p, reference(), audio())
            r["run"] = score.run_log_metrics(None, 42.0)
            r["watchable"] = score.watchable(r["totals"])
            board = Path(t) / "board.md"
            score.append_scoreboard(board, score.scoreboard_row(r, "ceiling", "script", "Clean this up", "abc123"))
            score.append_scoreboard(board, score.scoreboard_row(r, "again", "script", "Clean this up", "abc123"))
            lines = board.read_text().splitlines()
        self.assertEqual(sum(l.startswith("| when") for l in lines), 1)
        self.assertEqual(len([l for l in lines if l.startswith("| 20")]), 2)
        self.assertIn("| yes |", lines[-1])



class PhoneBoundary(unittest.TestCase):
    """A filler that runs straight into the next word's "s" (no quiet between): an in edge on that boundary leaves the
    word whole (w231, "uh sometimes" on IMG_6254); an edge inside the "s" still clips it."""

    @staticmethod
    def setup(keep, with_samples=True):
        import math, random
        rate, dur = 16000, 4.0
        rnd = random.Random(7)
        x = [0.0] * int(rate * dur)
        for k in range(len(x)):
            t = k / rate
            if 0.2 <= t < 0.5 or 1.0 <= t < 1.31 or 1.4 <= t < 1.8:  # voiced: "so", "uh", the vowel of "sometimes"
                x[k] = 3000 * math.sin(2 * math.pi * 150 * t)
            elif 1.31 <= t < 1.4:  # the "s"
                x[k] = 1500 * (rnd.random() * 2 - 1)
            else:
                x[k] = 3 * (rnd.random() * 2 - 1)
        samples = [int(v) for v in x]
        audio = score.Audio.from_samples(samples, rate)
        if not with_samples:
            audio = score.Audio(audio.levels)
        ref = score.Reference.build({
            "media": {"name": "clip.mov", "duration": dur},
            "words": [{"text": "so", "start": 0.2, "end": 0.5}, {"text": "uh", "start": 1.0, "end": 1.28},
                      {"text": "sometimes", "start": 1.32, "end": 1.8}],
            "sentenceEnds": [2], "marks": [{"kind": "filler", "from": 1}],
        })
        d = doc(keep)
        d["assets"]["A"]["dur"] = dur
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "p.json"
            p.write_text(json.dumps(d))
            return score.score(p, ref, audio)["comps"][0]

    def test_edge_on_the_boundary_is_clean(self):
        c = self.setup([(0.0, 0.7), (1.30, 3.0)])
        self.assertEqual(c["edgeInWord"], 0)
        self.assertEqual(len(c["edgeDetail"]["atPhoneBoundary"]), 1)

    def test_edge_inside_the_s_is_clipped(self):
        c = self.setup([(0.0, 0.7), (1.345, 3.0)])
        self.assertEqual(c["edgeInWord"], 1)
        self.assertEqual(c["detail"]["edgeInWord"][0]["word"], "sometimes")

    def test_levels_alone_keep_the_old_rule(self):
        self.assertEqual(self.setup([(0.0, 0.7), (1.30, 3.0)], with_samples=False)["edgeInWord"], 1)

if __name__ == "__main__":
    unittest.main()


def frames_doc(jump_at=None):
    """A face in the middle of a flat grey picture; from `jump_at` (source s) it sits 0.2 of its width to the right."""
    rows = []
    for k in range(int(DURATION * 30)):
        t = k / 30
        dx = 0.02 if jump_at is not None and t >= jump_at else 0.0
        rows.append([t, [[0.4 + dx, 0.3, 0.5 + dx, 0.4]], [120] * 576])
    return score.Frames({"fps": 30, "frames": rows})


class Natural(unittest.TestCase):
    def natural(self, document, frames):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "p.json"
            p.write_text(json.dumps(document))
            return score.score(p, reference(), audio(), frames=frames)["comps"][0]["natural"]

    def test_a_face_that_jumps_across_a_join_is_a_visible_jump_cut(self):
        keep = [(0.9, 2.6), (4.9, 6.7), (7.9, 8.9)]  # cuts at 2.6→4.9 and 6.7→7.9
        n = self.natural(doc(keep), frames_doc(jump_at=4.0))
        self.assertEqual((n["jumpCuts"], n["jumpCutsVisible"]), (1, 1))
        self.assertGreater(n["joins"][0]["faceJump"], 0.15)
        self.assertFalse(n["joins"][1]["jump"])  # the same picture either side: invisible

    def test_a_new_framing_or_a_dissolve_hides_it(self):
        keep = [(0.9, 2.6), (4.9, 6.7), (7.9, 8.9)]
        d = doc(keep)
        d["comps"]["C"]["layers"][1]["p"] = {"scale.x": {"v": 112}, "scale.y": {"v": 112}}
        n = self.natural(d, frames_doc(jump_at=4.0))
        self.assertEqual((n["jumpCuts"], n["jumpCutsVisible"], n["hidden"]["framing"]), (1, 0, 1))
        d = doc(keep)
        d["comps"]["C"]["layers"][0]["transitionOut"] = {"type": "crossfade", "dur": 0.1, "paired": "L1"}
        n = self.natural(d, frames_doc(jump_at=4.0))
        self.assertEqual((n["jumpCutsVisible"], n["hidden"]["dissolve"]), (0, 1))

    def test_a_punch_in_starts_a_new_shot_and_short_shots_are_counted(self):
        keep = [(0.9, 2.6), (4.9, 5.4), (7.9, 8.9)]
        d = doc(keep)
        d["comps"]["C"]["layers"][1]["p"] = {"scale.x": {"v": 112}, "scale.y": {"v": 112}}
        n = self.natural(d, frames_doc())
        self.assertAlmostEqual(n["shortestShot"], 0.5, places=2)
        self.assertEqual(n["shotsUnder1s"], 1)

    def test_rhythm_compares_the_edits_pauses_with_the_speakers(self):
        n = self.natural(doc([(0.9, 2.6), (4.9, 6.7), (7.9, 8.9)]), None)
        self.assertIsNone(n["jumpCutsVisible"])  # no picture track: unmeasured
        r = n["rhythm"]
        self.assertEqual(r["atJoins"]["n"], 2)
        self.assertIn("variety", r)

    def test_picture_jump_finds_a_slide(self):
        a = [((x * 37 + y * 11) % 200) for y in range(24) for x in range(24)]
        b = [a[y * 24 + max(0, x - 2)] for y in range(24) for x in range(24)]  # slid 2 px right
        shift, change = score.picture_jump(a, b)
        self.assertAlmostEqual(shift, 2 / 24, places=3)
        self.assertEqual(score.picture_jump(a, a), (0.0, 0.0))

    def test_a_voice_step_is_measured_as_the_mix_plays_it(self):
        """w241: clip gain (static or keyed) counts in the level step at a join."""
        a = audio()
        for i in range(0, 300):  # the voice before the cut trails off: 10 dB under the voice after it
            if a.levels[i] > -30:
                a.levels[i] = -30.0
        keep = [(0.9, 2.5), (4.95, 6.7)]
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "p.json"
            p.write_text(json.dumps(doc(keep)))
            n = score.score(p, reference(), a)["comps"][0]["natural"]
            self.assertEqual(n["soundSteps"]["level"], 1, n["joins"])
            evened = doc(keep)
            layers = evened["comps"]["C"]["layers"]
            layers[0]["d"]["audioGain"] = {"v": 1, "kf": [{"t": 0.1, "v": 1}, {"t": 0.6, "v": 1.6}], "expr": None}
            layers[1]["d"]["audioGain"] = 0.6
            p.write_text(json.dumps(evened))
            n = score.score(p, reference(), a)["comps"][0]["natural"]
            self.assertEqual(n["soundSteps"]["level"], 0, n["joins"])

    def test_a_step_in_the_air_at_a_join_is_a_sound_step(self):
        a = audio()
        for i in range(450, 700):  # louder room tone on the far side of the cut (4.5–7.0 s, between the words)
            if a.levels[i] < -30:
                a.levels[i] = -40.0
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "p.json"
            p.write_text(json.dumps(doc([(0.9, 2.5), (4.95, 6.7)])))
            n = score.score(p, reference(), a)["comps"][0]["natural"]
        self.assertEqual(n["soundSteps"]["room"], 1, n["joins"])


class CaptionsInFile(unittest.TestCase):
    """w243: captions are measured from the rendered file. The reader (captionread.swift) is replaced by what it would
    read: a file that shows the cues, and one with none."""

    comp = {"fps": 30, "layers": [{"type": "captions", "from": 0, "d": {"cues": [
        {"start": 0.1, "end": 1.0, "text": "I got rich", "words": [
            {"text": "I", "start": 0.1}, {"text": "got", "start": 0.3}, {"text": "rich", "start": 0.6}]},
        {"start": 1.0, "end": 2.0, "text": "asking people"}]}}]}

    def read(self, shows):
        def fake(path, times):
            frames = []
            for t in times:
                text = shows(t)
                frames.append([t, [[text, 0.2, 0.55, 0.8, 0.6, 1.0]] if text else []])
            return {"w": 1080, "h": 1920, "duration": 2.0, "frames": frames}
        return fake

    def measure(self, shows):
        real = score.read_video
        score.read_video = self.read(shows)
        try:
            return score.captions_in_file(self.comp, Path("reel.mp4"))
        finally:
            score.read_video = real

    def test_a_file_showing_the_cues_counts_them_and_says_when_each_first_shows(self):
        # The first cue shows from 0.2 s, read with 1 for I as a reader does.
        r = self.measure(lambda t: "1 GOT RICH" if 0.2 <= t < 1.0 else "ASKING PEOPLE" if t >= 1.0 else "")
        self.assertEqual((r["cues"], r["seen"], r["present"]), (2, 2, 1.0))
        self.assertAlmostEqual(r["appear"][0], 0.2, places=2)
        self.assertAlmostEqual(r["appear"][1], 1.0, places=2)

    def test_a_bare_file_shows_none(self):
        r = self.measure(lambda t: "")
        self.assertEqual((r["seen"], r["present"], r["appear"]), (0, 0.0, {}))
        self.assertEqual([m["text"] for m in r["missing"]], ["I got rich", "asking people"])
        self.assertIn("captions-missing-in-file", score.watchable({**{k: 0 for k in (
            "restartsLeft", "offscriptLeft", "edgeInWord", "deadAirOver1s", "brokenSentences", "doubledAtJoin",
            "safeZoneViolations", "cutsOutsideScope")}, "fillerRecall": None,
            "captionsInFile": {"files": 1, "cues": 2, "seen": 0, "present": 0.0}})["failing"])
