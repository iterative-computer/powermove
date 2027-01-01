import { expect, test } from "bun:test";
import { CommentsList, RESOLVE_PROMPT, brief, moment } from "../comments";
import type { CommentRow } from "../contracts";
import type { Json } from "../../../src/protocol";
import { Probe } from "./probe";

const thread = (patch: Partial<CommentRow>): CommentRow => ({
  id: "a",
  number: 1,
  resolved: false,
  time: 1.5,
  text: "Make the title bigger",
  layer: "Title",
  composition: "",
  replies: 0,
  answered: false,
  ...patch,
});

test("a row opens its thread, its button resolves it, and Resolved keeps it folded", async () => {
  const sent: [string, ...Json[]][] = [];
  const p = new Probe();
  const threads = [
    thread({}),
    thread({ id: "b", number: 2, resolved: true, text: "Too dark", replies: 1, answered: true }),
  ];
  try {
    await p.render(
      <CommentsList threads={threads} command={(...call) => void sent.push(call)} />,
    );
    await p.drive("comment:a", "click");
    await p.drive("comment-status:a", "click");
    await p.drive("comments:agent", "click");
    const seen = () => JSON.stringify(p.commits);
    expect(seen()).toContain("0:01.5 · Title");
    expect(seen()).not.toContain("Too dark");
    await p.render(
      <CommentsList
        threads={threads.map((t) => ({ ...t, resolved: true }))}
        command={(...call) => void sent.push(call)}
      />,
    );
    // Nothing else to show: Resolved unfolds, and there is nothing to ask.
    expect(seen()).toContain("Too dark");
    await p.drive("comment-status:a", "click");
    expect(sent).toEqual([
      ["comment.open", "a"],
      ["comment.resolve", "a"],
      ["agent.ask", RESOLVE_PROMPT],
      ["comment.reopen", "a"],
    ]);
  } finally {
    await p.dispose();
  }
});

test("the row owns hover and only truncated comments need a tooltip", async () => {
  const p = new Probe();
  const long = "make it brighter ".repeat(20);
  try {
    await p.render(
      <CommentsList
        threads={[thread({ text: "Two  words" }), thread({ id: "b", number: 2, text: long })]}
        command={() => {}}
      />,
    );
    expect(p.node("inspector:comments").props.metadata).toMatchObject({ menuAnchor: true });
    const item = p.node("comment:a");
    expect(item.props.title).toBeUndefined();
    expect(p.node("comment-status:a").props.title).toBe("Resolve");
    expect(item.props.metadata).toMatchObject({ pmKit: { still: true } });
    expect(p.node("comment:b").props.title).toBe(long);
    const row = item.parent!;
    await p.drive(row, "pointerenter");
    expect(p.result.nodes[row].props.style).toHaveProperty("background");
    await p.drive(row, "pointerleave");
    expect(p.result.nodes[row].props.style).not.toHaveProperty("background");
  } finally {
    await p.dispose();
  }
});

test("a comment on the interface says where, not when", async () => {
  const p = new Probe();
  try {
    await p.render(
      <CommentsList threads={[thread({ place: "Timeline · Add Keyframe" })]} command={() => {}} />,
    );
    const seen = JSON.stringify(p.commits);
    expect(seen).toContain("Timeline · Add Keyframe");
    expect(seen).not.toContain("0:01.5");
  } finally {
    await p.dispose();
  }
});

test("moments read as the viewer's card writes them", () => {
  expect([0, 2.44, 59.96, 75].map(moment)).toEqual(["0:00.0", "0:02.4", "1:00.0", "1:15.0"]);
});

test("a long comment is cut at a word", () => {
  expect(brief(" Too\n dark ")).toBe("Too dark");
  const cut = brief("make it brighter ".repeat(20));
  expect(cut.length).toBeLessThanOrEqual(161);
  expect(cut).toMatch(/(make|it|brighter)…$/);
});

test("the list gives Properties back when asked", async () => {
  const p = new Probe();
  let asked = 0;
  try {
    await p.render(
      <CommentsList threads={[thread({})]} command={() => {}} onProperties={() => void asked++} />,
    );
    await p.drive("comments:properties", "click");
    expect(asked).toBe(1);
  } finally {
    await p.dispose();
  }
});
