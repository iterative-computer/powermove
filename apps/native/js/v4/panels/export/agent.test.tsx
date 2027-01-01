import { expect, test } from "bun:test";
import catalog from "../../../../crates/mcp/fixtures/studio3d-native-catalog.json";
import { createRoot, type Commit } from "../../src";
import { fixture, initial } from "./fixtures";
import { ExportSheet } from "./panel";
import type { Options } from "./model";
import { fields } from "./spec";

/** What an agent may set in `export_video`. */
const agent = (
  catalog.tools.find((t) => t.name === "export_video") as {
    inputSchema: { properties: Record<string, any> };
  }
).inputSchema.properties;

/** Sheet options an agent sets under another name. */
const renamed: Record<string, string> = {
  mblur: "motionBlur",
  // The sheet's reduced size is a 3D render scale of 0.75.
  studioReducedSize: "studioRenderScale",
};
/** Choices an agent makes another way: a custom size by `width` and `height`,
 * the composition's own 3D quality by leaving the field out. */
const otherwise: Record<string, string> = {
  scale: "custom",
  studioQuality: "composition",
};
const CONTROLS = ["pop-up-button", "switch", "number-field", "text-field"];
/** The sheet's presets fill in the other options; they are none themselves. */
const presets = ["preset", "presetName"];

/** Every option the sheet shows for a video with captions, HDR and 3D, with
 * its choices: a new row lands here by itself, and fails below until the
 * agent has it too. */
const sheet = new Map<string, string[]>();
for (const options of [
  { format: "prores" },
  { format: "mp4", scale: "custom" },
  { format: "mp4", dynamicRange: "hlg" },
  { format: "webm" },
] as Partial<Options>[]) {
  const seed = initial();
  Object.assign(seed.options, options);
  Object.assign(seed.project!, {
    hdr: true,
    studio: { saved: "Final", preset: "final" },
  });
  const f = fixture(seed);
  f.model.open = true;
  f.model.more = true;
  const root = createRoot(async (commit: Commit) => ({
    accepted: true,
    revision: commit.baseRevision + 1,
  }));
  await root.render(<ExportSheet model={f.model} anchor={0} />);
  for (const { props } of root.inspect().nodes) {
    const key = String(props.id ?? "").match(/^export\.(\w+)$/)?.[1];
    if (!key || !CONTROLS.includes(props["data-pm-component"] as string))
      continue;
    const choices = (props.options as { v: unknown }[] | undefined) ?? [];
    sheet.set(
      key,
      choices.map((o) => String(o.v)),
    );
  }
  await root.dispose();
}
for (const key of presets) sheet.delete(key);
/** The Format row says an MP4's codec too, which is an agent's `codec`. */
sheet.set("format", [...new Set(sheet.get("format"))].filter((v) => v !== "hevc"));
sheet.set("codec", ["h264", "hevc"]);

test("every option a person has in the sheet for a video is an export_video field", () => {
  expect(
    [...sheet.keys()].filter((key) => !((renamed[key] ?? key) in agent)),
  ).toEqual([]);
  // The rows of every video format are among them.
  for (const format of ["prores", "mp4", "webm"] as const)
    for (const field of fields[format])
      expect([...sheet.keys()]).toContain(field);
});

test("export_video offers every choice the sheet does", () => {
  const free: string[] = [];
  for (const [key, choices] of sheet) {
    const offered = agent[key]?.enum ?? agent[key]?.oneOf?.[0]?.enum;
    if (offered)
      expect(choices.filter((v) => v !== otherwise[key]).sort(), key).toEqual(
        offered.map(String).sort(),
      );
    else if (choices.length) free.push(key);
  }
  // A frame rate is any number to an agent.
  expect(free).toEqual(["fps"]);
});
