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

test("file-backed sample mirrors the whole PMV4 and retains both copies if a media record is damaged", () => {
  const profile = mkdtempSync(join(tmpdir(), "aero-pmv-"));
  try {
    const root = join(profile, "demo");
    const directory = join(profile, "recovery-files");
    mkdirSync(directory);
    const name = sample + ".pmv",
      path = join(directory, name);
    const document = Buffer.from(
      JSON.stringify({ proj: { id: sample, comps: { other: {} } } }),
    );
    const media = Buffer.from("film");
    const digest = (data: Buffer) => createHash("sha256").update(data).digest();
    const item = (offset: number, data: Buffer) => ({
      offset,
      length: data.length,
      sha256: digest(data).toString("hex"),
    });
    const index = Buffer.from(
      JSON.stringify({
        version: 4,
        document: item(5, document),
        media: [item(5 + document.length, media)],
      }),
    );
    const footer = Buffer.alloc(64);
    footer.write("PMV4END\n");
    footer.writeDoubleLE(5 + document.length + media.length, 8);
    footer.writeUInt32LE(index.length, 16);
    digest(index).copy(footer, 32);
    const saved = Buffer.concat([
      Buffer.from("PMV4\n"),
      document,
      media,
      index,
      footer,
    ]);
    writeFileSync(path, saved);
    const next = mirrorProject(profile, root, initial().projectSync);
    expect(next).toMatchObject({ status: "Synced", files: 1, compositions: 2 });
    const broken = Buffer.from(saved);
    broken[5 + document.length] ^= 1;
    writeFileSync(path, broken);
    expect(mirrorProject(profile, root, next).status).toContain("Waiting");
    for (const device of ["iPhone", "iPad"])
      expect(readFileSync(join(root, "replicas", device, name))).toEqual(saved);
  } finally {
    rmSync(profile, { recursive: true, force: true });
  }
});
