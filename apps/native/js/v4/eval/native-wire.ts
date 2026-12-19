/** Test only: the native programs the panel tests talk to, built from the app's workspace. */
import { fileURLToPath } from "node:url";
import { join, resolve } from "node:path";

const workspace = fileURLToPath(new URL("../../../", import.meta.url));
const target = resolve(
  process.env.CARGO_TARGET_DIR ?? join(workspace, "target"),
);
const built = new Map<string, string>();

/**
 * The path of one crate's built example. Call it while a test file loads, so a
 * cold Rust build is never counted as interaction time.
 */
export function nativeExample(crate: string, example: string): string {
  const key = `${crate}/${example}`;
  const known = built.get(key);
  if (known) return known;
  const result = Bun.spawnSync(
    [
      "cargo",
      "build",
      "--locked",
      "-p",
      crate,
      "--example",
      example,
      "--target-dir",
      target,
    ],
    { cwd: workspace, stdout: "pipe", stderr: "pipe" },
  );
  if (result.exitCode !== 0) throw new Error(result.stderr.toString());
  const path = join(target, "debug/examples", example);
  built.set(key, path);
  return path;
}

/** The surface, kit and accessibility validator (`pm-surface`'s `wire` example). */
export const surfaceWire = () => nativeExample("pm-surface", "wire");

/** Sends every line to a native program and returns its answer to each. */
export function replay(
  lines: readonly unknown[],
  { program = surfaceWire(), webview = false } = {},
): any[] {
  const child = Bun.spawnSync([program], {
    stdin: new TextEncoder().encode(
      lines.map((line) => JSON.stringify(line) + "\n").join(""),
    ),
    stdout: "pipe",
    stderr: "pipe",
    env: { ...process.env, PM_SURFACE_WEBVIEW: webview ? "1" : "0" },
  });
  if (child.exitCode !== 0) throw new Error(child.stderr.toString());
  const answers = child.stdout
    .toString()
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line));
  if (answers.length !== lines.length)
    throw new Error(`${answers.length} answers to ${lines.length} lines`);
  return answers;
}

/** Each accessibility node of an answer, reduced to the fields a test records. */
export const accessibility = (answer: any, ...fields: string[]): any[] =>
  answer.accessibility.map((node: any) =>
    Object.fromEntries(fields.map((field) => [field, node[field]])),
  );
