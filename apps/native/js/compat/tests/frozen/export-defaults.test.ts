// Frozen v1.2.0 core/export-defaults.test.ts; test-runner and module paths adapted.
import { describe, expect, it } from "bun:test";

import {
  clampExportScale,
  normalizeExportDefaults,
} from "../../src/legacy/export-defaults";

describe("normalizeExportDefaults", () => {
  it("fills every field for an empty project", () => {
    expect(normalizeExportDefaults(undefined, 25)).toEqual({
      format: "mp4",
      scale: 1,
      fps: 25,
      range: "work",
      quality: "high",
      mblur: true,
      audio: true,
      alpha: false,
    });
  });

  it("rejects unknown formats, qualities and ranges", () => {
    const result = normalizeExportDefaults({
      format: "mov",
      quality: "ultra",
      range: "clip",
      scale: "huge",
    });
    expect(result).toMatchObject({
      format: "mp4",
      quality: "high",
      range: "work",
      scale: 1,
    });
  });

  it("keeps arbitrary positive scales and clamps runaway ones", () => {
    expect(normalizeExportDefaults({ scale: 0.5208 }).scale).toBeCloseTo(
      0.5208,
    );
    expect(normalizeExportDefaults({ scale: 7 }).scale).toBe(7);
    expect(normalizeExportDefaults({ scale: 900 }).scale).toBe(16);
    expect(normalizeExportDefaults({ scale: -2 }).scale).toBe(1);
    expect(clampExportScale(0, 2)).toBe(2);
    expect(clampExportScale(0.001)).toBe(0.01);
  });

  it("keeps valid stored choices and clamps the frame rate", () => {
    expect(
      normalizeExportDefaults({
        format: "png",
        scale: 2,
        fps: 900,
        range: "all",
        quality: "max",
        mblur: false,
        audio: false,
        alpha: true,
      }),
    ).toEqual({
      format: "png",
      scale: 2,
      fps: 240,
      range: "all",
      quality: "max",
      mblur: false,
      audio: false,
      alpha: true,
    });
  });

  it("falls back to 30 fps when neither the value nor the project supplies one", () => {
    expect(normalizeExportDefaults({ fps: "soon" }, Number.NaN).fps).toBe(30);
  });
});

it("clamps the project frame rate when stored fps is absent or invalid", () => {
  expect(normalizeExportDefaults({}, 900).fps).toBe(240);
  expect(normalizeExportDefaults({ fps: -1 }, 900).fps).toBe(240);
});
