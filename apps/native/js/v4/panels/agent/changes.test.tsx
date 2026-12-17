import { test, expect } from "bun:test";
import { createRoot, type Commit } from "../../src";
import { AgentView } from "./view";
import { changesCards, changesRows, states, withRows } from "./fixtures";
import { changeWords, placeChanges, range, undoTurnAction } from "./changes";
import { entries } from "./present";
import type { Action, Publication } from "./contract";

function mount() {
  const commits: Commit[] = [];
  const root = createRoot(async (commit) => {
    commits.push(structuredClone(commit));
    return { accepted: true, revision: commit.baseRevision + 1 };
  });
  return { root, commits };
}
const nodes = (root: ReturnType<typeof mount>["root"]) => root.inspect().nodes;
const byLabel = (root: ReturnType<typeof mount>["root"], label: string) =>
  nodes(root).find((n: any) => n.props.label === label)!;
const texts = (root: ReturnType<typeof mount>["root"]) =>
  nodes(root).flatMap((n: any) => (typeof n.text === "string" ? [n.text] : []));
const has = (root: ReturnType<typeof mount>["root"], label: string) =>
  nodes(root).some((n: any) => n.props.label === label);
async function show(p: Publication) {
  const { root, commits } = mount();
  const actions: Action[] = [];
  await root.render(<AgentView publication={p} send={(a) => actions.push(a)} />);
  return { root, commits, actions };
}

test("each card stands after its own turn: the latest whole, an earlier one as a line", () => {
  const p = states.changes!();
  const list = entries(p.snapshot);
  const placed = placeChanges(list, p.snapshot);
  const keys = [...placed.keys()];
  expect(keys.length).toBe(2);
  const order = list.map((e) => e.key);
  // After the last entry of each turn, never inside the next one.
  const [first, second] = keys.map((k) => order.indexOf(k));
  const prompts = list.flatMap((e, i) => (e.kind === "message" && e.message.role === "user" ? [i] : []));
  expect(first! < prompts[1]! && first! >= prompts[0]!).toBe(true);
  expect(second).toBe(order.length - 1);
  expect(placed.get(keys[0]!)!.map((c) => [c.card.runId, c.whole])).toEqual([["run-1", false]]);
  expect(placed.get(keys[1]!)!.map((c) => [c.card.runId, c.whole])).toEqual([["run-2", true]]);
  // While the next turn runs, the last finished one compresses and the
  // running one has none yet.
  const running = withRows(changesRows());
  running.snapshot.changes = changesCards();
  running.snapshot.runId = "run-3";
  const live = placeChanges(entries(running.snapshot), running.snapshot);
  expect([...live.values()].flat().map((c) => [c.card.runId, c.whole])).toEqual([["run-1", false]]);
  running.snapshot.runId = null;
  running.snapshot.changes![1]!.state = "undone";
  const undone = placeChanges(entries(running.snapshot), running.snapshot);
  expect([...undone.values()].flat().every((c) => !c.whole)).toBe(true);
  expect(placeChanges(entries(running.snapshot), { ...running.snapshot, changes: [] }).size).toBe(0);
});

test("a row says what changed and where", () => {
  const [, card] = changesCards();
  expect(changeWords(card!.rows[0]!)).toBe("added · Blur");
  expect(changeWords(card!.rows[1]!)).toBe("added");
  expect(changeWords({ ...card!.rows[0]!, kind: "changed", lines: ["Scale 100% → 110%", "Gain 0 dB → −3 dB"] }))
    .toBe("Scale 100% → 110% · Gain 0 dB → −3 dB");
  expect(changeWords({ ...card!.rows[0]!, kind: "removed" })).toBe("removed");
  expect(range({ from: 20, to: 23 })).toBe("0:20–0:23");
  expect(range({ from: 62.4, to: 75 })).toBe("1:02–1:15");
  // A cut is a moment, one timecode.
  expect(range({ from: 6, to: 6 })).toBe("0:06");
  expect(range({ from: 6.2, to: 6.4 })).toBe("0:06");
});

