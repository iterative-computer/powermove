#!/usr/bin/env python3
"""Score an edited Powermove project against a reference transcript of its talking clip.

    score.py <project> --reference <ref.json> [--audio <media or mono s16le>] [--comp ID|NAME]... [--scope full|span]
             [--run-log calls.jsonl] [--wall SECONDS] [--label L --model M --prompt P --commit C] [--scoreboard FILE]
             [--out result.json]

<project> is a saved `.pmv` (plain JSON or PMV4), a document JSON, or a kernel checkpoint (`checkpoint-*.json`), which is
brought up to date with the journal beside it (`--journal` names another). Every figure is read from what the edit plays:
the reference words whose middle falls inside a piece of the clip on the composition, and the clip's own audio at each edge.

The reference (JSON, kept outside the repository) holds the clip's words in source seconds, where its sentences end, and
hand marks over word ranges: `filler` (um, uh), `restart` (an abandoned attempt said again), `offscript` (setup and
production talk), `soft` (optional trims, never scored). See README.md for the format.

Standard library only; audio is decoded with ffmpeg (`$PM_FFMPEG` or the one on PATH) unless a 16 kHz mono s16le file
is given. Prints the result JSON; with --scoreboard appends one row to that Markdown table.
"""
from __future__ import annotations

import argparse
import array
import cmath
import difflib
import hashlib
import json
import math
import os
import re
import shutil
import statistics
import struct
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path

# ── thresholds (the goal's definition of watchable) ──────────────────────────────────────────────────────────────────
DEAD_AIR = 1.0  # s without a played word
IN_WORD = 0.03  # an edge more than this inside a word's transcript span
EDGE_NEAR_WORD = 0.06  # an audio-sounding edge counts when a word is this close
EDGE_WINDOW = 0.015  # ±s of audio read at an edge
EDGE_SIDE = 0.025  # s of audio read on each side of an edge: sound on both sides means the cut chops a sound
SOUNDING_BELOW_SPEECH = 12  # dB under the clip's typical speech level that still counts as a sounding word
# A sounding edge at a phone boundary: sound runs on across the edge, but its character changes there (the brightness of
# the 15 ms either side differs by PHONE_CHANGE or more, e.g. a voiced "uh" running into the "s" of "sometimes", w231).
# The edge is no clipped word when it sits on the kept side of that boundary by no more than PHONE_LEAD (only a sliver of
# the cut word plays) and the word it drops toward is one the edit removes.
PHONE_CHANGE = 4.0
PHONE_SIDE = 0.015
PHONE_LEAD = 0.03
PHONE_ONSET = 0.015  # the boundary is within this of the kept word's transcript start (end)
JOIN_MEETS = 0.2  # pieces this close on the timeline make a join
FILLER_RECALL_GOAL = 0.9
PACE_INSIDE = (0.06, 0.14)  # about 0.10 s inside a sentence
PACE_BETWEEN = (0.12, 0.18)
PAUSE_FLOOR = 0.15  # a gap this long inside kept footage is a pause the pacing counts
RESTART_REPEAT_WINDOW = 3.0
SAFE_VERTICAL = (0.12, 0.75)  # share of the height a 9:16 caption block must stay within
SAFE_SIDE = 0.06
SAFE_HORIZONTAL = 0.10  # title-safe margin on landscape compositions
SCORED_KINDS = ("filler", "restart", "offscript")
# Natural, not just correct (w236): reported, not gating. Calibrated on rounds 6–8 (see README).
# Calibrated by eye on rounds 6–8 (lanes/w236/strips/cal-*.jpg): on the walking interview a face move of 0.06 of its
# width with a hand coming up reads as a jump; on the ceiling shot a 1 px slide of the light (4% of the frame) shows.
JUMP_FACE = 0.05  # a face moved by this share of its width (or changed size) across a join: the jump shows
JUMP_SHIFT = 1 / 24  # the picture slid by this share of the frame (1 px of a 24 px thumbnail)
JUMP_CHANGE = 0.02  # ... or its 8×8 luma grid changed by this much (0–1; the app's review uses the same 0.02)
FRAMING_CHANGE = 0.02  # scale (relative) or position (share of the frame) differing by this is a new framing
ROOM_STEP_DB = 6.0  # the air either side of a join (the 40 ms it abuts) differs by this
ROOM_AUDIBLE = 6.0  # ... and the louder side stands this far over the recording's floor
LEVEL_STEP_DB = 6.0  # the voice either side of a join (85th percentile within 1.5 s) differs by this
TONE_STEP_DB = 6.0  # the air's brightness either side differs by this
SHORT_SHOT = 1.0  # a shot (between visible picture changes) under this plays as a flash
# Programme sound (w251): a stretch with no word that holds music or other designed sound is not dead air (a title card's
# music, an intro bed, a sting); room tone, fan noise, hum and silence are. Read from the clip's audio in 64 ms frames
# (8 kHz, 32 ms hop) over PROG_BAND. A frame holds a tone when a spectral peak stands PROG_TONE_DB over the median of the
# bins around it and a peak sits at the same place (±2 bins) in the frames either side. Noise can't do that by chance: a
# noise bin is exponentially distributed, so 9 dB over the local median comes about once in 250 bins, and three frames in a
# row at one place about once in 10^4 frames. A tone held through PROG_STEADY of the stretch's quarter seconds is steady
# (hum, a fan's whine): music moves. A frame is programme when it holds PROG_TONES tones or more (a chord, a note with its
# harmonics; one lone tone is a beep or a carrier), not all of them steady, and its level is not under the clip's noise
# floor (PROG_LOUDER over the 10th percentile of its 10 ms levels, digital silence left out; the tones already stand
# PROG_TONE_DB over the sound around them, so this only keeps out near-silence). A stretch whose frames are PROG_SHARE
# programme or more is kept programme, not dead air. Measured on the held-out clips (w251): music stretches 0.64–0.98,
# everything else (room tone, fan noise, radio-link tones, silence) 0.24 or less.
PROG_BAND = (200.0, 4000.0)
PROG_TONE_DB = 9.0
PROG_STEADY = 0.8
PROG_TONES = 2
PROG_LOUDER = 0.0
PROG_SHARE = 0.5


# ── project documents ────────────────────────────────────────────────────────────────────────────────────────────────
def read_pmv(raw: bytes):
    body = raw[3:] if raw.startswith(b"\xef\xbb\xbf") else raw
    if not body.startswith(b"PMV4\n"):
        return json.loads(body)
    footer = raw[-64:]
    if footer[:8] != b"PMV4END\n":
        raise ValueError("PMV4 footer magic missing")
    index_at = int(struct.unpack("<d", footer[8:16])[0])
    index_len = struct.unpack("<I", footer[16:20])[0]
    index = raw[index_at:index_at + index_len]
    if hashlib.sha256(index).hexdigest() != footer[32:64].hex():
        raise ValueError("PMV4 index checksum mismatch")
    rec = json.loads(index)["document"]
    doc = raw[rec["offset"]:rec["offset"] + rec["length"]]
    if rec.get("sha256") and hashlib.sha256(doc).hexdigest() != rec["sha256"]:
        raise ValueError("PMV4 document checksum mismatch")
    return json.loads(doc)


def _set_path(doc, path, exists, value):
    node = doc
    for key in path[:-1]:
        if isinstance(node, list):
            node = node[int(key)]
        else:
            node = node.setdefault(key, {})
    last = path[-1]
    if isinstance(node, list):
        i = int(last)
        if exists:
            if i == len(node):
                node.append(value)
            else:
                node[i] = value
        elif i < len(node):
            node.pop(i)
    elif exists:
        node[last] = value
    else:
        node.pop(last, None)


def replay_journal(doc, revision, journal: Path):
    """Apply the journal's revisions after `revision` (lines `<hash> <json>`, `t: rev` with path ops)."""
    for line in journal.read_text().splitlines():
        _, _, body = line.partition(" ")
        if not body.strip():
            continue
        rec = json.loads(body)
        if rec.get("t") != "rev" or rec.get("b") != revision:
            continue
        for op in rec["ops"]:
            _set_path(doc, op["path"], op.get("exists", True), op.get("value"))
        revision = rec["r"]
    return doc, revision


def load_document(path: Path, journal: Path | None = None):
    raw = path.read_bytes()
    if raw.startswith(b'{"base"') and b"powermove-kernel-checkpoint" in raw[:4096]:
        head, _, rest = raw.partition(b"\n")
        header = json.loads(head)
        doc = json.loads(rest.split(b"\n", 1)[0])
        if journal is None:
            beside = path.with_name(path.name.replace("checkpoint-", "journal-").replace(".json", ".log"))
            journal = beside if beside.exists() else None
        if journal is not None:
            doc, _ = replay_journal(doc, header.get("revision"), journal)
        return doc
    return read_pmv(raw)


def val(x, default=None):
    """A property value: plain, or animatable `{v, kf, expr}` (its static value)."""
    if isinstance(x, dict) and "v" in x:
        return x["v"]
    return default if x is None else x


def compositions(doc) -> dict:
    """Every composition by id; a PMV4 document's root composition is `proj` (or the document itself)."""
    root = doc.get("proj") if isinstance(doc.get("proj"), dict) else doc
    comps = {}
    for source in (doc.get("comps"), root.get("comps") if root is not doc else None):
        if isinstance(source, dict):
            comps.update(source)
    if isinstance(root.get("layers"), list) and root.get("layers"):
        comps.setdefault(root.get("compId") or root.get("id") or "root", {**root, "name": root.get("compName") or root.get("name") or "Main"})
    return comps


def assets_of(doc) -> dict:
    root = doc.get("proj") if isinstance(doc.get("proj"), dict) else doc
    return {**(root.get("assets") or {}), **(doc.get("assets") or {})}


