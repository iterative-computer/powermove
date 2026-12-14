import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  renameSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { createHash } from "node:crypto";
import { sample, type ProjectSync } from "../aero";

// Simulate two independent devices locally. The host's saved document is
// read-only. Each replica gets its own store and content-addressed originals.
export function mirrorProject(
  profile: string,
  root: string,
  previous: ProjectSync,
): ProjectSync {
  if (!previous.enabled) return previous;
  try {
    const source = join(profile, "store", "project." + sample + ".json");
    const bytes = readFileSync(source);
    const hash = createHash("sha256").update(bytes).digest("hex");
    if (previous.hash === hash && previous.status === "Synced") return previous;
    const { proj } = JSON.parse(bytes.toString());
    if (proj.id !== sample) throw Error();
    const originals = proj.nativeMediaVersions?.originals ?? {};
    const assets = Object.values(proj.assets) as { originalVersion: string }[];
    const files = new Set<string>();
    for (const asset of assets) {
      const digest = originals[asset.originalVersion]?.sha256;
      if (typeof digest !== "string" || !/^[a-f0-9]{64}$/.test(digest))
        throw Error();
      files.add(digest);
    }
    let total = bytes.length;
    for (const digest of files)
      total += statSync(join(profile, "media", "retained", digest)).size;
    if (total > 32 * 1024 * 1024)
      return { ...previous, status: "Preview size limit" };
    for (const name of ["iPad", "iPhone"]) {
      const device = join(root, "replicas", name);
      const media = join(device, "media", "retained");
      mkdirSync(media, { recursive: true, mode: 0o700 });
      mkdirSync(join(device, "store"), { recursive: true, mode: 0o700 });
      for (const digest of files) {
        const destination = join(media, digest);
        if (existsSync(destination)) continue;
        const src = join(profile, "media", "retained", digest);
        if (
          createHash("sha256").update(readFileSync(src)).digest("hex") !==
          digest
        )
          throw Error();
        copyFileSync(src, destination + ".tmp");
        renameSync(destination + ".tmp", destination);
      }
      // Publish only after every referenced original is present.
      const output = join(device, "store", "project." + sample + ".json");
      writeFileSync(output + ".tmp", bytes, { mode: 0o600 });
      renameSync(output + ".tmp", output);
    }
    return {
      enabled: true,
      status: "Synced",
      hash,
      files: files.size,
      bytes: total,
      compositions: 1 + Object.keys(proj.comps ?? {}).length,
    };
  } catch {
    return { ...previous, status: "Waiting for project or media" };
  }
}
