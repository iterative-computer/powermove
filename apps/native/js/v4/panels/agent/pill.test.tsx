import { test, expect } from "bun:test";
import { createRoot, type Commit } from "../../src";
import { AgentView } from "./view";
import { fixture, states, withRows } from "./fixtures";
import { pillState, SHOW_AFTER_MS, turnPhase } from "./pill";
import type { Action, Publication, Row } from "./contract";

function mount() {
  const commits: Commit[] = [];
  const root = createRoot(async (commit) => {
    commits.push(structuredClone(commit));
    return { accepted: true, revision: commit.baseRevision + 1 };
  });
  return { root, commits };
}
function assertWire(commits: Commit[]) {
  const result = Bun.spawnSync([process.env.PM_UI_KIT_WIRE!], {
    stdin: new TextEncoder().encode(commits.map((c) => JSON.stringify(c)).join("\n") + "\n"),
  });
  expect(result.exitCode).toBe(0);
  for (const line of result.stdout.toString().trim().split("\n")) {
    const row = JSON.parse(line);
    expect(row.accepted).toBe(true);
    expect(row.diagnostics).toEqual([]);
    expect(row.wireDiagnostics).toEqual([]);
    expect(row.accessibilityNodes).toBe(Object.keys(row.nodes).length);
  }
}
type Root = ReturnType<typeof mount>["root"];
const pill = (root: Root) => root.inspect().nodes.find((n) => n.props.id === "agent-status-pill");
const glass = (root: Root) => (pill(root)?.props.metadata as any)?.glassPill;
const byId = (root: Root, id: string) => root.inspect().nodes.find((n) => n.props.id === id)!;
const user: Row = { id: "history:u", commandId: "history:u", chosen: {}, open: false, value: { role: "user", text: "Trim the second attempt" } };
const live = (kind: string, extra: Record<string, unknown> = {}): Row => ({
  id: `live:${kind}`, commandId: kind, chosen: {}, open: false, value: { id: kind, kind, ...extra } as any,
});
function running(rows: Row[], elapsedMs: number | null): Publication {
  const p = withRows([user, ...rows]);
  p.snapshot.runId = "run";
  p.snapshot.elapsedMs = elapsedMs;
  return p;
}

test("the phase is the turn's: starting, thinking, working, writing, waiting on the person, stopping", () => {
  const p = running([], 0);
  expect(turnPhase(p.snapshot, p.native, false)).toBe("Starting…");
  p.snapshot.activity = "Continuing…";
  expect(turnPhase(p.snapshot, p.native, false)).toBe("Continuing");
  for (const [kind, phase] of [["thought", "Thinking"], ["tool", "Working"], ["text", "Writing"], ["question", "Waiting for you"]]) {
    const q = running([live("tool", { status: "done" }), live(kind!)], 0);
    expect(turnPhase(q.snapshot, q.native, false)).toBe(phase);
  }
  p.snapshot.stopping = true;
  expect(turnPhase(p.snapshot, p.native, false)).toBe("Stopping…");
});

test("one clock: the pill says the turn's elapsed time, never a step's", () => {
  const p = running([live("tool", { status: "running", durationMs: 2_000 })], 34_400);
  expect(pillState(p.snapshot, p.native, { starting: false, shown: true, away: false })).toEqual({
    label: "Working · 34s", detail: "", tone: null, lead: "spinner", stacked: false, buttons: [],
  });
  expect(pillState(p.snapshot, p.native, { starting: false, shown: false, away: false })).toBeNull();
  expect(pillState(fixture().snapshot, p.native, { starting: false, shown: true, away: false })).toBeNull();
});

test("the pill shows after 400 ms of work, ticks in place and is gone the moment the turn ends", async () => {
  const { root, commits } = mount();
  const p = running([live("thought")], 0);
  const render = () => root.render(<AgentView publication={p} send={() => {}} />);
  await render();
  expect(pill(root)).toBeUndefined();
  // Room is kept from the turn's start, so nothing in the transcript jumps:
  // the pill's row and one for the composer's hint row under it.
  expect(byId(root, "agent-pill-room").children).toHaveLength(2);
  await new Promise((resolve) => setTimeout(resolve, SHOW_AFTER_MS + 30));
  await root.flush();
  expect(pill(root)?.props.label).toBe("Thinking · 0s");
  const id = pill(root)!.id;
  p.snapshot.elapsedMs = 18_000;
  p.snapshot.rows.items.push(live("text", { text: "Here’s how I’d tighten it" }));
  p.snapshot.rows.count = p.snapshot.rows.range[1] = p.snapshot.rows.items.length;
  p.sequence++;
  await render();
  expect(pill(root)?.id).toBe(id);
  expect(glass(root)).toEqual({ label: "Writing · 18s", detail: "", tone: null, lead: "spinner", stacked: false });
  // The transcript keeps no timer row of its own.
  expect(root.inspect().nodes.some((n) => String(n.props.label ?? "").startsWith("Working for"))).toBe(false);
  p.snapshot.runId = null;
  p.snapshot.elapsedMs = null;
  p.sequence++;
  await render();
  expect(pill(root)).toBeUndefined();
  expect(root.inspect().nodes.some((n) => n.props.id === "agent-pill-room")).toBe(false);
  assertWire(commits);
  root.dispose();
});