# ── reference ────────────────────────────────────────────────────────────────────────────────────────────────────────
@dataclass
class Word:
    i: int
    text: str
    start: float
    end: float
    sentence: int
    kind: str | None = None  # filler | restart | offscript | soft
    mark: int | None = None
    heard: tuple | None = None  # (start, end) refined by the audio, when there is audio

    @property
    def s(self):
        return self.heard[0] if self.heard else self.start

    @property
    def e(self):
        return self.heard[1] if self.heard else self.end

    @property
    def mid(self):
        return (self.start + self.end) / 2


def norm(t: str) -> str:
    return re.sub(r"[^a-z0-9']", "", t.lower().replace("’", "'"))


@dataclass
class Reference:
    media: dict
    words: list
    marks: list
    sentence_ends: list

    @staticmethod
    def load(path: Path) -> "Reference":
        d = json.loads(path.read_text())
        return Reference.build(d)

    @staticmethod
    def build(d) -> "Reference":
        ends = sorted(set(d.get("sentenceEnds") or []))
        words, s = [], 0
        for i, w in enumerate(d["words"]):
            words.append(Word(i, w["text"], float(w["start"]), float(w["end"]), s))
            if i in ends:
                s += 1
        marks = []
        for m_i, m in enumerate(d.get("marks") or []):
            lo, hi = m["from"], m.get("to", m["from"])
            marks.append({**m, "from": lo, "to": hi, "id": m_i})
            for w in words[lo:hi + 1]:
                # A narrower mark inside a wider one names its words (a filler inside a restart stays a filler).
                if w.kind is None or w.mark is None or (hi - lo) < (marks[w.mark]["to"] - marks[w.mark]["from"]):
                    w.kind, w.mark = m["kind"], m_i
        return Reference(d.get("media") or {}, words, marks, ends)


