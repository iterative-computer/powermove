import { test, expect } from "bun:test";
import {
  branchChange,
  conflicts,
  initial,
  original,
  overview,
  statusOf,
  update,
} from "./aero";
import { bounds } from "./web/capture";

test("offline edits are separate, and the owner has to choose the conflicting title size", () => {
  const s = initial();
  expect(conflicts(s.branches[0], original)).toEqual(["size"]);
  expect(() => update(s, { type: "merge", id: "ipad", choices: {} })).toThrow();
  const m = update(s, {
    type: "merge",
    id: "ipad",
    choices: { size: false },
    fromWeb: true,
  });
  expect(m.history[0].cut).toEqual({ ...original, position: 216 });
  expect(m.history[0].remote).toBe(true);
  expect(m.history[1].cut).toEqual(original);
  const local = update(m, {
    type: "sync",
    backup: { ...original, title: "Unsaved Mac work" },
  });
  expect(local.history[1].cut.title).toBe("Unsaved Mac work");
  expect(local.history.some((v) => v.remote)).toBe(false);
  expect(() =>
    update(m, { type: "merge", id: "ipad", choices: { size: true } }),
  ).toThrow();
});
test("private changes after submission stay out of the owner's merge", () => {
  const s = update(initial(), {
    type: "edit",
    id: "ipad",
    cut: { ...original, title: "Private", size: 64 },
  });
  const m = update(s, { type: "merge", id: "ipad", choices: { size: true } });
  expect(m.history[0].cut).toMatchObject({ size: 92, title: original.title });
});
test("a requested change needs a fresh submission", () => {
  let s = update(initial(), {
    type: "request",
    id: "ipad",
    message: "Lower, please",
  });
  expect(() =>
    update(s, { type: "merge", id: "ipad", choices: { size: false } }),
  ).toThrow();
  expect(() => update(s, { type: "suggest", id: "ipad" })).toThrow();
  s = update(s, {
    type: "edit",
    id: "ipad",
    cut: { ...original, position: 338 },
  });
  s = update(s, { type: "suggest", id: "ipad" });
  expect(s.branches[0].previous?.position).toBe(216);
  expect(s.branches[0].submitted?.position).toBe(338);
});
test("project sync can pause without changing the project or its history", () => {
  const paused = update(initial(), { type: "projectSync", enabled: false });
  expect(paused.projectSync.status).toBe("Paused");
  expect(paused.history[0].cut).toEqual(original);
  expect(
    update(paused, { type: "projectSync", enabled: true }).projectSync.status,
  ).toBe("Syncing");
});
test("capture handles a reversed drag and a full-window click", () => {
  expect(bounds(500, 300, 140, 120, 720, 560)).toEqual({
    x: 140,
    y: 120,
    w: 360,
    h: 180,
  });
  expect(bounds(12, 30, 12, 30, 720, 560)).toEqual({
    x: 0,
    y: 0,
    w: 720,
    h: 560,
  });
});
test("desktop suggestions submit the edited title and leave Main untouched until approved", () => {
  const edit = { ...original, position: 320 };
  const s = update(initial(), {
    type: "suggest",
    id: "placement",
    comments: [{ id: "frame-comment", frame: 80, text: "Clear the runner" }],
    cut: edit,
  });
  expect(s.notes[0]).toMatchObject({
    branchId: "placement",
    frame: 80,
    text: "Clear the runner",
  });
  expect(s.branches.find((b) => b.id === "placement")?.submitted).toEqual(edit);
  expect(s.history[0].cut).toEqual(original);
  expect(
    update(s, { type: "merge", id: "placement", choices: {} }).history[0].cut,
  ).toEqual(edit);
});

test("submitting a branch needs no message and rejects invalid comments atomically", () => {
  const s = initial();
  const submission = { type: "suggest" as const, id: "placement" };
  expect(update(s, submission).notes).toEqual(s.notes);
  expect(() =>
    update(s, {
      ...submission,
      comments: [{ id: "invalid", text: "Past the end", frame: 999 }],
    }),
  ).toThrow();
  expect(s.branches[1].status).toBe("Private");
  expect(() =>
    update(s, {
      type: "comment",
      note: { ...s.notes[0], id: "leak", branchId: "placement" },
    }),
  ).toThrow();
});

test("accepting a comment's change edits Main, and reopening it puts Main back", () => {
  const note = (s: ReturnType<typeof initial>) =>
    s.notes.find((n) => n.id === "title")!;
  const s = initial();
  expect(overview(note(s).change!)).toEqual([
    { key: "position", title: "Move title up", from: "948 px", to: "820 px" },
  ]);
  // The title moved on this Mac since the comment was written.
  const backup = { ...original, position: 900 };
  const yes = update(s, {
    type: "decide",
    id: "title",
    status: "resolved",
    cut: { ...backup, position: 820 },
    backup,
  });
  expect(statusOf(note(yes))).toBe("resolved");
  expect(note(yes).applied).toEqual({ position: 900 });
  expect(yes.history[0]).toMatchObject({
    name: "Move title up",
    cut: { position: 820 },
  });
  expect(yes.history[1].cut).toEqual(backup);
  const back = update(yes, {
    type: "decide",
    id: "title",
    status: "open",
    cut: backup,
  });
  expect(statusOf(note(back))).toBe("open");
  expect(back.history[0].cut.position).toBe(900);
});
test("denying leaves Main alone, and the website cannot apply a change", () => {
  const s = initial();
  const no = update(s, { type: "decide", id: "title", status: "denied" });
  expect(statusOf(no.notes.find((n) => n.id === "title")!)).toBe("denied");
  expect(no.history).toEqual(s.history);
  expect(() =>
    update(s, { type: "resolve", id: "title", resolved: true }),
  ).toThrow("Review this change");
  expect(() =>
    update(s, { type: "decide", id: "title", status: "resolved" }),
  ).toThrow("Review this change");
});
test("a submitted branch is a revision that can be denied, reopened and merged", () => {
  let s = initial();
  const ipad = () => s.branches.find((b) => b.id === "ipad")!;
  expect(overview(branchChange(ipad(), original)).map((d) => d.title)).toEqual([
    "Move title up",
    "Shrink title",
  ]);
  const decide = (status: "open" | "denied") =>
    update(s, { type: "decide", branch: true, id: "ipad", status });
  s = decide("denied");
  expect(statusOf(ipad())).toBe("denied");
  s = decide("open");
  s = update(s, { type: "merge", id: "ipad", choices: { size: true } });
  expect(statusOf(ipad())).toBe("resolved");
  expect(ipad().applied).toEqual({ position: 948, size: 108 });
  s = update(s, {
    type: "decide",
    branch: true,
    id: "ipad",
    status: "open",
    cut: original,
  });
  expect(statusOf(ipad())).toBe("open");
  expect(s.history[0].cut).toEqual(original);
});