test("a panel opened mid-turn shows the pill at once", async () => {
  const { root } = mount();
  await root.render(<AgentView publication={running([live("tool", { status: "running" })], 62_000)} send={() => {}} />);
  expect(pill(root)?.props.label).toBe("Working · 1m 2s");
  root.dispose();
});

test("a stall grows the pill into an amber card whose buttons keep waiting or restart the turn", async () => {
  const { root, commits } = mount();
  const actions: Action[] = [];
  const p = running([live("text", { text: "I’ll trim the second attempt and then check the" })], 52_000);
  p.snapshot.stalled = { silentMs: 32_400 };
  p.snapshot.activity = "Still waiting on ChatGPT…";
  await root.render(<AgentView publication={p} send={(a) => { actions.push(a); }} />);
  expect(glass(root)).toEqual({
    label: "ChatGPT went quiet · 52s",
    detail: "No reply for 32s. The connection may have dropped. Your edits so far are safe.",
    tone: "warning",
    lead: "clock",
    stacked: true,
  });
  const items = root.inspect().nodes.filter((n) => (n.props.metadata as any)?.glassItem);
  expect(items.map((n) => (n.props.metadata as any).glassItem)).toEqual([
    { title: "Keep Waiting" },
    { title: "Restart Turn", symbol: "arrow.clockwise" },
  ]);
  await root.drive(byId(root, "agent-pill-keep-waiting").id, "click");
  await root.drive(byId(root, "agent-pill-restart").id, "click");
  expect(actions).toEqual([{ type: "keepWaiting" }, { type: "restartTurn" }]);
  expect(root.inspect().nodes.some((n) => n.props.label === "Still waiting on ChatGPT…")).toBe(false);
  assertWire(commits);
  // Cleared, it is the turn's pill again, with no buttons to press on a stale stall.
  p.snapshot.stalled = null;
  p.sequence++;
  await root.render(<AgentView publication={p} send={() => {}} />);
  expect(glass(root)?.label).toBe("Writing · 52s");
  expect(root.inspect().nodes.some((n) => (n.props.metadata as any)?.glassItem)).toBe(false);
  root.dispose();
});

test("scrolled up, the pill doubles as Latest; idle, it is Latest alone", async () => {
  const { root, commits } = mount();
  const actions: Action[] = [];
  const p = running([live("tool", { status: "running" })], 6_000);
  p.snapshot.rows.count = 400;
  const render = () => root.render(<AgentView publication={p} send={(a) => { actions.push(a); }} />);
  await render();
  await root.drive(byId(root, "agent-conversation").id, "scroll", { value: { away: true } });
  expect(glass(root)?.label).toBe("Working · 6s");
  const latest = byId(root, "agent-pill-latest");
  expect((latest.props.metadata as any).glassItem).toEqual({ title: "Latest", symbol: "chevron.down" });
  await root.drive(latest.id, "click");
  expect(actions).toEqual([{ type: "loadRows", direction: "latest" }]);
  expect(pill(root)?.props.label).toBe("Working · 6s");
  expect(root.inspect().nodes.some((n) => n.props.id === "agent-pill-latest")).toBe(false);
  p.snapshot.runId = null;
  p.snapshot.elapsedMs = null;
  p.sequence++;
  await render();
  expect(pill(root)).toBeUndefined();
  await root.drive(byId(root, "agent-conversation").id, "scroll", { value: { away: true } });
  expect(glass(root)).toEqual({ label: "", detail: "", tone: null, lead: null, stacked: false });
  expect(pill(root)?.props.label).toBe("Scroll to latest");
  assertWire(commits);
  root.dispose();
});

test("fixtures: the stalled state renders through the native wire", async () => {
  const { root, commits } = mount();
  await root.render(<AgentView publication={states.stalled!()} send={() => {}} />);
  expect(glass(root)?.tone).toBe("warning");
  assertWire(commits);
  root.dispose();
});
test("a slow start takes the turn's clock after a few seconds (PMV-11)", () => {
  const p = fixture();
  p.snapshot.runId = "run";
  p.snapshot.elapsedMs = 1_000;
  expect(pillState(p.snapshot, p.native, { starting: false, shown: true, away: false })?.label).toBe("Starting…");
  p.snapshot.elapsedMs = 12_000;
  expect(pillState(p.snapshot, p.native, { starting: false, shown: true, away: false })?.label).toBe("Starting · 12s");
});
test("the clock counts from the send, before the provider takes the run (PMV-11)", () => {
  const p = fixture();
  p.snapshot.runId = null;
  p.snapshot.elapsedMs = null;
  const at = (turnMs: number) =>
    pillState(p.snapshot, p.native, { starting: true, shown: true, away: false, turnMs })?.label;
  expect(at(1_000)).toBe("Starting…");
  expect(at(15_000)).toBe("Starting · 15s");
  p.snapshot.runId = "run";
  p.snapshot.elapsedMs = 0;
  expect(pillState(p.snapshot, p.native, { starting: false, shown: true, away: false, turnMs: 16_000 })?.label).toBe(
    "Starting · 16s",
  );
});
test("a stall names the provider as a failed turn does and keeps the turn's one clock (PMV-11)", () => {
  const p = fixture();
  p.snapshot.runId = "run";
  p.snapshot.elapsedMs = 41_000;
  p.snapshot.stalled = { silentMs: 23_000 };
  p.snapshot.catalog.providers = [["chatgpt", "Codex"]];
  expect(pillState(p.snapshot, p.native, { starting: false, shown: true, away: false })?.label).toBe(
    "Codex went quiet · 41s",
  );
});
