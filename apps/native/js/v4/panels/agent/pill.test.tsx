import { test, expect, setSystemTime } from "bun:test";
import { createRoot, type Commit } from "../../src";
import { replay } from "../../eval/native-wire";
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
  for (const row of replay(commits)) {
    expect(row.accepted).toBe(true);
    expect(row.diagnostics).toEqual([]);
    expect(row.wireDiagnostics).toEqual([]);
    expect(row.accessibility).toHaveLength(Object.keys(row.nodes).length);
  }
}
type Root = ReturnType<typeof mount>["root"];
const pill = (root: Root) => root.inspect().nodes.find((n) => n.props.id === "agent-status-pill");
const glass = (root: Root) => (pill(root)?.props.metadata as any)?.glassPill;
const line = (root: Root) => root.inspect().nodes.find((n) => n.props.id === "agent-live");
const stall = (root: Root) => root.inspect().nodes.find((n) => n.props.id === "agent-stalled");
const clock = (root: Root) =>
  String(root.inspect().nodes.find((n) => String(n.props.id ?? "").startsWith("work-"))?.props.label ?? "").split(",")[0];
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
  for (const [kind, phase, status] of [["thought", "Thinking"], ["tool", "Working"], ["text", "Writing"], ["question", "Waiting for you", "open"], ["question", "Working", "answered"]]) {
    const q = running([live("tool", { status: "done" }), live(kind!, status ? { status } : {})], 0);
    expect(turnPhase(q.snapshot, q.native, false)).toBe(phase!);
  }
  p.snapshot.stopping = true;
  expect(turnPhase(p.snapshot, p.native, false)).toBe("Stopping…");
});

test("the status after a direction does not repeat the agent’s last paragraph", () => {
  const text = "I’m checking the timeline.";
  const p = running([
    { ...live("text", { text }), id: "history:t/step-0" },
    { ...user, id: "history:d", value: { role: "user", text: "Keep going", steering: true } },
  ], 8_000);
  p.snapshot.activity = text;
  expect(turnPhase(p.snapshot, p.native, false)).toBe("Working");
  p.snapshot.activity = "Checking the last frame";
  expect(turnPhase(p.snapshot, p.native, false)).toBe("Checking the last frame");
});

test("one clock: the turn's row counts its elapsed time, never a step's", async () => {
  const { root } = mount();
  await root.render(
    <AgentView publication={running([live("tool", { status: "running", label: "Trim clip", durationMs: 2_000 })], 34_400)} send={() => {}} />,
  );
  expect(line(root)?.props.label).toBe("Trim clip");
  expect(clock(root)).toBe("Working for 34s");
  expect(root.inspect().nodes.some((n) => n.text === "2s")).toBe(false);
  root.dispose();
});

test("the live line shows after 400 ms of work, changes in place and is gone the moment the turn ends", async () => {
  const { root, commits } = mount();
  const p = running([live("thought")], 0);
  const render = () => root.render(<AgentView publication={p} send={() => {}} />);
  await render();
  expect(line(root)).toBeUndefined();
  await new Promise((resolve) => setTimeout(resolve, SHOW_AFTER_MS + 30));
  await root.flush();
  expect(line(root)?.props.label).toBe("Thinking");
  const id = line(root)!.id;
  p.snapshot.elapsedMs = 18_000;
  p.snapshot.rows.items.push(live("text", { text: "Here’s how I’d tighten it" }));
  p.snapshot.rows.count = p.snapshot.rows.range[1] = p.snapshot.rows.items.length;
  p.sequence++;
  await render();
  expect(line(root)?.id).toBe(id);
  expect(line(root)?.props.label).toBe("Writing");
  expect(clock(root)).toBe("Working for 18s");
  // It is the transcript's last line, and no capsule floats over it.
  const list = byId(root, "agent-conversation");
  const all = root.inspect().nodes;
  const last = (n: (typeof all)[number]): number => n.children.length ? last(all.find((c) => c.id === n.children.at(-1))!) : n.id;
  expect(last(list)).toBe(last(line(root)!));
  expect(pill(root)).toBeUndefined();
  p.snapshot.runId = null;
  p.snapshot.elapsedMs = null;
  p.sequence++;
  await render();
  expect(line(root)).toBeUndefined();
  assertWire(commits);
  root.dispose();
});

