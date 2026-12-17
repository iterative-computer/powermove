import { state, withRows } from "./fixtures";
import type { Row, Publication } from "./contract";
const now = 1_000_000;
const r = (id: string, value: Row["value"], extra: Partial<Row> = {}): Row => ({ id, commandId: id.replace(/^(live|history):/, ""), chosen: {}, open: false, value, ...extra });
const ok = (label: string, changed: boolean) =>
  ({ ok: true, changed, trace: [{ index: 1, op: changed ? "timeline.trim" : "timeline.read", label, ok: true, durationMs: 120 }], changedLayerIds: [] });
const script = (id: string, label: string, status: string, t0: number, t1: number | null, changed = false, extra: Partial<Row> = {}) =>
  r(id, { id: id.split(":").pop()!, kind: "tool", toolName: "run_script", label: "Run script", detail: label, status, startedAt: t0, ...(t1 ? { endedAt: t1, effects: ok(label, changed), output: JSON.stringify(ok(label, changed)) } : {}) }, extra);
const user = (id: string, text: string, extra: object = {}) => r(id, { role: "user", text, ...extra });
const text = (id: string, t: string, extra: Partial<Row> = {}) => r(id, { kind: "text", text: t }, extra);
const docked = { presentation: "docked" as const, steering: "live" as const };
const ctx = { time: 8.2, clips: [{ id: "l1", name: "IMG_6472" }], selected: 1 };
const model = { provider: "chatgpt", model: "GPT-6.3 Astra", effort: "Medium", access: "auto", scope: "workspace" };
const catalog = { models: [["GPT-6.3 Astra", "GPT-6.3 Astra"]], providers: [["chatgpt", "ChatGPT"]], efforts: ["Low", "Medium", "High"] };
// An earlier, finished turn.
const t0 = { id: "t0", durationMs: 21_000, steering: false };
const earlier = [
  user("history:u0", "Find the strongest take of the handoff"),
  { ...script("history:t0/0:s0", "Watched the three takes", "completed", now, now + 9000), trace: t0 },
  { ...text("history:t0/1:x0", "IMG_6476 is the one: the cable lands in frame on the first try."), trace: t0 },
];
function pub(rows: Row[], s: object = {}, n: object = {}): Publication {
  const p = withRows(rows, { ...docked, ...n } as any);
  Object.assign(p.snapshot, { settings: model, catalog, context: ctx, threadTitle: "Check every clip" }, s);
  return p;
}
const ask = user("history:u1", "Check every clip before changing anything");
const clips = ["Statue", "Tree", "Bench", "Wall", "Cable", "Hands"];
const checked = (n: number, live = true) => clips.slice(0, n).map((c, i) =>
  script((live ? "live:" : "history:") + "c" + i, "Checked clip " + (i + 1) + " of 6 · " + c, "completed", now + i * 2000, now + i * 2000 + 1800));
export const states: Record<string, () => Publication> = {
  "1-empty": () => {
    const p = state({ settings: model, catalog, context: ctx } as any, docked);
    return p;
  },
  "2-working": () => pub([...earlier, ask,
    text("live:x1", "I’ll watch each clip in turn and only flag what needs work."),
    ...checked(3),
    text("live:x2", "The wall shot holds about a second too long; I’ll note it and move on."),
    ...checked(4).slice(3),
    script("live:c4", "Checking clip 5 of 6 · Cable", "running", now + 9000, null),
  ], { runId: "run", phase: "working", elapsedMs: 14_000 }),
  "3-steer": () => pub([...earlier, ask,
    text("live:x1", "I’ll watch each clip in turn and only flag what needs work."),
    ...checked(3),
    text("live:x2", "The wall shot holds about a second too long; I’ll note it and move on."),
    ...checked(5).slice(3),
    user("history:st1", "Keep the music under the voice", { steering: true }),
    script("live:c5", "Checking clip 6 of 6 · Hands", "running", now + 12000, null),
  ], { runId: "run", phase: "working", elapsedMs: 22_000, sendable: true,
    draft: { text: "Make the end card a beat longer", selection: [31, 31], armed: null },
    queue: [{ id: "q1", text: "Then tighten the end card", attachments: 0, editing: false }] }),
  "4-done": () => {
    const tr = { id: "t2", durationMs: 48_000, steering: false, runId: "run-2" };
    const p = pub([...earlier,
      user("history:u2", "Warm up the opening and add an end card"),
      { ...script("history:t2/0:a", "Watched the cut", "completed", now, now + 9000), trace: tr },
      { ...script("history:t2/1:b", "Warmed the opening", "completed", now + 9000, now + 15000, true), trace: tr },
      { ...script("history:t2/2:c", "Added the end card", "completed", now + 15000, now + 21000, true), trace: tr },
      { ...text("history:t2/3:x", "Warmed and softened the first shot, cut the repeated attempt by 1.6 s, and added the end card. Play from 0:00 to see the warmth come in."), trace: tr },
    ], { threadTitle: "Warm up the opening" });
    p.snapshot.changes = [{
      runId: "run-2", label: "Warm the opening", state: "applied", canUndo: true, canRedo: false, duration: 23.67,
      rows: [
        { layerId: "wash", name: "Warm wash", kind: "added", type: "solid", label: "violet", lines: ["Added Blur"], from: 0, to: 3 },
        { layerId: "c2", name: "IMG_6468", kind: "changed", type: "video", label: "teal", lines: ["Trimmed 1.6 s"], from: 6, to: 6 },
        { layerId: "title", name: "Charge anywhere.", kind: "added", type: "text", label: "blue", lines: [], from: 19, to: 23 },
      ],
      lanes: [],
    }] as any;
    return p;
  },
  "5-stall": () => pub([...earlier, user("history:u3", "Trim the second attempt"),
    script("live:s1", "Found the repeat at 0:06–0:09", "completed", now, now + 3000),
    text("live:x3", "I’ll trim the repeat at 0:06, then check the handoff after it"),
  ], { runId: "run", phase: "working", elapsedMs: 52_000, stalled: { silentMs: 34_000 }, threadTitle: "Trim the second attempt" }),
  "6-error": () => {
    const tr = { id: "t4", durationMs: 31_000, steering: false };
    return pub([...earlier, user("history:u4", "Grade every clip to match the opening"),
      { ...script("history:t4/0:g", "Graded Statue, Tree and Bench", "completed", now, now + 9000, true), trace: tr },
      { ...text("history:t4/1:x", "Grading went well on the first three; moving on to"), trace: tr },
      r("history:err", { role: "assistant", error: true, text: "We’re currently experiencing high demand, which may cause temporary errors. (request id req_7f3a91)" }),
    ], { threadTitle: "Grade every clip" });
  },
};