test("the whole card plays, compares, undoes and points at its rows' layers", async () => {
  const { root, actions } = await show(states.changes!());
  expect(has(root, "2 changes, one undo step, Warm the opening")).toBe(true);
  const disclosure = byLabel(root, "2 changes");
  expect(disclosure.props["aria-expanded"]).toBe(false);
  expect(texts(root)).not.toContain("Added");
  expect(has(root, "Play Changes")).toBe(false);
  await root.drive(disclosure.id, "click");
  expect(byLabel(root, "2 changes").props["aria-expanded"]).toBe(true);
  // At a 310 pt dock every word reads whole: each layer's name and range,
  // what it changed on its own line under it. No header, glyph or picture
  // of the timeline: the reply names the step, Undo takes it back, and a
  // row under the pointer rings its layer on the real timeline.
  for (const line of ["Warm wash", "0:00–0:03", "Added\u00a0· Blur", "Added"])
    expect(texts(root)).toContain(line);

  expect(nodes(root).some((n: any) => n.props.role === "img")).toBe(false);
  expect(nodes(root).some((n: any) => n.props.metadata?.symbol === "square.3.layers.3d")).toBe(false);
  expect(nodes(root).some((n: any) => n.props.style?.borderColor?.token === "colors.accent")).toBe(false);
  const row = byLabel(root, "Warm wash, added · Blur, 0:00–0:03");
  await root.drive(row.id, "pointerenter");
  await root.drive(row.id, "pointerleave");
  await root.drive(byLabel(root, "Play Changes").id, "click");
  await root.drive(byLabel(root, "Before / After").id, "click");
  await root.drive(byLabel(root, "Undo").id, "click");
  expect(actions).toEqual([
    { type: "hoverChange", runId: "run-2", layerId: "wash" },
    { type: "hoverChange", runId: "run-2", layerId: null },
    { type: "playChanges", runId: "run-2" },
    { type: "compareChanges", runId: "run-2" },
    { type: "undoTurn", runId: "run-2" },
  ]);
  root.dispose();
});

test("an undone card reads undone with Redo; a card past undoing offers neither", async () => {
  const p = states.changes!();
  const { root, actions } = await show(p);
  expect(has(root, "Tighter middle, undone")).toBe(true);
  await root.drive(byLabel(root, "Redo Tighter middle").id, "click");
  expect(actions).toEqual([{ type: "redoTurn", runId: "run-1" }]);
  root.dispose();

  const q = states.changes!();
  q.snapshot.changes![0]!.canRedo = false;
  q.snapshot.changes![1]!.canUndo = false;
  q.snapshot.changes![1]!.review = "before";
  const second = await show(q);
  expect(has(second.root, "Redo Tighter middle")).toBe(false);
  expect(has(second.root, "Undo")).toBe(false);
  expect(has(second.root, "Showing Before")).toBe(true);
  second.root.dispose();

  const r = states.changes!();
  r.snapshot.changes![1]!.state = "undone";
  r.snapshot.changes![1]!.canRedo = true;
  r.snapshot.changes![0]!.state = "applied";
  r.snapshot.changes![0]!.canUndo = true;
  const third = await show(r);
  expect(has(third.root, "Tighter middle, IMG_6476 · 1 change")).toBe(true);
  expect(has(third.root, "Warm the opening, undone")).toBe(true);
  expect(has(third.root, "Play Changes")).toBe(false);
  await third.root.drive(byLabel(third.root, "Undo Tighter middle").id, "click");
  await third.root.drive(byLabel(third.root, "Redo Warm the opening").id, "click");
  expect(third.actions).toEqual([
    { type: "undoTurn", runId: "run-1" },
    { type: "redoTurn", runId: "run-2" },
  ]);
  third.root.dispose();
});

test("a turn's row offers Undo only while its card can take the step back", () => {
  const s = { changes: changesCards() };
  const [undone, applied] = s.changes;
  expect(undoTurnAction(s, applied!.runId)).toEqual({ type: "undoTurn", runId: applied!.runId });
  expect(undoTurnAction(s, undone!.runId)).toBeNull();
  expect(undoTurnAction(s, "no-such-run")).toBeNull();
  expect(undoTurnAction(s, null)).toBeNull();
  expect(undoTurnAction({ changes: [{ ...applied!, canUndo: false }] }, applied!.runId)).toBeNull();
});

test("a stopped turn whose edits are still in the project offers one Undo, the card's (PMV-11)", async () => {
  const rows = changesRows().slice(0, 5);
  rows[4] = { ...rows[4]!, trace: { ...rows[4]!.trace!, stopped: true } } as (typeof rows)[number];
  const p = withRows(rows);
  p.snapshot.changes = changesCards();
  const { root } = await show(p);
  expect(has(root, "Resume")).toBe(true);
  const undos = nodes(root).flatMap((n: any) => (/^Undo( It)?$/.test(String(n.props.label)) ? [n.props.label] : []));
  expect(undos).toEqual([]);
  const disclosure = nodes(root).find((n) => /^\d+ changes?$/.test(String(n.props.label)))!;
  await root.drive(disclosure.id, "click");
  expect(has(root, "Undo")).toBe(true);
  root.dispose();
});