test("a panel opened mid-turn shows the live line at once", async () => {
  const { root } = mount();
  await root.render(<AgentView publication={running([live("tool", { status: "running", label: "Trim clip" })], 62_000)} send={() => {}} />);
  expect(line(root)?.props.label).toBe("Trim clip");
  expect(clock(root)).toBe("Working for 1m 2s");
  root.dispose();
});

test("a stall becomes an in-flow notice whose buttons keep waiting or restart the turn", async () => {
  const { root, commits } = mount();
  const actions: Action[] = [];
  const p = running([live("text", { text: "I’ll trim the second attempt and then check the" })], 52_000);
  p.snapshot.stalled = { silentMs: 32_400 };
  p.snapshot.activity = "Still waiting on ChatGPT…";
  await root.render(<AgentView publication={p} send={(a) => { actions.push(a); }} />);
  expect(stall(root)?.props.role).toBe("alert");
  expect(stall(root)?.props.label).toBe(
    "No reply from ChatGPT for 32s. The connection may have dropped. Your edits so far are safe.",
  );
  expect(line(root)).toBeUndefined();
  expect(pill(root)).toBeUndefined();
  await root.drive(byId(root, "agent-keep-waiting").id, "click");
  await root.drive(byId(root, "agent-restart-turn").id, "click");
  expect(actions).toEqual([{ type: "keepWaiting" }, { type: "restartTurn" }]);
  expect(root.inspect().nodes.some((n) => n.props.label === "Still waiting on ChatGPT…")).toBe(false);
  assertWire(commits);
  // Cleared, it is the turn's live line again, with no buttons to press on a stale stall.
  p.snapshot.stalled = null;
  p.sequence++;
  await root.render(<AgentView publication={p} send={() => {}} />);
  expect(line(root)?.props.label).toBe("Writing");
  expect(stall(root)).toBeUndefined();
  expect(root.inspect().nodes.some((n) => n.props.id === "agent-keep-waiting")).toBe(false);
  root.dispose();
});

test("scrolling away shows only the down chevron, working or idle", async () => {
  const { root, commits } = mount();
  const actions: Action[] = [];
  const p = running([live("tool", { status: "running" })], 6_000);
  p.snapshot.rows.count = 400;
  const render = () => root.render(<AgentView publication={p} send={(a) => { actions.push(a); }} />);
  await render();
  expect(pill(root)).toBeUndefined();
  await root.drive(byId(root, "agent-conversation").id, "scroll", { value: { away: true } });
  expect(glass(root)).toEqual({ label: "", detail: "", tone: null, lead: null, stacked: false });
  expect(pill(root)?.props.label).toBe("Scroll to latest");
  const latest = byId(root, "agent-pill-latest");
  expect(latest.props.label).toBe("Scroll to latest");
  expect(latest.props.title).toBe("Scroll to latest");
  expect((latest.props.metadata as any).glassItem).toEqual({ symbol: "chevron.down" });
  const children = root.inspect().nodes.filter((n) => latest.children.includes(n.id));
  expect(children.map((n) => n.props.metadata?.symbol)).toEqual(["chevron.down"]);
  await root.drive(latest.id, "click");
  expect(actions).toEqual([{ type: "loadRows", direction: "latest" }]);
  p.snapshot.runId = null;
  p.snapshot.elapsedMs = null;
  p.sequence++;
  await render();
  await root.drive(byId(root, "agent-conversation").id, "scroll", { value: { away: true } });
  expect(pill(root)?.props.label).toBe("Scroll to latest");
  await root.drive(byId(root, "agent-conversation").id, "scroll", { value: { away: false } });
  expect(pill(root)).toBeUndefined();
  assertWire(commits);
  root.dispose();
});

test("the capsule is Latest or nothing", () => {
  expect(pillState(false)).toBeNull();
  expect(pillState(true)?.buttons.map((b) => b.action)).toEqual(["latest"]);
});

test("fixtures: the stalled state renders through the native wire", async () => {
  const { root, commits } = mount();
  await root.render(<AgentView publication={states.stalled!()} send={() => {}} />);
  expect(stall(root)).toBeDefined();
  assertWire(commits);
  root.dispose();
});

