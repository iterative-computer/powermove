import { expect, test } from "bun:test";
import {
  initialNotes,
  attachmentLimit,
  checkAttachments,
  mentionQuery,
  agentReference,
  timecode,
  type Project,
} from "./review";
const sample: Project = {
  project: "Pbgbvovy",
  time: 4,
  composition: { id: "Camhnuvy", name: "Main", fps: 30, duration: 15 },
  layers: [{ id: "headline", name: "Headline", type: "text" }],
};
test("sample threads remain confined to Launch Film / Main", () => {
  expect(initialNotes(sample)).toHaveLength(3);
  expect(initialNotes({ ...sample, project: "another" })).toEqual([]);
  expect(
    initialNotes({
      ...sample,
      composition: { ...sample.composition, id: "sky-title" },
    }),
  ).toEqual([]);
});
test("references resolve to stable layer IDs and time-coded feedback", () => {
  const notes = initialNotes(sample);
  expect(
    agentReference({ kind: "layer", id: "headline" }, sample, notes),
  ).toMatchObject({ kind: "layer", id: "headline", text: "Headline" });
  expect(
    agentReference({ kind: "comment", id: "title" }, sample, notes),
  ).toMatchObject({
    kind: "comment",
    author: "Rui",
    time: "0:09",
    frame: 270,
    layerId: "headline",
    text: notes[1]!.text,
  });
  expect(() =>
    agentReference({ kind: "layer", id: "missing" }, sample, notes),
  ).toThrow("unavailable");
});
test("picker trigger and subsecond time labels", () => {
  expect(mentionQuery("open @")).toBe("");
  expect(mentionQuery("email@site.com")).toBeUndefined();
  expect(mentionQuery("open @Head")).toBe("Head");
  expect(timecode(1925, 30)).toBe("1:04:05");
});

test("attachment limits apply to the whole draft", () => {
  expect(() => checkAttachments([{ size: attachmentLimit }])).not.toThrow();
  expect(() =>
    checkAttachments([{ size: attachmentLimit }, { size: 1 }]),
  ).toThrow("6 MB");
  expect(() => checkAttachments(Array(7).fill({ size: 1 }))).toThrow("6 files");
});
