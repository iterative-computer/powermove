import { test, expect } from "bun:test";
import { createHash } from "node:crypto";
import {
  mkdtempSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { initial, sample } from "../aero";
import { mirrorProject } from "./project";
test("both local devices get the saved project and verified media, respect pause, and keep the last complete copy", () => {
  const profile = mkdtempSync(join(tmpdir(), "aero-mirror-"));
  try {
    const root = join(profile, "demo");
    const file = "project." + sample + ".json";
    const media = join("media", "retained");
    mkdirSync(join(profile, media), { recursive: true });
    mkdirSync(join(profile, "store"));
    const digest = createHash("sha256").update("film").digest("hex");
    const proj = {
      id: sample,
      assets: { a: { originalVersion: "v1" } },
      nativeMediaVersions: { originals: { v1: { sha256: digest } } },
      comps: { alternate: {} },
      name: "one",
    };
    const save = () =>
      writeFileSync(join(profile, "store", file), JSON.stringify({ proj }));
    save();
    const copy = (device: string) =>
      JSON.parse(
        readFileSync(join(root, "replicas", device, "store", file), "utf8"),
      ).proj;
    writeFileSync(join(profile, media, digest), "film");
    const first = mirrorProject(profile, root, initial().projectSync);
    expect(first).toMatchObject({
      files: 1,
      compositions: 2,
      status: "Synced",
    });
    for (const device of ["iPad", "iPhone"]) {
      expect(copy(device)).toEqual(proj);
      expect(
        readFileSync(join(root, "replicas", device, media, digest), "utf8"),
      ).toBe("film");
    }
    proj.name = "two";
    save();
    mirrorProject(profile, root, {
      ...first,
      enabled: false,
      status: "Paused",
    });
    expect(copy("iPad").name).toBe("one");
    const next = mirrorProject(profile, root, first);
    expect(next.hash).not.toBe(first.hash);
    expect(copy("iPhone").name).toBe("two");
    const invalid = "e".repeat(64);
    proj.nativeMediaVersions.originals.v1.sha256 = invalid;
    proj.name = "three";
    save();
    writeFileSync(join(profile, media, invalid), "corrupt");
    expect(mirrorProject(profile, root, next).status).toContain("Waiting");
    expect(copy("iPhone").name).toBe("two");
    expect(copy("iPad").name).toBe("two");
  } finally {
    rmSync(profile, { recursive: true, force: true });
  }
});