test("a slow start takes the turn's clock after a few seconds (PMV-11)", async () => {
  const { root } = mount();
  const p = fixture();
  p.snapshot.runId = "run";
  p.snapshot.elapsedMs = 1_000;
  await root.render(<AgentView publication={p} send={() => {}} />);
  expect(line(root)?.props.label).toBe("Starting…");
  p.snapshot.elapsedMs = 12_000;
  p.sequence++;
  await root.render(<AgentView publication={p} send={() => {}} />);
  expect(line(root)?.props.label).toBe("Starting, 12s");
  root.dispose();
});

test("the clock counts from the send, before the provider takes the run (PMV-11)", async () => {
  const { root } = mount();
  const p = fixture();
  p.snapshot.runId = null;
  p.snapshot.elapsedMs = null;
  p.snapshot.draft.text = "Start slowly";
  p.snapshot.sendable = true;
  try {
    const render = () => root.render(<AgentView publication={p} send={() => new Promise<void>(() => {})} />);
    await render();
    const before = Date.now();
    await root.drive(byId(root, "agent-send").id, "click");
    const start = Date.now();
    expect(start - before).toBeLessThan(500);
    await new Promise((resolve) => setTimeout(resolve, SHOW_AFTER_MS + 30));
    await root.flush();
    expect(line(root)?.props.label).toBe("Starting…");
    setSystemTime(new Date(start + 15_000));
    p.sequence++;
    await render();
    expect(line(root)?.props.label).toBe("Starting, 15s");
    // The run begins: its clock starts at 0, the turn's never jumps back.
    p.snapshot.runId = "run";
    p.snapshot.elapsedMs = 0;
    setSystemTime(new Date(start + 16_000));
    p.sequence++;
    await render();
    expect(line(root)?.props.label).toBe("Starting, 16s");
  } finally {
    setSystemTime();
    root.dispose();
  }
});

test("a stall names the provider as a failed turn does (PMV-11)", async () => {
  const { root } = mount();
  const p = fixture();
  p.snapshot.runId = "run";
  p.snapshot.elapsedMs = 41_000;
  p.snapshot.stalled = { silentMs: 23_000 };
  p.snapshot.catalog.providers = [["chatgpt", "Codex"]];
  await root.render(<AgentView publication={p} send={() => {}} />);
  expect(String(stall(root)?.props.label)).toStartWith("No reply from Codex for 23s.");
  root.dispose();
});

test("a direction sent mid-turn keeps the live line working, on the turn's clock", async () => {
  const { root } = mount();
  const p = running([live("tool", { status: "running", label: "Check clip 7 of 12" })], 15_000);
  await root.render(<AgentView publication={p} send={() => {}} />);
  expect(line(root)?.props.label).toBe("Check clip 7 of 12");
  // The host takes the direction in: the work so far is archived under the
  // turn's trace, the direction waits, and the provider picks up again.
  const trace = { id: "t", durationMs: null, steering: false };
  p.snapshot.rows.items = [
    p.snapshot.rows.items[0]!,
    { id: "history:t/0:c", commandId: "c", chosen: {}, open: false, trace,
      value: { id: "c", kind: "tool", label: "Check clip 7 of 12", status: "completed" } } as Row,
    { id: "history:d", commandId: "d", chosen: {}, open: false,
      value: { role: "user", text: "Keep the music under the voice", steering: true, delivery: "steering" } } as Row,
  ];
  p.snapshot.rows.count = p.snapshot.rows.range[1] = 3;
  p.snapshot.starting = true;
  p.snapshot.elapsedMs = 16_000;
  p.sequence++;
  await root.render(<AgentView publication={p} send={() => {}} />);
  expect(line(root)?.props.label).toBe("Working");
  expect(clock(root)).toBe("Working for 16s");
  root.dispose();
});

test("a running command says what it runs on the live line", async () => {
  const { root } = mount();
  await root.render(
    <AgentView publication={running([live("tool", { status: "running", toolName: "bash", label: "Run", detail: "ls -la" })], 3_000)} send={() => {}} />,
  );
  expect(String(line(root)?.props.label)).toContain("ls -la");
  root.dispose();
});