# ── audio ────────────────────────────────────────────────────────────────────────────────────────────────────────────
class Audio:
    """10 ms RMS levels in dBFS of the clip's first audio stream at 16 kHz mono, with its floor and speech level."""

    HOP = 0.01

    def __init__(self, levels: list, samples=None, rate=16000):
        self.levels = levels
        self.samples, self.rate = samples, rate
        srt = sorted(levels) or [-120.0]
        self.floor = srt[int(0.15 * (len(srt) - 1))]
        self.speech = srt[int(0.85 * (len(srt) - 1))]
        self.silent_below = self.floor + 8
        self.sounding_from = max(self.speech - SOUNDING_BELOW_SPEECH, self.floor + 12)

    @staticmethod
    def from_samples(samples, rate=16000):
        n = int(rate * Audio.HOP)
        out = []
        for i in range(0, len(samples) - n + 1, n):
            s = 0
            for x in samples[i:i + n]:
                s += x * x
            out.append(10 * math.log10(s / n / (32768.0 * 32768.0) + 1e-12))
        return Audio(out, samples, rate)

    @staticmethod
    def load(path: Path):
        if path.suffix in (".s16", ".pcm", ".raw"):
            data = path.read_bytes()
        else:
            ffmpeg = os.environ.get("PM_FFMPEG") or shutil.which("ffmpeg")
            if not ffmpeg:
                raise RuntimeError("no ffmpeg: set PM_FFMPEG or pass --audio <16 kHz mono s16le>")
            data = subprocess.run([ffmpeg, "-v", "error", "-i", str(path), "-map", "0:a:0", "-ac", "1", "-ar", "16000",
                                   "-f", "s16le", "-"], check=True, capture_output=True).stdout
        samples = array.array("h")
        samples.frombytes(data[: len(data) // 2 * 2])
        if sys.byteorder != "little":
            samples.byteswap()
        return Audio.from_samples(samples)

    def frame(self, t: float) -> int:
        return int(math.floor(t / self.HOP + 1e-6))

    def peak(self, t: float, half=EDGE_WINDOW) -> float:
        a = max(0, self.frame(t - half))
        b = min(len(self.levels), self.frame(t + half) + 1)
        return max(self.levels[a:b]) if b > a else -120.0

    def refine(self, words: list, reach=0.3):
        """Word bounds where the sound is: an end moves later (a start earlier) while the audio stays above near-silence,
        up to `reach` and never into the neighbouring word. Transcript ends often fall before a word's last sound."""
        quiet = self.silent_below + 4
        for k, w in enumerate(words):
            nxt = words[k + 1].start if k + 1 < len(words) else w.end + reach
            prv = words[k - 1].end if k else w.start - reach
            level = lambda t: self.levels[self.frame(t)] if 0 <= self.frame(t) < len(self.levels) else -120.0
            end = w.end
            while end + self.HOP <= min(w.end + reach, nxt) and level(end) >= quiet:  # the frame just after `end`
                end += self.HOP
            start = w.start
            while start - self.HOP >= max(w.start - reach, prv) and level(start - self.HOP) >= quiet:
                start -= self.HOP
            w.heard = (round(start, 3), round(end, 3))

    def quietest(self, a: float, b: float) -> float:
        i, j = self.frame(min(a, b)), self.frame(max(a, b))
        span = self.levels[max(0, i):max(0, j) + 1]
        return min(span) if span else -120.0

    def brightness(self, a: float, b: float) -> float | None:
        """Energy of the sample-to-sample difference over the energy of the sound, a to b: about 0.1 in a voiced vowel,
        1-3 in a fricative ("s", "f", "sh"). None without samples."""
        if self.samples is None:
            return None
        i, j = max(1, int(a * self.rate)), min(len(self.samples), int(b * self.rate))
        x = self.samples
        e = d = 0.0
        for k in range(i, j):
            e += x[k] * x[k]
            d += (x[k] - x[k - 1]) * (x[k] - x[k - 1])
        return d / e if e > 0 else None

    def phone_boundary(self, t: float, side: str) -> float | None:
        """Where the sound changes character near an edge at t, on the kept side (after t for an in edge, before it for an
        out edge, up to PHONE_LEAD; or within 5 ms on the cut side). None when there is no such change."""
        step = 0.0025
        lo, hi = (t - 0.005, t + PHONE_LEAD) if side == "in" else (t - PHONE_LEAD, t + 0.005)
        best = None
        b = lo
        while b <= hi + 1e-9:
            l, r = self.brightness(b - PHONE_SIDE, b), self.brightness(b, b + PHONE_SIDE)
            if l and r and max(l / r, r / l) >= PHONE_CHANGE and (best is None or abs(b - t) < abs(best - t)):
                best = b
            b += step
        return best

    def sounding(self, t: float) -> bool:
        """Sound continues across t: the quietest frame on each side (EDGE_SIDE) is still at speech level."""
        return min(self.quietest(t - EDGE_SIDE, t - 0.005), self.quietest(t + 0.005, t + EDGE_SIDE)) >= self.sounding_from

    # Programme sound (see PROG_*): tones per 32 ms step of source time, cached.
    PROG_N = 512  # 64 ms at 8 kHz
    PROG_HOP = 0.032

    @property
    def noise_floor(self) -> float:
        if not hasattr(self, "_noise_floor"):
            heard = sorted(v for v in self.levels if v > -90.0) or [-120.0]
            self._noise_floor = heard[int(0.1 * (len(heard) - 1))]
        return self._noise_floor

    def _peaks(self, k: int):
        """Spectral peaks (bin numbers) of the 64 ms frame starting at step k: PROG_TONE_DB over their neighbours' median."""
        cache = self.__dict__.setdefault("_peak_cache", {})
        if k in cache:
            return cache[k]
        n, dec = self.PROG_N, max(1, self.rate // 8000)
        i = int(round(k * self.PROG_HOP * self.rate))
        out = None
        if self.samples is not None and i >= 0 and i + n * dec <= len(self.samples):
            x, win = self.samples, _prog_tables()[0]
            frame = [sum(x[i + j * dec:i + (j + 1) * dec]) / dec * win[j] for j in range(n)]
            spec = _fft(frame)
            res = self.rate / dec / n
            lo, hi = int(PROG_BAND[0] / res), min(n // 2, int(PROG_BAND[1] / res))
            d = [10 * math.log10(abs(spec[b]) ** 2 + 1e-3) for b in range(lo, hi)]
            out = set()
            for b in range(1, len(d) - 1):
                if d[b] > d[b - 1] and d[b] >= d[b + 1]:
                    around = sorted(d[max(0, b - 10):b + 11])
                    if d[b] - around[len(around) // 2] >= PROG_TONE_DB:
                        out.add(b)
        cache[k] = out
        return out

    def tones(self, s: float):
        """Tones (bins) held at source second s: peaks with a peak at the same place in the frames either side.
        None where the audio has no samples there."""
        k = int(round(s / self.PROG_HOP))
        here, before, after = self._peaks(k), self._peaks(k - 1), self._peaks(k + 1)
        if here is None:
            return None
        near = lambda b, ps: ps is not None and any(j in ps for j in range(b - 2, b + 3))
        return {b for b in here if near(b, before) and near(b, after)}

    def level_at(self, s: float) -> float:
        """The level (dB) of the 64 ms from source second s."""
        a, b = max(0, self.frame(s)), min(len(self.levels), self.frame(s + 0.064))
        if b <= a:
            return -120.0
        return 10 * math.log10(sum(10 ** (v / 10) for v in self.levels[a:b]) / (b - a) + 1e-12)


def _prog_tables(n=Audio.PROG_N):
    global _PROG_TABLES
    if "_PROG_TABLES" not in globals():
        bits = n.bit_length() - 1
        _PROG_TABLES = ([0.5 - 0.5 * math.cos(2 * math.pi * j / n) for j in range(n)],
                        [cmath.exp(-2j * math.pi * j / n) for j in range(n // 2)],
                        [int(format(j, f"0{bits}b")[::-1], 2) for j in range(n)])
    return _PROG_TABLES


def _fft(x):
    """Radix-2 FFT of a real frame of Audio.PROG_N samples."""
    _, tw, rev = _prog_tables()
    n = len(x)
    a = [complex(x[r]) for r in rev]
    m = 2
    while m <= n:
        h, step = m // 2, n // m
        for s in range(0, n, m):
            for j in range(h):
                t = tw[j * step] * a[s + j + h]
                u = a[s + j]
                a[s + j], a[s + j + h] = u + t, u - t
        m *= 2
    return a


def programme_sound(pieces: list, a: float, b: float, audio: Audio):
    """How much of the timeline stretch a..b plays programme sound (music or other designed sound, see PROG_*), read from
    the source the pieces play there: {share, steadyTones, levelDb}. None without samples."""
    if audio.samples is None or b <= a:
        return None
    hop = Audio.PROG_HOP
    frames = []  # (timeline t, tones or None, loud)
    t = a
    while t < b - 1e-9:
        p = next((x for x in pieces if x.tl0 <= t < x.tl1), None)
        if p is None:
            frames.append((t, None, False))
        else:
            s = p.src0 + (t - p.tl0) * p.speed
            frames.append((t, audio.tones(s), audio.level_at(s) >= audio.noise_floor + PROG_LOUDER))
        t += hop
    # Steady tones: a place (±2 bins) holding a tone in PROG_STEADY of the stretch's quarter seconds.
    quarters = {}
    for t, ts, _ in frames:
        quarters.setdefault(int((t - a) / 0.25), set()).update(ts or ())
    nq = len(quarters)
    seen = sorted(set().union(*quarters.values())) if quarters else []
    steady = set()
    if nq >= 3:
        for bn in seen:
            held = sum(1 for q in quarters.values() if any(j in q for j in range(bn - 2, bn + 3)))
            if held >= PROG_STEADY * nq:
                steady.add(bn)
    moving = lambda ts: any(not any(j in steady for j in range(bn - 2, bn + 3)) for bn in ts)
    prog = [loud and len(ts or ()) >= PROG_TONES and moving(ts) for _, ts, loud in frames]
    heard = [audio.level_at(p.src0 + (t - p.tl0) * p.speed) for t, _, _ in frames
             for p in [next((x for x in pieces if x.tl0 <= t < x.tl1), None)] if p]
    level = 10 * math.log10(sum(10 ** (v / 10) for v in heard) / len(heard) + 1e-12) if heard else -120.0
    return {"share": round(sum(prog) / len(prog), 2) if prog else 0.0, "steadyTones": len(steady), "levelDb": round(level, 1)}


# ── what an edit plays ───────────────────────────────────────────────────────────────────────────────────────────────
@dataclass
class Piece:
    layer: str
    tl0: float
    tl1: float
    src0: float
    src1: float
    speed: float = 1.0
    framing: tuple | None = None  # (scale.x, scale.y, position.x, position.y), static values
    dissolve: tuple = (False, False)  # a transition on its (in, out) edge
    gain: object = 1.0  # its clip gain: a linear number, or [(layer seconds, linear)] keys
    start: float = 0.0  # the layer's first frame on the timeline (gain keys are layer time)

    def gain_db(self, s):
        """The clip gain (dB) where it plays source second `s` (w241: the level step at a join is heard in the mix)."""
        g = self.gain
        if isinstance(g, list) and g:
            t = self.to_tl(s) - self.start
            if t <= g[0][0]:
                v = g[0][1]
            elif t >= g[-1][0]:
                v = g[-1][1]
            else:
                v = next(v0 + (v1 - v0) * (t - t0) / (t1 - t0) for (t0, v0), (t1, v1) in zip(g, g[1:]) if t0 <= t <= t1 and t1 > t0)
        else:
            v = g if isinstance(g, (int, float)) else 1.0
        return 20 * math.log10(max(v, 1e-3))

    @property
    def dur(self):
        return self.tl1 - self.tl0

    def to_tl(self, s):
        return self.tl0 + (s - self.src0) / self.speed


@dataclass
class Played:
    word: Word
    t0: float
    t1: float
    piece: int


def match_assets(doc, ref: Reference, asset_id: str | None = None) -> set:
    assets = assets_of(doc)
    if asset_id:
        return {asset_id}
    name = (ref.media.get("name") or "").lower()
    fp = ref.media.get("fingerprint")
    found = {aid for aid, a in assets.items() if name and (
        str(a.get("name", "")).lower() == name or Path(str(a.get("sourcePath", ""))).name.lower() == name)}
    found |= {aid for aid, a in assets.items() if fp and a.get("fingerprint") == fp}
    if not found and ref.media.get("duration"):
        found = {aid for aid, a in assets.items() if abs(float(a.get("dur") or 0) - float(ref.media["duration"])) < 0.05}
    return found


def pieces_of(comps: dict, comp_id: str, asset_ids: set, offset=0.0, window=(0.0, math.inf), depth=0) -> list:
    """Audible pieces of the clip on a composition, in its time, nested compositions flattened."""
    comp = comps[comp_id]
    dur = float(val(comp.get("dur"), math.inf) or math.inf)
    lo, hi = max(window[0], offset), min(window[1], offset + dur)
    out = []
    for layer in comp.get("layers") or []:
        if layer.get("on") is False or layer.get("enabled") is False:
            continue
        d = layer.get("d") or {}
        start = float(val(layer.get("from"), 0) or 0) + offset
        length = float(val(layer.get("dur"), 0) or 0)
        speed = float(val(d.get("speed"), 1) or 1)
        trim = float(val(d.get("trim"), 0) or 0)
        nested = d.get("comp") or d.get("compId")
        if isinstance(nested, str) and nested in comps and depth < 8:
            out += pieces_of(comps, nested, asset_ids, start - trim / speed, (max(lo, start), min(hi, start + length)), depth + 1)
            continue
        if d.get("asset") not in asset_ids:
            continue
        if layer.get("type") == "video" and d.get("embeddedAudio") is False:
            continue
        if d.get("muted") or val(d.get("volume"), 1) == 0 or val(d.get("gain"), 1) == 0:
            continue
        a, b = max(start, lo), min(start + length, hi)
        if b - a <= 1e-6:
            continue
        tf = layer.get("p") or {}
        framing = tuple(float(val(tf.get(k), dflt) or 0) for k, dflt in (("scale.x", 100), ("scale.y", 100), ("position.x", 0), ("position.y", 0)))
        g = d.get("gain") if layer.get("type") == "audio" else d.get("audioGain")
        if isinstance(g, dict):
            keys = sorted((float(k["t"]), float(k["v"])) for k in g.get("kf") or [] if isinstance(k.get("v"), (int, float)))
            g = keys or float(g.get("v") if isinstance(g.get("v"), (int, float)) else 1.0)
        p = Piece(layer.get("id", "?"), a, b, trim + (a - start) * speed, trim + (b - start) * speed, speed, framing,
                  (bool(layer.get("transitionIn")), bool(layer.get("transitionOut"))),
                  g if isinstance(g, (int, float, list)) else 1.0, start)
        out.append(p)
    # A picture layer and its separated sound play the same thing: count it once.
    uniq = {}
    for p in out:
        uniq.setdefault((round(p.tl0, 3), round(p.tl1, 3), round(p.src0, 3)), p)
    return sorted(uniq.values(), key=lambda p: (p.tl0, p.src0))


def played_words(pieces: list, ref: Reference) -> list:
    out = []
    for k, p in enumerate(pieces):
        for w in ref.words:
            if p.src0 <= w.mid < p.src1:
                out.append(Played(w, p.to_tl(max(w.s, p.src0)), p.to_tl(min(w.e, p.src1)), k))
    return sorted(out, key=lambda x: x.t0)


def joins_of(pieces: list) -> list:
    """Consecutive pieces that meet on the timeline and skip source time (real cuts)."""
    out = []
    for a, b in zip(pieces, pieces[1:]):
        if abs(b.tl0 - a.tl1) <= JOIN_MEETS and abs(b.src0 - a.src1) > 1e-3:
            out.append((a, b))
    return out


# ── metrics ──────────────────────────────────────────────────────────────────────────────────────────────────────────
def pct(xs, q):
    if not xs:
        return None
    xs = sorted(xs)
    k = (len(xs) - 1) * q
    f, c = math.floor(k), math.ceil(k)
    return round(xs[f] + (xs[c] - xs[f]) * (k - f), 3)


def dist(xs, band):
    if not xs:
        return {"n": 0}
    return {"n": len(xs), "median": pct(xs, 0.5), "p10": pct(xs, 0.1), "p90": pct(xs, 0.9),
            "inBand": round(sum(band[0] - 0.005 <= x <= band[1] + 0.005 for x in xs) / len(xs), 3), "band": list(band)}


def sound_gap(pieces: list, a, b, audio: Audio) -> float:
    """The pause heard between two played words (w246): the longest stretch near silence between their middles,
    read through the pieces that play it (a stretch no piece plays is silence). Reference word times on machine-transcribed
    clips run short of the voice ("understand" sounds from 219.80, the reference starts it at 220.04), which read reels as
    loose that aren't; the voice's own onset and offset don't. A blip of one frame over the line (a click) stays in the pause."""
    t, stop = (a.t0 + a.t1) / 2, (b.t0 + b.t1) / 2
    quiet = []
    while t < stop:
        p = next((x for x in pieces if x.tl0 <= t < x.tl1), None)
        f = audio.frame(p.src0 + (t - p.tl0) * p.speed) if p else -1
        quiet.append(p is None or not (0 <= f < len(audio.levels)) or audio.levels[f] < audio.silent_below + 4)
        t += Audio.HOP
    for k in range(1, len(quiet) - 1):
        if not quiet[k] and quiet[k - 1] and quiet[k + 1]:
            quiet[k] = True
    best = run = 0
    for q in quiet:
        run = run + 1 if q else 0
        best = max(best, run)
    return round(best * Audio.HOP, 3)


def text_of(words):
    return " ".join(w.text for w in words)


def edge_flags(pieces, ref: Reference, audio: Audio | None, duration: float, played_ids=None):
    """Every piece edge that is a cut into the recording (not its very start or end)."""
    flags, transcript_only, audio_only, edges, boundaries = [], 0, 0, 0, []
    for p in pieces:
        for side, at in (("in", p.src0), ("out", p.src1)):
            if at <= 0.01 or at >= duration - 0.01:
                continue
            edges += 1
            inside = next((w for w in ref.words if w.start + IN_WORD < at < w.end - IN_WORD), None)
            near = next((w for w in ref.words if w.start - EDGE_NEAR_WORD < at < w.end + EDGE_NEAR_WORD), None)
            sounding = audio.sounding(at) if audio else None
            hit = (sounding and near is not None) if audio else inside is not None
            if hit and inside is None and played_ids is not None:
                at_phone = phone_boundary_edge(at, side, ref, audio, played_ids)
                if at_phone is not None:
                    boundaries.append({"source": round(at, 3), "side": side, "boundary": round(at_phone, 4)})
                    hit = False
            transcript_only += inside is not None and not hit
            audio_only += bool(sounding) and near is None
            if hit:
                w = inside or near
                flags.append({"source": round(at, 3), "timeline": round(p.to_tl(at), 3), "side": side, "word": w.text,
                              "levelDb": round(audio.quietest(at - EDGE_SIDE, at + EDGE_SIDE), 1) if audio else None})
    return flags, {"edges": edges, "transcriptOnly": transcript_only, "soundingAwayFromWords": audio_only,
                   "atPhoneBoundary": boundaries}


def phone_boundary_edge(at: float, side: str, ref: Reference, audio: Audio, played_ids) -> float | None:
    """A sounding edge between a word the edit removes and a kept word that it leaves whole: the sound changes character
    within PHONE_LEAD on the kept side, and the edge sits before the kept word's own sound. Returns the boundary."""
    if audio is None or audio.samples is None:
        return None
    if side == "in":
        kept = next((w for w in ref.words if w.end > at and w.start + IN_WORD >= at), None)
        dropped = next((w for w in reversed(ref.words) if w.start < at and w.end > at - 0.1), None)
    else:
        kept = next((w for w in reversed(ref.words) if w.start < at and w.end - IN_WORD <= at), None)
        dropped = next((w for w in ref.words if w.end > at and w.start < at + 0.1), None)
    if kept is None or dropped is None or kept is dropped or dropped.i in played_ids or kept.i not in played_ids:
        return None
    b = audio.phone_boundary(at, side)
    if b is None:
        return None
    # The kept word's sound begins (ends) at the boundary: it is not cut, and the sliver of the dropped word is short.
    # ... and the boundary is the kept word's onset (end), not a change between two of its own sounds.
    if side == "in":
        return b if at - 0.005 <= b <= kept.start + PHONE_ONSET else None
    return b if kept.end - PHONE_ONSET <= b <= at + 0.005 else None


def abandoned_delivery(ref: Reference, start: int) -> list:
    """The words of an abandoned delivery that the delivery starting at word `start` says again: from the nearest earlier
    word that is the same word (within RESTART_REPEAT_WINDOW and 8 words, in the same sentence) up to `start`."""
    key = norm(ref.words[start].text)
    for k in range(start - 1, max(-1, start - 9), -1):
        w = ref.words[k]
        if k in ref.sentence_ends or ref.words[start].start - w.start > RESTART_REPEAT_WINDOW:
            return []
        if key and norm(w.text) == key:
            return ref.words[k:start]
    return []


def repeat_flags(played: list, sentence_ends=()) -> list:
    """A phrase played twice in a row within a moment (“what i what i”), by the edit's own words."""
    toks = [norm(p.word.text) for p in played]
    flags, i = [], 0
    while i < len(toks):
        hit = None
        for n in range(6, 0, -1):
            if i + 2 * n > len(toks) or not all(toks[i:i + 2 * n]):
                continue
            # Across a sentence end ("the right people. People will take") the repeat is the speaker's figure, not a
            # restart (w233: settled by the sentence end and both words playing whole).
            if (toks[i:i + n] == toks[i + n:i + 2 * n] and played[i + n].t0 - played[i + n - 1].t1 < RESTART_REPEAT_WINDOW
                    and played[i + n - 1].word.i not in sentence_ends):
                hit = n
                break
        if hit:
            flags.append({"timeline": round(played[i].t0, 3), "text": " ".join(toks[i:i + 2 * hit])})
            i += 2 * hit
        else:
            i += 1
    return flags


def caption_cues(comp):
    """Every cue of the composition's captions layers, in composition seconds, with its words' times and its layer's
    style and transform."""
    cues = []
    for layer in comp.get("layers") or []:
        if layer.get("type") != "captions" or layer.get("on") is False:
            continue
        d = layer.get("d") or {}
        raw = d.get("cues")
        raw = json.loads(raw) if isinstance(raw, str) else raw or []
        off = float(val(layer.get("from"), 0) or 0)
        for c in raw:
            words = [(float(w["start"]) + off, w.get("text", "")) for w in c.get("words") or [] if "start" in w]
            cues.append({"start": float(c["start"]) + off, "end": float(c["end"]) + off, "text": c.get("text", ""),
                         "words": words})
    cues.sort(key=lambda c: c["start"])
    return cues


def caption_metrics(comp, played: list, ref: Reference, video: dict | None = None):
    layers = [l for l in comp.get("layers") or [] if l.get("type") == "captions" and l.get("on") is not False]
    if not layers:
        return None
    w, h = float(comp.get("w") or 1920), float(comp.get("h") or 1080)
    cues, unsafe = [], []
    for layer in layers:
        d = layer.get("d") or {}
        raw = d.get("cues")
        raw = json.loads(raw) if isinstance(raw, str) else raw or []
        style = d.get("style")
        style = json.loads(style) if isinstance(style, str) else style or {}
        off = float(val(layer.get("from"), 0) or 0)
        tf = layer.get("p") or {}
        for c in raw:
            cue = {"start": float(c["start"]) + off, "end": float(c["end"]) + off, "text": c.get("text", "")}
            cues.append(cue)
            box = caption_block(cue["text"], style, w, h, tf)
            bad = block_unsafe(box, w, h)
            if bad:
                unsafe.append({"start": round(cue["start"], 3), "text": cue["text"], "why": bad})
    cues.sort(key=lambda c: c["start"])
    ctoks = [(ci, norm(t)) for ci, c in enumerate(cues) for t in c["text"].split() if norm(t)]
    ptoks = [norm(p.word.text) for p in played]
    sm = difflib.SequenceMatcher(None, [t for _, t in ctoks], ptoks, autojunk=False)
    matched = {}
    for a, b, n in sm.get_matching_blocks():
        for k in range(n):
            matched[a + k] = b + k
    start_err, outside = [], 0
    first_of = {}
    for ci_tok, pi in sorted(matched.items()):
        ci = ctoks[ci_tok][0]
        p = played[pi]
        first_of.setdefault(ci, p)
        mid = (p.t0 + p.t1) / 2
        c = cues[ci]
        if mid < c["start"] - 0.1 or mid > c["end"] + 0.1:
            outside += 1
    # From the rendered file when there is one (w243): when each cue first shows in it, and whether it shows at all.
    shown_at = (video or {}).get("appear") or {}
    for ci, p in first_of.items():
        if video is None:
            start_err.append(abs(cues[ci]["start"] - p.t0))
        elif shown_at.get(ci) is not None:
            start_err.append(abs(shown_at[ci] - p.t0))
    spoken = [p for p in played if p.word.kind not in ("filler",)]
    captioned = set(matched.values())
    return {
        "cues": len(cues),
        "measuredFrom": "file" if video else "project",
        "inFile": {k: v for k, v in video.items() if k != "appear"} if video else None,
        "syncErrorMedian": pct(start_err, 0.5), "syncErrorP90": pct(start_err, 0.9),
        "syncErrorMax": round(max(start_err), 3) if start_err else None,
        "wordsOutsideTheirCue": outside,
        "ghostWords": len(ctoks) - len(matched),  # captioned words the edit does not play
        "uncaptionedWords": sum(1 for k, p in enumerate(played) if k not in captioned and p in spoken),
        "safeZoneViolations": len(unsafe), "unsafe": unsafe[:10],
    }


def caption_block(text, style, w, h, tf):
    size = float(style.get("size", 72) or 72)
    leading = float(style.get("leading", 1.2) or 1.2)
    max_lines = int(style.get("maxLines", 2) or 2)
    column = w * float(style.get("maxWidth", 80) or 80) / 100
    pad = float(style.get("boxPadding", 0) or 0) if style.get("box") else 0.0
    upper = style.get("textCase") == "upper"
    text_w = len(text) * size * (0.62 if upper else 0.52)
    lines = max(1, min(max_lines, math.ceil(text_w / max(1.0, column - pad * 2))))
    bw = min(text_w, column) + pad * 2
    bh = lines * size * leading + pad * 2
    safe = h * float(style.get("safeMargin", 8) or 0) / 100
    align = style.get("align", "center")
    x0 = -column / 2 if align == "left" else (column / 2 - bw if align == "right" else -bw / 2)
    placement = style.get("placement", "bottom")
    y0 = -h / 2 + safe if placement == "top" else (-bh / 2 if placement == "middle" else h / 2 - safe - bh)
    x0 += float(style.get("offsetX", 0) or 0)
    y0 += float(style.get("offsetY", 0) or 0)
    sx = float(val(tf.get("scale.x"), 100) or 100) / 100
    sy = float(val(tf.get("scale.y"), 100) or 100) / 100
    px = float(val(tf.get("position.x"), w / 2) or 0)
    py = float(val(tf.get("position.y"), h / 2) or 0)
    return (px + x0 * sx, py + y0 * sy, px + (x0 + bw) * sx, py + (y0 + bh) * sy)


def block_unsafe(box, w, h):
    x0, y0, x1, y1 = box
    if h > w:
        lo, hi = SAFE_VERTICAL[0] * h, SAFE_VERTICAL[1] * h
        side = SAFE_SIDE * w
    else:
        lo, hi, side = SAFE_HORIZONTAL * h, (1 - SAFE_HORIZONTAL) * h, SAFE_HORIZONTAL * w
    why = []
    if y0 < lo - 0.5:
        why.append(f"top {y0:.0f} < {lo:.0f}")
    if y1 > hi + 0.5:
        why.append(f"bottom {y1:.0f} > {hi:.0f}")
    if x0 < side - 0.5 or x1 > w - side + 0.5:
        why.append("sides")
    return ", ".join(why)


# ── captions in the rendered file (w243) ─────────────────────────────────────────────────────────────────────────────
# Round 9's reels: the project's captions measured well while the exported MP4 had none. A composition with a rendered
# file is measured from the file: each cue is read back (Vision, `captionread.swift`) at a frame where its words have
# appeared, and the frames around its start say when it first shows.
CAPTIONREAD = Path(__file__).with_name("captionread.swift")
IN_FILE_GOAL = 0.9  # share of the cues the file must show
APPEAR_WINDOW = range(-3, 10)  # frames around a cue's start searched for its first showing


def read_token(t: str) -> str:
    """A word as recognized text compares it: capitals and digits, with 1/I and 0/O read alike."""
    return re.sub(r"[^A-Z0-9]", "", t.upper()).replace("1", "I").replace("0", "O")


def same_word(a: str, b: str) -> bool:
    if a == b:
        return True
    if min(len(a), len(b)) < 4 or abs(len(a) - len(b)) > 1:
        return False
    return difflib.SequenceMatcher(None, a, b).ratio() >= 1 - 1.5 / max(len(a), len(b))


def read_video(path: Path, times: list) -> dict:
    """`captionread.swift` on `path` at `times`: size, duration and the lines read at each time."""
    import tempfile
    with tempfile.TemporaryDirectory() as tmp:
        t, out = Path(tmp, "times.json"), Path(tmp, "out.json")
        t.write_text(json.dumps([round(x, 4) for x in times]))
        subprocess.run(["swift", str(CAPTIONREAD), str(path), str(out), str(t)], check=True, capture_output=True)
        return json.loads(out.read_text())


def match_videos(comps: dict, chosen: list, videos: list) -> dict:
    """Each scored composition's rendered file among `videos`: the same duration (within 0.3 s), the closest name."""
    stem = lambda n: " ".join(re.findall(r"[a-z0-9]+", re.sub(r"-export[a-z0-9]+$", "", n.lower())))
    info = [(v, read_video(v, [])) for v in videos]
    out, used = {}, set()
    for cid in chosen:
        c = comps[cid]
        dur = float(c.get("dur") or 0)
        fits = [(difflib.SequenceMatcher(None, stem(c.get("name") or ""), stem(v.stem)).ratio(), v) for v, i in info
                if v not in used and abs(float(i.get("duration") or 0) - dur) <= 0.3]
        if fits:
            best = max(fits, key=lambda f: f[0])[1]
            out[cid] = best
            used.add(best)
    return out


def captions_in_file(comp, video: Path) -> dict:
    cues = caption_cues(comp)
    fps = float(comp.get("fps") or 30)
    frame = lambda t: (math.floor(t * fps + 1e-6) + 0.5) / fps
    plan, times = [], set()
    for c in cues:
        if c["end"] - c["start"] < 0.1:
            plan.append(None)
            continue
        if c["words"]:
            at = min(max(c["words"][-1][0] + 0.2, c["start"] + 0.15), c["end"] - 0.05)
            expect = [read_token(w) for t, text in c["words"] if t <= at - 0.1 for w in text.split() if read_token(w)]
            # A short cue read before its words have settled: at least its first word shows.
            expect = expect or [read_token(w) for w in c["words"][0][1].split() if read_token(w)]
        else:
            at = (c["start"] + c["end"]) / 2
            expect = [read_token(w) for w in c["text"].split() if read_token(w)]
        window = [frame(c["start"] + k / fps) for k in APPEAR_WINDOW if c["start"] + k / fps >= 0]
        plan.append((frame(at), expect, window))
        times.update(window + [frame(at)])
    asked = sorted(times)
    # The helper answers in the order asked.
    lines = {t: l or [] for t, (_, l) in zip(asked, read_video(video, asked)["frames"])}
    read = lambda t: [read_token(w) for line in lines.get(t, []) for w in line[0].split() if read_token(w)]
    seen, missing, appear = 0, [], {}
    for ci, (c, p) in enumerate(zip(cues, plan)):
        if not p:
            continue
        at, expect, window = p
        words = read(at)
        hits = sum(1 for e in expect if any(same_word(e, r) for r in words))
        if expect and hits * 2 >= len(expect) and hits:
            seen += 1
        else:
            missing.append({"start": round(c["start"], 3), "text": c["text"], "read": " / ".join(
                l[0] for l in lines.get(at, []))})
        # First showing: the first frame of the window that reads more of this cue's words than of the one before.
        own = [read_token(w) for w in c["text"].split() if read_token(w)]
        before = [read_token(w) for w in cues[ci - 1]["text"].split() if read_token(w)] if ci else []
        for t in window:
            r = read(t)
            mine = sum(1 for w in r if any(same_word(w, o) for o in own))
            theirs = sum(1 for w in r if any(same_word(w, o) for o in before))
            if mine and mine > theirs:
                appear[ci] = round(t - 0.5 / fps, 3)
                break
    checked = sum(1 for p in plan if p)
    return {"file": video.name, "cues": checked, "seen": seen,
            "present": round(seen / checked, 3) if checked else None, "missing": missing[:10], "appear": appear}


# ── natural, not just correct (w236) ─────────────────────────────────────────────────────────────────────────────────
class Frames:
    """The clip's picture frame by frame (`frametrack.swift`): faces (fractions of the upright frame, largest first) and a
    24×24 luma thumbnail, at each frame's source time."""

    def __init__(self, d):
        self.fps = float(d.get("fps") or 30)
        self.rows = sorted(d["frames"], key=lambda r: r[0])
        self.times = [r[0] for r in self.rows]

    @staticmethod
    def load(path: Path) -> "Frames":
        return Frames(json.loads(path.read_text()))

    def index(self, t: float) -> int:
        """The frame showing at source time t."""
        import bisect
        return max(0, min(len(self.rows) - 1, bisect.bisect_right(self.times, t + 1e-4) - 1))

    def faces(self, i):
        return [f for f in self.rows[i][1] if (f[2] - f[0]) >= 0.04]

    def thumb(self, i):
        return self.rows[i][2]


def face_jump(fa: list, fb: list) -> float | None:
    """How far the faces jump between two frames: for each face before, the nearest face after by its centre's move over
    its width plus twice the log of the size change; the worst of them. None without a face on both sides."""
    if not fa or not fb:
        return None
    worst = 0.0
    for a in fa:
        wa = a[2] - a[0]
        ca = ((a[0] + a[2]) / 2, (a[1] + a[3]) / 2)
        best = min(math.hypot((b[0] + b[2]) / 2 - ca[0], (b[1] + b[3]) / 2 - ca[1]) / wa + 2 * abs(math.log(max(1e-3, b[2] - b[0]) / wa))
                   for b in fb)
        worst = max(worst, best)
    return worst


def picture_jump(ta: list, tb: list) -> tuple:
    """(shift, change) between two 24×24 thumbnails: the slide (share of the frame) that best lines them up, within 3 px,
    and the mean difference of their 8×8 grids (0–1, the app's compare)."""
    n = 24
    best, shift = math.inf, 0.0
    for dy in range(-3, 4):
        for dx in range(-3, 4):
            tot = cnt = 0
            for y in range(max(0, -dy), min(n, n - dy)):
                ra, rb = y * n, (y + dy) * n
                for x in range(max(0, -dx), min(n, n - dx)):
                    tot += abs(ta[ra + x] - tb[rb + x + dx])
                    cnt += 1
            mad = tot / cnt
            if mad < best - 1e-9 or (abs(mad - best) < 1e-9 and math.hypot(dx, dy) < shift * n):
                best, shift = mad, math.hypot(dx, dy) / n
    grid = lambda t: [sum(t[(gy * 3 + yy) * n + gx * 3 + xx] for yy in range(3) for xx in range(3)) / 9 for gy in range(8) for gx in range(8)]
    ga, gb = grid(ta), grid(tb)
    return shift, sum(abs(x - y) for x, y in zip(ga, gb)) / 64 / 255


def framing_differs(a: Piece, b: Piece, size) -> bool:
    if not a.framing or not b.framing:
        return False
    w, h = size
    sa, sb = a.framing, b.framing
    return (abs(sb[0] / max(1e-6, sa[0]) - 1) >= FRAMING_CHANGE or abs(sb[1] / max(1e-6, sa[1]) - 1) >= FRAMING_CHANGE
            or abs(sb[2] - sa[2]) >= FRAMING_CHANGE * w or abs(sb[3] - sa[3]) >= FRAMING_CHANGE * h)


def covered_at(comp, t: float, asset_ids: set) -> bool:
    """Another picture (an inset, b-roll: a video or image layer of other media) plays over the composition at t."""
    for layer in comp.get("layers") or []:
        if layer.get("on") is False or layer.get("type") not in ("video", "image"):
            continue
        d = layer.get("d") or {}
        if d.get("asset") in asset_ids:
            continue
        start = float(val(layer.get("from"), 0) or 0)
        if start - 0.05 <= t <= start + float(val(layer.get("dur"), 0) or 0) + 0.05:
            return True
    return False


def air_at(audio: Audio, edge: float, ahead: bool):
    """The sound right against a cut (the 40 ms the cut abuts on that side): its level (dBFS) and brightness, or None when
    it is speech (a word at the edge is the edge's own problem, not the room's)."""
    lo, hi = (edge, edge + 0.04) if ahead else (edge - 0.04, edge)
    xs = audio.levels[max(0, audio.frame(lo)):audio.frame(hi)]
    if not xs:
        return None
    level = 10 * math.log10(sum(10 ** (x / 10) for x in xs) / len(xs))
    if level >= audio.sounding_from:
        return None
    return level, audio.brightness(lo, hi)


def speech_side(audio: Audio, edge: float, piece_lo: float, piece_hi: float, ahead: bool, piece=None):
    """The voice beside a join (85th percentile of the sounding frames within 1.5 s), as the mix plays it (clip gain)."""
    lo, hi = (edge, min(piece_hi, edge + 1.5)) if ahead else (max(piece_lo, edge - 1.5), edge)
    i0 = audio.frame(lo)
    gain = (lambda i: piece.gain_db((i0 + i) * audio.HOP)) if piece is not None and piece.gain != 1.0 else (lambda i: 0.0)
    xs = sorted(x + gain(i) for i, x in enumerate(audio.levels[i0:audio.frame(hi)]) if x >= audio.sounding_from)
    return xs[int(0.85 * (len(xs) - 1))] if len(xs) >= 5 else None


def spearman(xs, ys):
    if len(xs) < 4:
        return None
    rank = lambda v: {i: r for r, i in enumerate(sorted(range(len(v)), key=lambda k: v[k]))}
    rx, ry = rank(xs), rank(ys)
    n = len(xs)
    mx = my = (n - 1) / 2
    num = sum((rx[i] - mx) * (ry[i] - my) for i in range(n))
    den = math.sqrt(sum((rx[i] - mx) ** 2 for i in range(n)) * sum((ry[i] - my) ** 2 for i in range(n)))
    return round(num / den, 3) if den else None


def cv(xs):
    return round(statistics.pstdev(xs) / statistics.mean(xs), 3) if len(xs) >= 3 and statistics.mean(xs) > 0 else None


def natural_of(comp, pieces: list, played: list, ref: Reference, audio: Audio | None, frames: Frames | None, asset_ids: set):
    """How human the edit looks and sounds: jump cuts left visible, the rhythm's variety against the speaker's own,
    sound steps at joins, and the shortest shot."""
    size = (float(comp.get("w") or 1920), float(comp.get("h") or 1080))
    joins = []
    for k, (a, b) in enumerate(zip(pieces, pieces[1:])):
        if abs(b.tl0 - a.tl1) > JOIN_MEETS or abs(b.src0 - a.src1) <= 1e-3:
            continue
        j = {"timeline": round(b.tl0, 3), "source": [round(a.src1, 3), round(b.src0, 3)], "k": k}
        # The picture: what is on screen just before and just after the cut.
        if framing_differs(a, b, size):
            j["hiddenBy"] = "framing"
        elif a.dissolve[1] or b.dissolve[0]:
            j["hiddenBy"] = "dissolve"
        elif covered_at(comp, b.tl0, asset_ids):
            j["hiddenBy"] = "cutaway"
        if frames:
            ia, ib = frames.index(a.src1 - 0.5 / frames.fps), frames.index(b.src0 + 0.5 / frames.fps)
            fj = face_jump(frames.faces(ia), frames.faces(ib))
            if fj is not None and fj >= JUMP_FACE:  # a face the detector missed for a frame is no jump
                fj = min(fj, *(x for x in (face_jump(frames.faces(max(0, ia - 1)), frames.faces(ib)),
                                           face_jump(frames.faces(ia), frames.faces(min(len(frames.rows) - 1, ib + 1)))) if x is not None))
            shift, change = picture_jump(frames.thumb(ia), frames.thumb(ib))
            j.update({"faceJump": None if fj is None else round(fj, 3), "shift": round(shift, 3), "change": round(change, 3)})
            j["jump"] = (fj is not None and fj >= JUMP_FACE) or shift >= JUMP_SHIFT or change >= JUMP_CHANGE
            # A cut to a different shot (the picture changes wholesale) is no jump cut.
            if change >= 0.15 and (fj is None or fj >= 1.0):
                j["jump"], j["shotChange"] = False, True
        else:
            j["jump"] = None  # unmeasured: no --frames
        j["visible"] = bool(j["jump"]) and "hiddenBy" not in j
        # The sound: room tone, level and tone either side.
        if audio:
            ra, rb = air_at(audio, a.src1, False), air_at(audio, b.src0, True)
            # Room tone either side, when the louder is audible over the recording's floor.
            if ra and rb and max(ra[0], rb[0]) >= audio.floor + ROOM_AUDIBLE:
                j["roomStepDb"] = round(rb[0] - ra[0], 1)
                if ra[1] and rb[1]:
                    j["toneStepDb"] = round(10 * math.log10(rb[1] / ra[1]), 1)
            sa, sb = speech_side(audio, a.src1, a.src0, a.src1, False, a), speech_side(audio, b.src0, b.src0, b.src1, True, b)
            if sa is not None and sb is not None:
                j["levelStepDb"] = round(sb - sa, 1)
            bridged = a.dissolve[1] or b.dissolve[0]
            j["soundSteps"] = [x for x, lim in (("room", ROOM_STEP_DB), ("level", LEVEL_STEP_DB), ("tone", TONE_STEP_DB))
                               if abs(j.get(f"{x}StepDb") or 0) >= lim and not (bridged and x != "level")]
        joins.append(j)

    # Shots: runs of pieces between visible picture changes (a new framing, a jump left showing, a shot change).
    shots, start = [], pieces[0].tl0 if pieces else 0.0
    by_k = {j["k"]: j for j in joins}
    for k, (a, b) in enumerate(zip(pieces, pieces[1:])):
        j = by_k.get(k)
        cut = (j is None and abs(b.tl0 - a.tl1) > JOIN_MEETS) or (j is not None and (j["visible"] or j.get("hiddenBy") == "framing" or j.get("shotChange")))
        if cut:
            shots.append(a.tl1 - start)
            start = b.tl0
    if pieces:
        shots.append(pieces[-1].tl1 - start)

    # Rhythm: the pauses the edit plays against the speaker's own fluent pauses (between unmarked neighbours).
    speaker = {"inside": [], "between": []}
    for w, n in zip(ref.words, ref.words[1:]):
        if w.kind in SCORED_KINDS or n.kind in SCORED_KINDS:
            continue
        gap = n.s - w.e
        if 0.05 <= gap < DEAD_AIR:
            speaker["inside" if w.sentence == n.sentence and w.i not in ref.sentence_ends else "between"].append(gap)
    edit = {"inside": [], "between": []}
    at_joins, shape = [], ([], [])
    for x, y in zip(played, played[1:]):
        gap = y.t0 - x.t1
        joined = x.piece != y.piece
        if gap < 0.05 and not joined:
            continue
        kind = "inside" if x.word.sentence == y.word.sentence and x.word.i not in ref.sentence_ends else "between"
        edit[kind].append(max(0.0, gap))
        if joined:
            at_joins.append(max(0.0, gap))
            if y.word.i == x.word.i + 1:  # a pause trimmed: kept in the shape of the speaker's own?
                shape[0].append(y.word.s - x.word.e)
                shape[1].append(max(0.0, gap))
    rhythm = {}
    for kind in ("inside", "between"):
        e, sp = cv(edit[kind]), cv(speaker[kind])
        rhythm[kind] = {"n": len(edit[kind]), "cv": e, "speakerCv": sp, "speakerMedian": pct(speaker[kind], 0.5),
                        "ratio": round(e / sp, 2) if e is not None and sp else None}
    med = pct(at_joins, 0.5)
    rhythm["atJoins"] = {"n": len(at_joins), "cv": cv(at_joins),
                         "sameLength": round(sum(abs(g - med) <= 0.01 for g in at_joins) / len(at_joins), 2) if at_joins else None}
    rhythm["shape"] = spearman(*shape)  # rank correlation of trimmed pauses with the speaker's: 1 keeps their shape
    ratios = [rhythm[k]["ratio"] for k in ("inside", "between") if rhythm[k]["ratio"] is not None]
    # 1: as varied as the speaker; 0: every pause the same length.
    rhythm["variety"] = round(min(1.0, statistics.mean(ratios)), 2) if ratios else None

    visible = [j for j in joins if j["visible"]]
    return {
        "jumpCutsVisible": len(visible) if frames else None,
        "jumpCuts": sum(1 for j in joins if j["jump"]) if frames else None,
        "hidden": {h: sum(1 for j in joins if j.get("hiddenBy") == h and j["jump"]) for h in ("framing", "dissolve", "cutaway")},
        "rhythm": rhythm,
        "soundSteps": {x: sum(1 for j in joins if x in j.get("soundSteps", [])) for x in ("room", "level", "tone")} if audio else None,
        "shortestShot": round(min(shots), 3) if shots else None,
        "shotsUnder1s": sum(1 for x in shots if x < SHORT_SHOT),
        "joins": [{k: v for k, v in j.items() if k != "k"} for j in joins],
    }


def score_comp(comps, comp_id, asset_ids, ref: Reference, audio: Audio | None, scope_mode: str, frames: Frames | None = None,
               video: Path | None = None):
    comp = comps[comp_id]
    duration = float(ref.media.get("duration") or max(w.end for w in ref.words) + 0.5)
    pieces = pieces_of(comps, comp_id, asset_ids)
    played = played_words(pieces, ref)
    played_ids = {}
    for p in played:
        played_ids[p.word.i] = played_ids.get(p.word.i, 0) + 1
    if ":" in scope_mode:  # a selection, in source seconds: "A:B"
        scope = tuple(float(x) for x in scope_mode.split(":", 1))
    elif scope_mode == "span" and pieces:
        scope = (min(p.src0 for p in pieces), max(p.src1 for p in pieces))
    else:
        scope = (0.0, duration)
    in_scope = [w for w in ref.words if scope[0] <= w.mid < scope[1]]
    scoped = {w.i for w in in_scope}

    # Hand marks: what of each should be gone, and what still plays.
    left = {k: [] for k in SCORED_KINDS}
    fillers_total = fillers_removed = 0
    for m in ref.marks:
        ws = [w for w in ref.words[m["from"]:m["to"] + 1] if w.i in scoped and (m["kind"] != "filler" or w.kind == "filler")]
        if not ws or m["kind"] not in SCORED_KINDS:
            continue
        on = [w for w in ws if w.i in played_ids]
        if m["kind"] == "filler":
            fillers_total += len(ws)
            fillers_removed += len(ws) - len(on)
            left["filler"] += [{"source": round(w.start, 2), "text": w.text} for w in on]
            continue
        # A restart said again word for word right after it ("and and", "the only the only") is gone when
        # either copy is cut whole: the other plays once (an editor may keep the first delivery).
        n = m["to"] - m["from"] + 1
        again = ref.words[m["to"] + 1:m["to"] + 1 + n]
        if (m["kind"] == "restart" and on and len(again) == n
                and [norm(w.text) for w in again] == [norm(w.text) for w in ref.words[m["from"]:m["to"] + 1]]
                and not any(w.i in played_ids for w in again)):
            continue
        # A mark on the words that start the delivery again ("like i actually [pause] i read now", the second "i") is
        # resolved too when the abandoned delivery before it (from the same word said first) is cut whole and the marked
        # words play once: one delivery plays (w233).
        if m["kind"] == "restart" and len(on) == len(ws) and all(played_ids.get(w.i) == 1 for w in on):
            first = abandoned_delivery(ref, m["from"])
            if first and not any(w.i in played_ids for w in first):
                continue
        if len(on) >= 2 or (len(ws) <= 2 and on):
            left[m["kind"]].append({"source": round(ws[0].start, 2), "text": text_of(ws), "playing": text_of(on), "note": m.get("note")})

    # Dead air: the edit plays no word for over a second, from the first piece's start to the last piece's end.
    # With the clip's samples, a stretch that is mostly programme sound (music, a sting: see PROG_*) is kept programme, not
    # dead air; `deadAirRaw` keeps every wordless stretch for comparison.
    dead, dead_raw, programme = [], [], []
    if pieces:
        stamps = [(pieces[0].tl0, pieces[0].tl0)] + [(p.t0, p.t1) for p in played] + [(pieces[-1].tl1, pieces[-1].tl1)]
        last_end = stamps[0][1]
        for s, e in stamps[1:]:
            if s - last_end > DEAD_AIR:
                d = {"timeline": round(last_end, 2), "seconds": round(s - last_end, 2)}
                dead_raw.append(d)
                prog = programme_sound(pieces, last_end, s, audio) if audio else None
                if prog and prog["share"] >= PROG_SHARE:
                    programme.append({**d, **prog, "why": f"tones that move (music or designed sound) in {prog['share']:.0%} "
                                      f"of it at {prog['levelDb']:.0f} dB (floor {audio.noise_floor:.0f} dB)"})
                else:
                    dead.append({**d, **({"programmeShare": prog["share"]} if prog else {})})
            last_end = max(last_end, e)

    # Broken sentences: a sentence whose kept words play without its end (or without its start).
    sentences = {}
    for w in in_scope:
        if w.kind is None:
            sentences.setdefault(w.sentence, []).append(w)
    broken, no_start = [], []
    for s, ws in sentences.items():
        on = [w for w in ws if w.i in played_ids]
        if not on or len(on) == len(ws):
            continue
        if ws[-1].i not in played_ids:
            broken.append({"source": round(ws[0].start, 2), "text": text_of(ws), "playing": text_of(on)})
        elif ws[0].i not in played_ids:
            no_start.append({"source": round(ws[0].start, 2), "text": text_of(ws), "playing": text_of(on)})

    # Pacing: the gap at every join, and every pause of PAUSE_FLOOR or more left inside kept footage. With the clip's
    # audio, each gap is the pause heard (voice offset to onset, by level), not the reference words' times.
    inside, between, at_joins = [], [], []
    for a, b in zip(played, played[1:]):
        # The shorter of the words' gap and the one heard: reference times that run short of the voice read long by
        # words; a stop's closure ("like | completely") reads long by sound.
        gap = min(b.t0 - a.t1, sound_gap(pieces, a, b, audio)) if audio else b.t0 - a.t1
        joined = a.piece != b.piece
        if not joined and gap < PAUSE_FLOOR:
            continue
        same = a.word.sentence == b.word.sentence and a.word.i not in ref.sentence_ends
        (inside if same else between).append(round(max(0.0, gap), 3))
        if joined:
            at_joins.append(round(gap, 3))

    joins = joins_of(pieces)
    doubled = []
    for a, b in joins:
        la = [p for p in played if pieces[p.piece] is a]
        fb = [p for p in played if pieces[p.piece] is b]
        if (la and fb and norm(la[-1].word.text) and norm(la[-1].word.text) == norm(fb[0].word.text)
                and la[-1].word.i not in ref.sentence_ends):
            doubled.append({"timeline": round(b.tl0, 2), "word": fb[0].word.text})

    edges, edge_info = edge_flags(pieces, ref, audio, duration, played_ids)
    # Cuts outside the scope: an edit asked for "here" changed something elsewhere (only for a selection scope).
    within = lambda x: scope[0] - 0.2 <= x <= scope[1] + 0.2
    outside = [round(a.src1, 2) for a, b in joins if ":" in scope_mode and not (within(a.src1) and within(b.src0))]
    kept = sum(p.dur for p in pieces)
    scope_len = scope[1] - scope[0]
    played_src = sum(min(p.src1, scope[1]) - max(p.src0, scope[0]) for p in pieces if p.src1 > scope[0] and p.src0 < scope[1])
    return {
        "id": comp_id, "name": comp.get("name"), "size": [comp.get("w"), comp.get("h")],
        "scope": [round(scope[0], 2), round(scope[1], 2)],
        "restartsLeft": len(left["restart"]), "offscriptLeft": len(left["offscript"]),
        "fillers": {"total": fillers_total, "removed": fillers_removed,
                    "recall": round(fillers_removed / fillers_total, 3) if fillers_total else None, "left": left["filler"]},
        "edgeInWord": len(edges), "edgeDetail": edge_info,
        "deadAirOver1s": len(dead), "deadAirSeconds": round(sum(d["seconds"] for d in dead), 2),
        "brokenSentences": len(broken), "missingStart": len(no_start),
        "pacing": {"inside": dist(inside, PACE_INSIDE), "between": dist(between, PACE_BETWEEN), "atJoins": dist(at_joins, PACE_BETWEEN),
                   "by": "sound" if audio else "words"},
        "doubledAtJoin": len(doubled), "repeatFlags": repeat_flags(played, set(ref.sentence_ends)),
        "captions": caption_metrics(comp, played, ref, captions_in_file(comp, video) if video and caption_cues(comp) else None),
        "pieces": len(pieces), "cuts": len(joins), "cutsOutsideScope": len(outside), "keptSeconds": round(kept, 2),
        "secondsRemoved": round(max(0.0, scope_len - played_src), 2),
        "shortestPiece": round(min((p.dur for p in pieces), default=0), 3),
        "natural": natural_of(comp, pieces, played, ref, audio, frames, asset_ids),
        "detail": {"restarts": left["restart"], "offscript": left["offscript"], "edgeInWord": edges, "deadAir": dead,
                   "deadAirRaw": dead_raw, "programmeKept": programme, "broken": broken, "missingStart": no_start, "doubled": doubled},
    }


def run_log_metrics(path: Path | None, wall: float | None):
    out = {"failedCalls": None, "calls": None, "scriptCalls": None, "wallSeconds": wall}
    if not path or not path.exists():
        return out
    rows = [json.loads(l) for l in path.read_text().splitlines() if l.strip()]
    calls = [r for r in rows if r.get("tool")]
    out["calls"] = len(calls)
    out["failedCalls"] = sum(1 for r in calls if r.get("error"))
    out["scriptCalls"] = sum(1 for r in calls if r.get("tool") == "run_script")
    out["failed"] = [{"tool": r["tool"], "why": str(r.get("result", ""))[:200]} for r in calls if r.get("error")][:10]
    if wall is None:
        starts = [r["ts"] for r in calls if "ts" in r]
        ends = [r["ts"] + r.get("secs", 0) for r in calls if "ts" in r]
        if starts:
            out["wallSeconds"] = round(max(ends) - min(starts), 1)
    return out


def total(comps_scored: list):
    s = lambda k: sum(c[k] for c in comps_scored)
    ft = sum(c["fillers"]["total"] for c in comps_scored)
    fr = sum(c["fillers"]["removed"] for c in comps_scored)
    caps = [c["captions"] for c in comps_scored if c["captions"]]
    return {
        "restartsLeft": s("restartsLeft"), "offscriptLeft": s("offscriptLeft"),
        "fillerRecall": round(fr / ft, 3) if ft else None, "fillersLeft": ft - fr,
        "edgeInWord": s("edgeInWord"), "deadAirOver1s": s("deadAirOver1s"), "brokenSentences": s("brokenSentences"),
        "doubledAtJoin": s("doubledAtJoin"), "repeatFlags": sum(len(c["repeatFlags"]) for c in comps_scored),
        "cuts": s("cuts"), "cutsOutsideScope": s("cutsOutsideScope"), "secondsRemoved": round(s("secondsRemoved"), 2), "keptSeconds": round(s("keptSeconds"), 2),
        "shortestPiece": min((c["shortestPiece"] for c in comps_scored), default=None),
        "paceInsideMedian": _pooled(comps_scored, "inside"), "paceBetweenMedian": _pooled(comps_scored, "between"),
        "captionSyncP90": max((c["syncErrorP90"] for c in caps if c["syncErrorP90"] is not None), default=None),
        "captionGhostWords": sum(c["ghostWords"] for c in caps) if caps else None,
        "safeZoneViolations": sum(c["safeZoneViolations"] for c in caps) if caps else None,
        "captionsInFile": _in_file(caps),
        "natural": natural_total(comps_scored),
    }


def natural_total(comps_scored):
    ns = [c["natural"] for c in comps_scored]
    measured = [n for n in ns if n["jumpCutsVisible"] is not None]
    var = [n["rhythm"]["variety"] for n in ns if n["rhythm"]["variety"] is not None]
    shape = [n["rhythm"]["shape"] for n in ns if n["rhythm"]["shape"] is not None]
    same = [n["rhythm"]["atJoins"]["sameLength"] for n in ns if n["rhythm"]["atJoins"]["sameLength"] is not None]
    steps = [n["soundSteps"] for n in ns if n["soundSteps"]]
    return {
        "jumpCutsVisible": sum(n["jumpCutsVisible"] for n in measured) if measured else None,
        "jumpCuts": sum(n["jumpCuts"] for n in measured) if measured else None,
        "rhythmVariety": round(statistics.mean(var), 2) if var else None,
        "rhythmShape": round(statistics.mean(shape), 2) if shape else None,
        "joinsSameLength": round(statistics.mean(same), 2) if same else None,
        "soundSteps": {k: sum(s[k] for s in steps) for k in ("room", "level", "tone")} if steps else None,
        "shortestShot": min((n["shortestShot"] for n in ns if n["shortestShot"] is not None), default=None),
        "shotsUnder1s": sum(n["shotsUnder1s"] for n in ns),
    }


def _in_file(caps):
    files = [c["inFile"] for c in caps if c.get("inFile")]
    if not files:
        return None
    cues, seen = sum(f["cues"] for f in files), sum(f["seen"] for f in files)
    return {"files": len(files), "cues": cues, "seen": seen, "present": round(seen / cues, 3) if cues else None}


def _pooled(comps_scored, key):
    meds = [(c["pacing"][key]["median"], c["pacing"][key]["n"]) for c in comps_scored if c["pacing"][key]["n"]]
    if not meds:
        return None
    n = sum(k for _, k in meds)
    return round(sum(m * k for m, k in meds) / n, 3)


def watchable(t: dict):
    fails = []
    if t["restartsLeft"] or t["offscriptLeft"]:
        fails.append("restarts")
    if t["edgeInWord"]:
        fails.append("edge-in-word")
    if t["deadAirOver1s"]:
        fails.append("dead-air")
    if t["brokenSentences"]:
        fails.append("broken-sentence")
    if t["fillerRecall"] is not None and t["fillerRecall"] < FILLER_RECALL_GOAL:
        fails.append("fillers")
    if t["doubledAtJoin"]:
        fails.append("doubled-at-join")
    if t["safeZoneViolations"]:
        fails.append("caption-safe-zone")
    if t.get("captionsInFile") and (t["captionsInFile"]["present"] or 0) < IN_FILE_GOAL:
        fails.append("captions-missing-in-file")
    if t["cutsOutsideScope"]:
        fails.append("cut-outside-selection")
    return {"pass": not fails, "failing": fails}


def score(project: Path, ref: Reference, audio: Audio | None, comp_sel=(), scope=None, journal=None, asset=None, frames=None,
          videos=()):
    doc = load_document(project, journal)
    if audio:
        audio.refine(ref.words)
    comps = compositions(doc)
    asset_ids = match_assets(doc, ref, asset)
    if not asset_ids:
        raise SystemExit(f"no asset in {project} matches the reference media {ref.media.get('name')}")
    duration = float(ref.media.get("duration") or 0)
    if comp_sel:
        chosen = [cid for cid, c in comps.items() if cid in comp_sel or c.get("name") in comp_sel]
    else:
        playing = {cid: pieces_of(comps, cid, asset_ids) for cid in comps}
        playing = {cid: ps for cid, ps in playing.items() if ps}
        untouched = {cid for cid, ps in playing.items() if len(ps) == 1 and duration and ps[0].src1 - ps[0].src0 >= 0.98 * duration}
        chosen = [cid for cid in playing if cid not in untouched] or list(playing)
    if not chosen:
        raise SystemExit("no composition plays the reference media")
    scope = scope or ("span" if len(chosen) > 1 else "full")
    files = match_videos(comps, chosen, list(videos)) if videos else {}
    scored = [score_comp(comps, cid, asset_ids, ref, audio, scope, frames, files.get(cid)) for cid in chosen]
    return {"project": str(project), "media": ref.media.get("name"), "scope": scope, "comps": scored, "totals": total(scored),
            "videos": {"matched": {cid: v.name for cid, v in files.items()},
                       "unmatched": sorted(v.name for v in videos if v not in files.values())}}


# ── scoreboard ───────────────────────────────────────────────────────────────────────────────────────────────────────
HEADER = ("| when | label | model | prompt | clip | comps | restarts left | filler recall | edge in word | dead air >1s | "
          "broken | pace in/between (s) | doubled | caption sync p90 / unsafe | cuts | removed s | shortest s | "
          "failed calls | wall | watchable | commit | natural: jumps seen / rhythm variety, shape / sound steps / shortest shot |")


def fmt(x, nd=2):
    if x is None:
        return "–"
    return f"{x:.{nd}f}" if isinstance(x, float) else str(x)


def scoreboard_row(result, label, model, prompt, commit):
    t, r = result["totals"], result["run"]
    restarts = t["restartsLeft"] + t["offscriptLeft"]
    cap = "–" if t["captionSyncP90"] is None and t["safeZoneViolations"] is None else f"{fmt(t['captionSyncP90'])} / {fmt(t['safeZoneViolations'])}"
    if t.get("captionsInFile"):
        cap += f" / in file {t['captionsInFile']['seen']}/{t['captionsInFile']['cues']}"
    cells = [time.strftime("%Y-%m-%d %H:%M"), label or "", model or "", (prompt or "")[:60], result["media"] or "",
             str(len(result["comps"])), str(restarts), fmt(t["fillerRecall"]), str(t["edgeInWord"]), str(t["deadAirOver1s"]),
             str(t["brokenSentences"]), f"{fmt(t['paceInsideMedian'])} / {fmt(t['paceBetweenMedian'])}", str(t["doubledAtJoin"]),
             cap, str(t["cuts"]), fmt(t["secondsRemoved"], 1), fmt(t["shortestPiece"]), fmt(r["failedCalls"]),
             fmt(r["wallSeconds"], 0) if r["wallSeconds"] is not None else "–",
             "yes" if result["watchable"]["pass"] else "no: " + ", ".join(result["watchable"]["failing"]), commit or "",
             natural_cell(t["natural"])]
    return "| " + " | ".join(c.replace("|", "/") for c in cells) + " |"


def natural_cell(n):
    jumps = "–" if n["jumpCutsVisible"] is None else f"{n['jumpCutsVisible']}/{n['jumpCuts']}"
    steps = "–" if not n["soundSteps"] else "/".join(str(n["soundSteps"][k]) for k in ("room", "level", "tone"))
    return f"{jumps} / {fmt(n['rhythmVariety'])}, {fmt(n['rhythmShape'])} / {steps} / {fmt(n['shortestShot'])}"


def append_scoreboard(path: Path, row: str):
    if path.exists() and "| natural" not in path.read_text():
        # The board predates the natural column (w236): add it to the header.
        lines = path.read_text().split("\n")
        for i, line in enumerate(lines):
            if line.startswith("| when |"):
                lines[i] = HEADER
                if i + 1 < len(lines) and lines[i + 1].startswith("|---"):
                    lines[i + 1] = lines[i + 1] + "---|"
                break
        path.write_text("\n".join(lines))
    if not path.exists() or not path.read_text().strip():
        path.write_text("# Editing scoreboard\n\nOne row per eval run (`apps/native/tools/editing-eval/score.py`). "
                        "Watchable = no restarts, no edge in a word, no dead air over 1 s, no broken sentence, filler "
                        "recall ≥ 0.9, no doubled word at a join, captions in the safe zone.\n\n" + HEADER + "\n" +
                        "|" + "---|" * HEADER.count(" | ") + "---|\n")
    with path.open("a") as f:
        f.write(row + "\n")


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("project", type=Path)
    ap.add_argument("--reference", type=Path, required=True)
    ap.add_argument("--audio", type=Path, help="the clip (or its 16 kHz mono s16le) for edge levels")
    ap.add_argument("--frames", type=Path, help="the clip's picture frame by frame (frametrack.swift), for jump cuts")
    ap.add_argument("--journal", type=Path)
    ap.add_argument("--asset", help="asset id of the clip when names do not match")
    ap.add_argument("--comp", action="append", default=[])
    ap.add_argument("--scope", help="full (one edit of the whole clip), span (reels: the part each covers) or A:B (a selection, source seconds)")
    ap.add_argument("--watch", type=Path, action="append", default=[],
                    help="a rendered MP4, or a folder of them (default: watch/ beside the project): captions are measured "
                         "from the file of each composition")
    ap.add_argument("--no-video", action="store_true", help="measure captions from the project only")
    ap.add_argument("--run-log", type=Path)
    ap.add_argument("--wall", type=float)
    ap.add_argument("--label")
    ap.add_argument("--model")
    ap.add_argument("--prompt")
    ap.add_argument("--commit")
    ap.add_argument("--scoreboard", type=Path)
    ap.add_argument("--out", type=Path)
    a = ap.parse_args(argv)
    ref = Reference.load(a.reference)
    audio_path = a.audio or (Path(ref.media["audio"]) if ref.media.get("audio") else None)
    audio = Audio.load(audio_path) if audio_path else None
    frames_path = a.frames or (Path(ref.media["frames"]) if ref.media.get("frames") else None)
    frames = Frames.load(frames_path) if frames_path else None
    watch = a.watch or [a.project.parent / "watch"]
    videos = [] if a.no_video else sorted({v for w in watch if w.exists() for v in ([w] if w.is_file() else w.glob("*.mp4"))})
    result = score(a.project, ref, audio, tuple(a.comp), a.scope, a.journal, a.asset, frames, videos)
    result["audio"] = {"floorDb": round(audio.floor, 1), "speechDb": round(audio.speech, 1)} if audio else None
    result["run"] = run_log_metrics(a.run_log, a.wall)
    result["watchable"] = watchable(result["totals"])
    result["meta"] = {"label": a.label, "model": a.model, "prompt": a.prompt, "commit": a.commit}
    text = json.dumps(result, indent=1)
    if a.out:
        a.out.write_text(text)
    print(text)
    if a.scoreboard:
        append_scoreboard(a.scoreboard, scoreboard_row(result, a.label, a.model, a.prompt, a.commit))


if __name__ == "__main__":
    main()
