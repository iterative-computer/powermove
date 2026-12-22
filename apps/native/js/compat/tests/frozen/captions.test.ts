// Frozen v1.2.0 captions/model.test.ts; test-runner and module paths adapted.
import { describe, expect, it } from "bun:test";
import {
  CAPTION_PRESETS,
  cueIndexAt,
  cueRange,
  normalizeCaptionStyle,
  normalizeCaptionsContent,
  normalizeCues,
  presetStyle,
  type CaptionCue,
} from "../../src/frozen/reference/captions/model";

const ids = () => {
  let n = 0;
  return () => `n${++n}`;
};
const cue = (
  id: string,
  start: number,
  end: number,
  text = id,
  extra: Partial<CaptionCue> = {},
): CaptionCue => ({ id, start, end, text, ...extra });
const spans = (cues: CaptionCue[]) =>
  cues.map((item) => [item.id, item.start, item.end]);

describe("normalisation", () => {
  it("drops malformed cues, fixes reversed times and fills ids", () => {
    const cues = normalizeCues(
      [
        { start: 2, end: 1, text: " b " },
        { id: "x", start: "a", end: 3, text: "bad" },
        { id: "y", start: 4, end: 4.01, text: "too short" },
        { id: "z", start: 5, end: 6, text: "   " },
        null,
        { id: "k", start: -1, end: 0.5, text: "clamped" },
      ],
      ids(),
    );
    expect(
      cues.map((item) => [item.id, item.start, item.end, item.text]),
    ).toEqual([
      ["k", 0, 0.5, "clamped"],
      ["n1", 1, 2, "b"],
    ]);
  });

  it("replaces duplicate ids and keeps words inside their cue", () => {
    const cues = normalizeCues(
      [
        cue("a", 0, 1, "one two", {
          words: [
            { text: "one", start: -1, end: 0.4 },
            { text: "two", start: 0.5, end: 9 },
          ],
        }),
        cue("a", 2, 3),
      ],
      ids(),
    );
    expect(cues.map((item) => item.id)).toEqual(["a", "n1"]);
    expect(cues[0]!.words).toEqual([
      { text: "one", start: 0, end: 0.4 },
      { text: "two", start: 0.5, end: 1 },
    ]);
  });

  it("normalises content and style for old or hand-written projects", () => {
    const content = normalizeCaptionsContent({
      cues: [cue("a", 0, 1)],
      style: { size: "huge", placement: "sideways", fill: "red", maxLines: 99 },
      language: "en-US",
      extra: 1,
    });
    expect(content.style.size).toBe(54);
    expect(content.style.placement).toBe("bottom");
    expect(content.style.fill).toBe("#FFFFFF");
    expect(content.style.maxLines).toBe(6);
    expect(content.language).toBe("en-US");
    expect(content.extra).toBe(1);
    expect(normalizeCaptionsContent(undefined).cues).toEqual([]);
  });
});

describe("lookups", () => {
  const cues = Array.from({ length: 2000 }, (_, index) =>
    cue(`c${index}`, index, index + 0.8),
  );
  it("finds the active cue by binary search", () => {
    expect(cueIndexAt(cues, 0)).toBe(0);
    expect(cueIndexAt(cues, 0.85)).toBe(-1);
    expect(cueIndexAt(cues, 1500.5)).toBe(1500);
    expect(cueIndexAt(cues, 99999)).toBe(-1);
  });
  it("returns the cues intersecting a range", () => {
    expect(cueRange(cues, 10.9, 13.1)).toEqual([11, 14]);
    expect(cueRange(cues, -5, 0.1)).toEqual([0, 1]);
    expect(cueRange(cues, 5000, 6000)).toEqual([2000, 2000]);
  });
});

describe("styles", () => {
  it("ships six presets that each normalise to themselves", () => {
    expect(CAPTION_PRESETS).toHaveLength(6);
    for (const preset of CAPTION_PRESETS)
      expect(normalizeCaptionStyle(presetStyle(preset.id))).toEqual(
        presetStyle(preset.id),
      );
  });
});
