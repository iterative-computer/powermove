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
    const project = join(profile, "recovery-files", sample + ".pmv");
    if (existsSync(project)) return mirrorFile(project, root, previous);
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

// File-backed projects are self-contained. Verify the committed PMV4 index
// and records before replacing either device's last known good file.
function mirrorFile(
  path: string,
  root: string,
  previous: ProjectSync,
): ProjectSync {
  if (statSync(path).size > 32 * 1024 * 1024)
    return { ...previous, status: "Preview size limit" };
  const bytes = readFileSync(path);
  const digest = (data: Buffer) =>
    createHash("sha256").update(data).digest("hex");
  const hash = digest(bytes);
  if (previous.hash === hash && previous.status === "Synced") return previous;
  const footer = bytes.subarray(-64);
  const start = footer.readDoubleLE(8);
  const length = footer.readUInt32LE(16);
  if (
    bytes.toString("ascii", 0, 5) !== "PMV4\n" ||
    footer.toString("ascii", 0, 8) !== "PMV4END\n" ||
    !Number.isSafeInteger(start) ||
    start < 5 ||
    start + length !== bytes.length - 64
  )
    throw Error("Incomplete file");
  const index = bytes.subarray(start, start + length);
  if (digest(index) !== footer.subarray(32).toString("hex"))
    throw Error("Invalid index");
  const { version, document, media } = JSON.parse(index.toString());
  if (version !== 4 || !Array.isArray(media)) throw Error("Invalid project");
  function record({
    offset,
    length,
    sha256,
  }: {
    offset: number;
    length: number;
    sha256: string;
  }) {
    if (
      !Number.isSafeInteger(offset) ||
      !Number.isSafeInteger(length) ||
      offset < 5 ||
      length < 0 ||
      offset + length > start
    )
      throw Error("Invalid record");
    const contents = bytes.subarray(offset, offset + length);
    if (digest(contents) !== sha256) throw Error("Incomplete record");
    return contents;
  }
  const { proj } = JSON.parse(record(document).toString());
  if (proj.id !== sample) throw Error("Wrong project");
  media.forEach(record);
  for (const name of ["iPad", "iPhone"]) {
    const folder = join(root, "replicas", name);
    mkdirSync(folder, { recursive: true, mode: 0o700 });
    const target = join(folder, sample + ".pmv");
    writeFileSync(target + ".tmp", bytes, { mode: 0o600 });
    renameSync(target + ".tmp", target);
  }
  return {
    enabled: true,
    status: "Synced",
    hash,
    files: media.length,
    bytes: bytes.length,
    compositions: 1 + Object.keys(proj.comps ?? {}).length,
  };
}
