import { describe, expect, test } from "bun:test";
import type { ReviewCut } from "./contract";
import {
  activity,
  cutGroups,
  cutLabel,
  cutSummary,
  breakable,
  durationLabel,
  entries,
  foldedMessage,
  inline,
  LATEST_STEPS,
  latestWork,
  markdown,
  messages,
  presentError,
  replyText,
  keptBefore,
  modelDisplayName,
  rememberedNoteIds,
  scriptFailure,
  slashCopy,
  workDuration,
  workSummary,
  lookedAt,
  threadName,
  nestedThreads,
  threadPath,
} from "./present";
import { FAILED_SCRIPT, withRows } from "./fixtures";
import type { Row } from "./contract";

const step = (id: string, value: Row["value"], trace?: Row["trace"]): Row => ({
  id,
  commandId: id,
  chosen: {},
  open: false,
  value,
  ...(trace ? { trace } : {}),
});

test("a provider's JSON error reads as words; the raw text stays as details", () => {
  const raw =
    '{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}';
  expect(presentError(raw)).toEqual({
    title: "Agent is temporarily unavailable",
    message:
      "Wait a moment, then send your request again. Check your account if you’ve reached a usage limit.",
    details: raw,
  });
  const unknown =
    'stream error: {"type":"error","error":{"message":"The model gpt-x does not exist."}}';
  const p = presentError(unknown);
  expect(p.title).toBe("Something needs attention");
  expect(p.message).toBe("stream error: The model gpt-x does not exist.");
  // Unreadable JSON never becomes the message.
  expect(presentError('{"code":-32600}').message).toStartWith(
    "This operation couldn’t finish.",
  );
  expect(presentError("401 Unauthorized").title).toBe(
    "Sign-in needs attention",
  );
  const expired = presentError(
    "Failed to authenticate: OAuth session expired and could not be refreshed",
  );
  expect(expired.title).toBe("Sign-in needs attention");
  expect(expired.message).toStartWith("Try again.");
});
test("consecutive calls share one group; prose and questions break it", () => {
  const rows = activity([
    step("t1", { kind: "text", text: "Looking." }),
    step("c1", {
      kind: "tool",
      toolName: "get_project_state",
      label: "Get project state",
      status: "done",
      startedAt: 0,
      endedAt: 400,
    }),
    step("c2", {
      kind: "tool",
      toolName: "bash",
      label: "Run",
      detail: "ls",
      status: "error",
      startedAt: 400,
      endedAt: 2400,
    }),
    step("q", { kind: "question", status: "open", questions: [] }),
    step("c3", {
      kind: "tool",
      toolName: "apply_patch",
      label: "Edit",
      detail: "a/b.ts, c.ts",
      status: "done",
    }),
  ]);
  expect(rows.map((r) => r.kind)).toEqual([
    "text",
    "tools",
    "question",
    "tools",
  ]);
  const group = rows[1]!;
  if (group.kind !== "tools") throw new Error("group");
  expect(group.label).toBe("2 tool calls");
  expect(group.status).toBe("partial");
  expect(group.meta).toBe("1 didn’t finish · 2s");
  expect(group.summary).toBe("Inspected the project · ran 1 command");
  const edits = rows[3]!;
  if (edits.kind !== "tools") throw new Error("edits");
  expect(edits.summary).toBe("Edited 2 files");
  // Each row: the harness's verb in the tense of where it is, and its target.
  expect(group.details.map((d) => [d.verb, d.target])).toEqual([
    ["Inspected the project", ""],
    ["Ran", "ls"],
  ]);
});
test("a turn's work has one row under its message, counting while it runs and folded when it ends", () => {
  const trace = { id: "t", durationMs: 150_000, steering: false };
  const rows = [
    step("history:u", { role: "user", text: "Go" }),
    step(
      "history:t/step-0:a",
      { id: "a", kind: "tool", toolName: "bash", label: "Run", status: "done" },
      trace,
    ),
    step("history:t/step-1:b", { id: "b", kind: "text", text: "Done." }, trace),
  ];
  const done = entries(withRows(rows).snapshot);
  expect(done.map((e) => e.kind)).toEqual(["message", "work", "message"]);
  expect(done[1]!.kind === "work" && done[1]!.label).toBe("Worked for 2m 30s");
  const live = withRows([
    rows[0]!,
    step("live:a", { id: "a", kind: "tool", status: "running" }),
  ]).snapshot;
  live.runId = "run";
  live.elapsedMs = 12_000;
  const [said, work, ...rest] = entries(live);
  expect([said!.kind, rest.length]).toEqual(["message", 0]);
  if (work!.kind !== "work") throw new Error(work!.kind);
  // The same row, so it stands where it is when the turn ends.
  expect(work.key).toBe(done[1]!.key);
  expect([work.label, work.items.length, !!work.live]).toEqual(["Working for 12s", 1, true]);
});
test("a running turn keeps its latest steps in view, and everything said to it since", () => {
  const items = messages(withRows([
    step("history:u", { role: "user", text: "Go" }),
    ...Array.from({ length: 7 }, (_, i) =>
      step(`live:c${i}`, { id: `c${i}`, kind: "tool", toolName: "read", label: `Read ${i}`, status: "done" })),
  ]).snapshot).slice(1);
  const shown = latestWork(items).flatMap((part) =>
    part.kind === "row" && part.row.kind === "tools" ? part.row.details.filter((_, i) => !part.only || part.only.has(i)) : []);
  expect(shown).toHaveLength(LATEST_STEPS);
  expect(latestWork([])).toEqual([]);
});
test("Copy takes the reply's words, never its work, an error or what the person said", () => {
  const trace = { id: "t", durationMs: 1_000, steering: false };
  const list = entries(withRows([
    step("history:u", { role: "user", text: "Go" }),
    step("history:t/step-0:a", { id: "a", kind: "tool", toolName: "bash", label: "Run", status: "done" }, trace),
    step("history:t/step-1:b", { id: "b", kind: "text", text: "Done." }, trace),
  ]).snapshot);
  expect(replyText(list)).toBe("Done.");
  expect(replyText(list.slice(0, 2))).toBe("");
});
test("only a long message folds, to whole lines", () => {
  expect(foldedMessage("Make it blue")).toBeNull();
  expect(foldedMessage(Array.from({ length: 12 }, () => "line").join("\n"))).toBeNull();
  const long = Array.from({ length: 30 }, (_, i) => `line ${i}`).join("\n");
  expect(foldedMessage(long)!.split("\n")).toEqual(Array.from({ length: 8 }, (_, i) => `line ${i}`));
  const paragraph = foldedMessage("word ".repeat(300))!;
  expect(paragraph.length).toBeLessThanOrEqual(8 * 44);
  expect(paragraph).toEndWith("word");
});
test("a steer stays in the same turn and reads Steering until the agent answers it", () => {
  const prompt = step("history:u", { role: "user", text: "Go" });
  const steer = (id: string, text: string) =>
    step(`history:${id}`, { role: "user", text, steering: true });
  const run = (rows: ReturnType<typeof step>[], ms = 13_000) => {
    const snap = withRows(rows).snapshot;
    snap.runId = "run";
    snap.elapsedMs = ms;
    return entries(snap);
  };
  const flags = (list: ReturnType<typeof entries>) =>
    list.flatMap((e) =>
      e.kind === "work" && e.live
        ? ["work", ...e.items.map((m) => (e.live!.unanswered.has(m.key) ? "pending" : "message"))]
        : [e.kind],
    );
  // One steer: no second prompt, the timer keeps the run's own elapsed time.
  const one = run([prompt, steer("s1", "no, do it at 15:26")]);
  expect(flags(one)).toEqual(["message", "work", "pending"]);
  expect(one[1]!.kind === "work" && one[1]!.label).toBe("Working for 13s");
  // Rapid double steer: both wait for the agent.
  expect(flags(run([prompt, steer("s1", "a"), steer("s2", "b")]))).toEqual([
    "message",
    "work",
    "pending",
    "pending",
  ]);
  // Anything the agent shows after the steer acknowledges it.
  expect(
    flags(
      run([
        prompt,
        steer("s1", "a"),
        step("live:t", { id: "t", kind: "tool", status: "running" }),
      ]),
    ),
  ).toEqual(["message", "work", "message", "message"]);
  // A finished run never shows it.
  const idle = withRows([prompt, steer("s1", "a")]).snapshot;
  expect(entries(idle).some((e) => e.kind === "message" && e.pending)).toBe(
    false,
  );
});
test("Markdown becomes native blocks and styled runs, never markup", () => {
  expect(
    markdown("# Title\n\n- one\n- **two**\n\n```\ncode\n```\n> quote"),
  ).toEqual([
    { kind: "h", level: 1, runs: [{ t: "Title" }] },
    { kind: "li", marker: "•", depth: 0, runs: [{ t: "one" }] },
    { kind: "li", marker: "•", depth: 0, runs: [{ t: "two", b: true }] },
    { kind: "code", text: "code" },
    { kind: "quote", runs: [{ t: "quote" }] },
  ]);
  expect(inline("see [docs](https://x.y) and `a_b` in *it*")).toEqual([
    { t: "see " },
    { t: "docs", a: true, href: "https://x.y" },
    { t: " and " },
    { t: "a_b", c: true },
    { t: " in " },
    { t: "it", i: true },
  ]);
  // snake_case words are not emphasis.
  expect(inline("get_project_state")).toEqual([{ t: "get_project_state" }]);
});
test("durations and shortcut copy match the original panel", () => {
  expect(durationLabel(400)).toBe("<1s");
  expect(durationLabel(72_000)).toBe("1m 12s");
  expect(workDuration(5_400)).toBe("5s");
  const s = withRows([]).snapshot;
  expect(slashCopy("new", null, s)).toEqual({
    label: "/new",
    description: "Start a new conversation",
  });
  expect(slashCopy("effort-xhigh", "xhigh", s)).toEqual({
    label: "Extra high",
    description: "Set effort",
  });
});

test("long unbroken tokens get break points; ordinary words do not", () => {
  expect(breakable("a short sentence.")).toBe("a short sentence.");
  expect(breakable('{"type":"error","error":{"message":"x"}}')).toContain(
    "\u200b",
  );
  expect(
    breakable("/Users/someone/Movies/project/final.mov").replaceAll(
      "\u200b",
      "",
    ),
  ).toBe("/Users/someone/Movies/project/final.mov");
});

test("Markdown tables keep headers, inline emphasis, escaped pipes and missing cells", () => {
  const blocks = markdown(
    "| Name | Notes |\n| --- | --- |\n| **Clip** | a\\|b |\n| Audio | |",
  );
  expect(blocks[0]?.kind).toBe("table");
  if (blocks[0]?.kind !== "table") throw new Error("table missing");
  expect(blocks[0].headers[0]).toEqual([{ t: "Name" }]);
  expect(blocks[0].rows[0]?.[0]).toEqual([{ t: "Clip", b: true }]);
  expect(blocks[0].rows[0]?.[1]).toEqual([{ t: "a|b" }]);
  expect(markdown("not a table | text\nplain text")[0]?.kind).toBe("p");
});
test("times in a reply name a moment; frame shapes, clock times and links do not", () => {
  const times = (text: string) => inline(text).filter((r) => r.at).map((r) => r.href);
  expect(times("Cut 0:06–0:09, then 1:02:03.5 and `00:00:12:05`.")).toEqual([
    "timeline:0:06", "timeline:0:09", "timeline:1:02:03.5", "timeline:00:00:12:05",
  ]);
  expect(times("Exported 9:16 and 16:10 at 3:20 pm, take 4:75, v1:20a")).toEqual([]);
  expect(times("[the 0:12 mark](https://example.com/0:12) https://example.com/1:20")).toEqual([]);
  expect(inline("**at 0:12**").map((r) => [r.t, !!r.b, !!r.at])).toEqual([
    ["at ", true, false], ["0:12", true, true],
  ]);
});
test("adjacent Markdown links retain distinct destinations", () => {
  expect(
    inline("[One](https://example.com/one)[Two](https://example.com/two)"),
  ).toEqual([
    { t: "One", a: true, href: "https://example.com/one" },
    { t: "Two", a: true, href: "https://example.com/two" },
  ]);
  // CommonMark angle-bracketed paths with spaces become clickable local links.
  expect(
    inline(
      "Exported [Do anything.mp3](</Users/chike/Library/Application Support/workspace/Do anything.mp3>) and verified it.",
    ),
  ).toEqual([
    { t: "Exported " },
    {
      t: "Do anything.mp3",
      a: true,
      href: "/Users/chike/Library/Application Support/workspace/Do anything.mp3",
    },
    { t: " and verified it." },
  ]);
  expect(
    inline("See [the guide](<https://example.com/my docs>)"),
  ).toEqual([
    { t: "See " },
    { t: "the guide", a: true, href: "https://example.com/my docs" },
  ]);
});

test("bare URLs keep paired delimiters and leave surrounding punctuation outside", () => {
  for (const url of [
    'https://example.com/file.json?value={"long":"a/b/c"}',
    "https://example.com/search?items=[1,[2,3]]",
    "https://[::1]",
    "https://example.com/wiki/Title_(film)",
  ]) {
    expect(inline(`See [${url}].`)).toEqual([
      { t: "See [" },
      { t: url, a: true, href: url },
      { t: "]." },
    ]);
  }
});

test("inline and markdown resolve bare URLs, mailto, local paths, formatted labels, and reference links", () => {
  expect(inline("Visit https://example.com/guide.")).toEqual([
    { t: "Visit " },
    { t: "https://example.com/guide", a: true, href: "https://example.com/guide" },
    { t: "." },
  ]);
  expect(
    inline("(see https://en.wikipedia.org/wiki/Rust_(programming_language))"),
  ).toEqual([
    { t: "(see " },
    {
      t: "https://en.wikipedia.org/wiki/Rust_(programming_language)",
      a: true,
      href: "https://en.wikipedia.org/wiki/Rust_(programming_language)",
    },
    { t: ")" },
  ]);
  expect(
    inline("Email [Support](mailto:help@example.com) or <mailto:hi@example.com>"),
  ).toEqual([
    { t: "Email " },
    { t: "Support", a: true, href: "mailto:help@example.com" },
    { t: " or " },
    { t: "hi@example.com", a: true, href: "mailto:hi@example.com" },
  ]);
  expect(
    inline(
      "Saved [clip.mp4](/Users/chike/Library/Application Support/clip.mp4) and [notes](~/Powermove/notes.md:12)",
    ),
  ).toEqual([
    { t: "Saved " },
    {
      t: "clip.mp4",
      a: true,
      href: "/Users/chike/Library/Application Support/clip.mp4",
    },
    { t: " and " },
    { t: "notes", a: true, href: "~/Powermove/notes.md:12" },
  ]);
  expect(inline("[`main.rs`](file:///Users/chike/main.rs#L10)")).toEqual([
    { t: "main.rs", c: true, a: true, href: "file:///Users/chike/main.rs#L10" },
  ]);
  expect(inline("[**Docs**](https://example.com)")).toEqual([
    { t: "Docs", b: true, a: true, href: "https://example.com" },
  ]);
  // Unsafe schemes and relative paths stay inert.
  expect(inline("[x](javascript:alert(1)) [y](powermove://run)")).toEqual([
    { t: "x", c: true },
    { t: " " },
    { t: "y", c: true },
  ]);
  // Reference-style links.
  expect(
    markdown("Read the [guide][g] now.\n\n[g]: https://example.com/guide"),
  ).toEqual([
    {
      kind: "p",
      runs: [
        { t: "Read the " },
        { t: "guide", a: true, href: "https://example.com/guide" },
        { t: " now." },
      ],
    },
  ]);
});

test("thread titles omit absolute file paths and file URLs", () => {
  expect(threadName("Review /synthetic/clipboard/image.png")).toBe("Review");
  expect(threadName("file:///synthetic/image.png")).toBe("New thread");
  expect(threadName("Review /synthetic/My folder/image.png")).toBe("Review");
  expect(threadName("Improve the headline")).toBe("Improve the headline");
});

test("thread nesting is stable for missing parents and cycles", () => {
  const base = { title: "Thread", busy: false, updatedAt: 1 };
  const threads = [
    { ...base, id: "a", parentId: "b" },
    { ...base, id: "b", parentId: "a" },
    { ...base, id: "orphan", parentId: "gone" },
  ];
  expect(nestedThreads(threads).map((r) => r.thread.id)).toEqual([
    "orphan",
    "a",
    "b",
  ]);
  expect(threadPath(threads, "a").map((t) => t.id)).toEqual(["b", "a"]);
});

test("model ids read as names, never with a pm/ or provider prefix", () => {
  expect(modelDisplayName("pm/anthropic/claude-opus-5-5")).toBe("Claude Opus 5.5");
  expect(modelDisplayName("pm/anthropic/claude-opus-5.5")).toBe("Claude Opus 5.5");
  expect(modelDisplayName("pm/openai/gpt-6.2-sol")).toBe("GPT-6.2 Sol");
  expect(modelDisplayName("pm/openai/gpt-7-terra")).toBe("GPT-7 Terra");
  expect(modelDisplayName("pm/google/gemini-4-ultra")).toBe("Gemini 4 Ultra");
  expect(modelDisplayName("llama3")).toBe("llama3");
  const error = presentError("model pm/anthropic/claude-opus-5-5 is not available on your plan");
  expect(error.message.includes("pm/")).toBe(false);
});
test("a turn shows one reply: its last message; one a repair replaced folds into the work (PMV-3)", () => {
  const trace = { id: "t", durationMs: 64_000, steering: false };
  const rows = [
    step("history:u", { role: "user", text: "Trim the tail" }),
    step("history:t/step-0:a", { id: "a", kind: "tool", toolName: "run_script", label: "Run script", status: "done" }, trace),
    step("history:t/step-1:b", { id: "b", kind: "text", text: "**Total runtime is now 25.8 seconds.** Verified the cut." }, trace),
    step("history:t/step-2:c", { id: "c", kind: "text", text: "**New runtime: 23.67 seconds.**\n\nTrimmed 2.13 seconds." }, trace),
  ];
  const list = entries(withRows(rows).snapshot);
  expect(list.map((e) => e.kind)).toEqual(["message", "work", "message"]);
  const work = list[1]!;
  if (work.kind !== "work") throw new Error("work");
  expect(work.items.flatMap((m) => m.steps.map((s) => s.value.text ?? s.value.label))).toEqual([
    "Run script",
    "**Total runtime is now 25.8 seconds.** Verified the cut.",
  ]);
  const reply = list[2]!;
  if (reply.kind !== "message") throw new Error("reply");
  expect(reply.message.steps.map((s) => s.value.text)).toEqual([
    "**New runtime: 23.67 seconds.**\n\nTrimmed 2.13 seconds.",
  ]);
});
test("the answer a run settled on is its reply; a status after it, or a note before an answer of its own, is work", () => {
  const trace = { id: "t", durationMs: 9_000, steering: false };
  const prompt = step("history:u", { role: "user", text: "Title the cut" });
  const script = step("history:t/step-0:a", { id: "a", kind: "tool", toolName: "run_script", label: "Run script", status: "done" }, trace);
  const said = (list: ReturnType<typeof entries>) =>
    list.map((e) =>
      e.kind === "work"
        ? e.items.flatMap((m) => m.steps.map((s) => s.value.text ?? s.value.label))
        : e.kind === "message"
          ? e.message.steps.length
            ? e.message.steps.map((s) => s.value.text)
            : e.message.value.text
          : e.kind,
    );
  const settled = [
    prompt,
    script,
    step("history:t/step-1:b", { id: "b", kind: "text", text: "Titled it “Harbour”.", reply: true }, trace),
    step("history:t/step-2:c", { id: "c", kind: "text", text: "Still checking the render." }, trace),
  ];
  expect(said(entries(withRows(settled).snapshot))).toEqual([
    "Title the cut",
    ["Run script", "Still checking the render."],
    ["Titled it “Harbour”."],
  ]);
  const answered = [
    prompt,
    script,
    step("history:t/step-1:b", { id: "b", kind: "text", text: "Checking the cut." }, trace),
    step("history:r", { role: "assistant", text: "Titled it “Harbour”." }),
  ];
  expect(said(entries(withRows(answered).snapshot))).toEqual([
    "Title the cut",
    ["Run script", "Checking the cut."],
    "Titled it “Harbour”.",
  ]);
  const failed = [...answered.slice(0, 3), step("history:r", { role: "assistant", text: "Rate limited.", error: true })];
  expect(said(entries(withRows(failed).snapshot))).toEqual([
    "Title the cut",
    ["Run script"],
    ["Checking the cut."],
    "Rate limited.",
  ]);
  // An answer streamed in two messages is the reply in both.
  const split = [
    prompt,
    script,
    step("history:t/step-1:b", { id: "b", kind: "text", text: "Titled it “Harbour”.", reply: true }, trace),
    step("history:t/step-2:c", { id: "c", kind: "text", text: "The render is next.", reply: true }, trace),
    step("history:t/step-3:d", { id: "d", kind: "text", text: "Still checking the render." }, trace),
  ];
  expect(said(entries(withRows(split).snapshot))).toEqual([
    "Title the cut",
    ["Run script", "Still checking the render."],
    ["Titled it “Harbour”.", "The render is next."],
  ]);
});
test("a turn's kept note ids are its net notes: one dropped again is not marked (S6)", () => {
  type Step = Parameters<typeof rememberedNoteIds>[0][number];
  const tool = (effects: Step) => ({ kind: "tool", toolName: "run_script", effects }) as Step;
  expect(
    rememberedNoteIds([
      tool({ memory: [{ operation: "add", id: "m1", text: "Acme" }, { operation: "add", id: "m2", text: "Gone" }] }),
      tool({ memory: [{ operation: "remove", id: "m2" }, { operation: "update", id: "m3", text: "Changed" }] }),
      tool({ memory: [{ operation: "update", id: "m1", text: "Acme Corp" }] }),
    ]),
  ).toEqual(["m1", "m3"]);
  expect(rememberedNoteIds([tool({ changed: true })])).toEqual([]);
});
test("what a turn kept in project memory sits under its reply, from scripts and memory calls", () => {
  const trace = { id: "t", durationMs: 30_000, steering: false };
  const script = JSON.stringify({
    ok: true,
    trace: [
      { op: "project_memory.add", label: "Remember: Keep the acoustic guitar bed", ok: true },
      { op: "project_memory.list", label: "Read project memory", ok: true },
      { op: "project_memory.add", label: "Remember: A note that failed", ok: false },
      { op: "set_property", label: "Set Grade intensity", ok: true },
    ],
  });
  const direct = JSON.stringify({
    ok: true,
    entry: { id: "m2", kind: "fact", text: "IMG_6476 0:02–0:05: the power bank changes hands" },
    total: 2,
  });
  const rows = [
    step("history:u", { role: "user", text: "Make it warmer" }),
    step("history:t/step-0:a", { id: "a", kind: "tool", toolName: "run_script", label: "Run script", status: "done", output: script }, trace),
    step("history:t/step-1:b", { id: "b", kind: "tool", toolName: "mcp__powermove__project_memory", label: "Memory", status: "done", output: direct }, trace),
    step("history:t/step-2:c", { id: "c", kind: "text", text: "Warmer now." }, trace),
  ];
  const list = entries(withRows(rows).snapshot);
  expect(list.map((e) => e.kind)).toEqual(["message", "work", "message", "kept"]);
  expect(list[3]).toMatchObject({
    kind: "kept",
    notes: ["Keep the acoustic guitar bed", "IMG_6476 0:02–0:05: the power bank changes hands"],
    // Only a note with an id can be marked in Settings: a script trace's
    // "Remember: …" has none.
    ids: ["m2"],
  });
  const quiet = [rows[0]!, { ...rows[1]!, value: { ...rows[1]!.value, output: "{}" } }, rows[3]!];
  expect(entries(withRows(quiet).snapshot).some((e) => e.kind === "kept")).toBe(false);
  // Subagent 3: another server's tool that answers like Powermove's keeps
  // nothing in Powermove's memory.
  const foreign = [
    rows[0]!,
    { ...rows[1]!, value: { ...rows[1]!.value, toolName: "mcp__other__run_script" } },
    { ...rows[2]!, value: { ...rows[2]!.value, toolName: "mcp__other__project_memory" } },
    rows[3]!,
  ];
  expect(entries(withRows(foreign).snapshot).some((e) => e.kind === "kept")).toBe(false);
  // Round four: nor one whose server's name differs from Powermove's only
  // in case.
  const cased = [
    rows[0]!,
    { ...rows[1]!, value: { ...rows[1]!.value, toolName: "mcp__PowerMove__run_script" } },
    { ...rows[2]!, value: { ...rows[2]!.value, toolName: "mcp__PowerMove__project_memory" } },
    rows[3]!,
  ];
  expect(entries(withRows(cased).snapshot).some((e) => e.kind === "kept")).toBe(false);
  // Round five: nor a server whose name starts with Powermove's, which names
  // its tools inside Powermove's namespace.
  const nested = [
    rows[0]!,
    { ...rows[1]!, value: { ...rows[1]!.value, toolName: "mcp__powermove__aux__run_script" } },
    { ...rows[2]!, value: { ...rows[2]!.value, toolName: "mcp__powermove__aux__project_memory" } },
    rows[3]!,
  ];
  expect(entries(withRows(nested).snapshot).some((e) => e.kind === "kept")).toBe(false);
});
test("a turn's notes fold by id from what each call committed, past a cut output", () => {
  const trace = { id: "t", durationMs: 30_000, steering: false };
  // The excerpt a long script return leaves: no longer JSON.
  const cut = `{"ok":true,"value":"${"x".repeat(580)}…`;
  const tool = (id: string, toolName: string, effects: Record<string, unknown>, output = cut) =>
    step(`history:t/step-${id}:${id}`, { id, kind: "tool", toolName, label: "Run", status: "done", output, effects }, trace);
  const rows = [
    step("history:u", { role: "user", text: "Remember the client" }),
    tool("a", "run_script", {
      changed: false,
      memory: [
        { operation: "add", id: "m1", text: "The client is Acme" },
        { operation: "add", id: "m2", text: "Cut under 45 seconds" },
        { operation: "add", id: "m3", text: "Keep the guitar bed" },
      ],
    }),
    tool("b", "mcp__powermove__project_memory", { memory: [{ operation: "update", id: "m1", text: "The client is Acme Inc" }] }, "{}"),
    tool("c", "project_memory", { memory: [{ operation: "remove", id: "m2" }] }, "{}"),
    step("history:t/step-3:d", { id: "d", kind: "text", text: "Noted." }, trace),
  ];
  const list = entries(withRows(rows).snapshot);
  expect(list.map((e) => e.kind)).toEqual(["message", "work", "message", "kept"]);
  expect(list[3]).toMatchObject({ notes: ["The client is Acme Inc", "Keep the guitar bed"] });
  // A script that only kept notes never says it edited. Under a Remembered
  // row the summary leaves the notes to it (PMV-7 design review N1).
  expect(list[1]).toMatchObject({ summary: "" });
  // Counted alone, each note by its net change: m2 kept and dropped again is
  // nothing, m1 kept then changed is one kept (N2).
  const steps = rows.map((r) => r.value as Record<string, never>);
  expect(workSummary(steps)).toBe("Kept 2 notes");
  // Kept, then dropped again: nothing to show.
  const undone = [rows[0]!, rows[1]!, tool("e", "project_memory", { memory: [{ operation: "remove", id: "m1" }] }, "{}"),
    tool("f", "project_memory", { memory: [{ operation: "remove", id: "m2" }] }, "{}"),
    tool("g", "project_memory", { memory: [{ operation: "remove", id: "m3" }] }, "{}"), rows[4]!];
  expect(entries(withRows(undone).snapshot).some((e) => e.kind === "kept")).toBe(false);
  expect(entries(withRows(undone).snapshot)[1]).toMatchObject({ summary: "" });
  // A note changed or dropped that this turn didn't keep says so.
  const tidied = [rows[0]!, tool("h", "project_memory", { memory: [{ operation: "update", id: "m9", text: "Cut under 30 seconds" }] }, "{}"),
    tool("i", "project_memory", { memory: [{ operation: "remove", id: "m8" }] }, "{}"), rows[4]!];
  expect(workSummary(tidied.map((r) => r.value as Record<string, never>))).toBe("Updated a note · dropped a note");
  expect(entries(withRows(tidied).snapshot)[1]).toMatchObject({ summary: "Dropped a note" });
  // A script that only looked inspected the project; one that changed it
  // edited it, whatever notes it kept.
  const looked = [rows[0]!, tool("h", "run_script", { changed: false, memory: [] }), rows[4]!];
  expect(entries(withRows(looked).snapshot)[1]).toMatchObject({ summary: "Inspected the project" });
  const edited = [rows[0]!, tool("i", "run_script", { changed: true, memory: [{ operation: "add", id: "m4", text: "Warm grade" }] }), rows[4]!];
  const list2 = entries(withRows(edited).snapshot);
  expect(list2[1]).toMatchObject({ summary: "Edited the composition" });
  expect(list2[3]).toMatchObject({ notes: ["Warm grade"] });
});
test("a turn that only remembered never says it edited, though memory changed the project", () => {
  // Project memory lives in the project, so a script that only kept a note
  // replies changed:true with an Undo line (Codex, PMV-7 live session).
  const trace = { id: "t", durationMs: 15_000, steering: false };
  const note = "The ad's hero colour is electric blue (#1F4BFF)";
  const remember = { op: "project_memory.add", tool: "project_memory", label: `Remember: ${note}`, ok: true };
  const memory = { operation: "add", id: "m1", text: note };
  const reply = (calls: Record<string, unknown>[]) =>
    JSON.stringify({ ok: true, changed: true, undo: "One Undo step: Agent · Remember the hero colour.", trace: calls });
  const turn = (output: string, effects?: Record<string, unknown>) => [
    step("history:u", { role: "user", text: "Remember the hero colour" }),
    step("history:t/step-0:a", { id: "a", kind: "tool", toolName: "run_script", label: "Run script", status: "done", output, ...(effects ? { effects } : {}) }, trace),
    step("history:t/step-1:b", { id: "b", kind: "text", text: "Noted. No edits made." }, trace),
  ];
  const only = turn(reply([{ ...remember, memory }]), {
    ok: true,
    changed: true,
    memory: [memory],
    trace: [remember],
    count: 1,
    undo: "One Undo step: Agent · Remember the hero colour.",
  });
  const list = entries(withRows(only).snapshot);
  expect(list.map((e) => e.kind)).toEqual(["message", "work", "message", "kept"]);
  // The Remembered row says what it kept; the header claims no edit.
  expect(list[1]).toMatchObject({ label: "Worked for 15s", summary: "" });
  expect(list[3]).toMatchObject({ notes: [note], ids: ["m1"] });
  const steps = only.map((r) => r.value as Record<string, never>);
  expect(workSummary(steps)).toBe("Kept a note");
  const group = activity(only.slice(1, 2))[0]!;
  if (group.kind !== "tools") throw new Error("tools");
  expect(group.summary).toBe("Kept a note");
  // A row saved before calls said what they did reads its own reply.
  const before = turn(reply([{ ...remember, memory }]));
  expect(entries(withRows(before).snapshot)[1]).toMatchObject({ summary: "" });
  expect(workSummary(before.map((r) => r.value as Record<string, never>))).toBe("Kept a note");
  // Reading the project as well is still only a note.
  const read = { op: "get_timeline", tool: "get_timeline", label: "Read timeline", ok: true };
  const looked = turn(reply([read, { ...remember, memory }]), { ok: true, changed: true, memory: [memory], trace: [read, remember], count: 2 });
  expect(entries(withRows(looked).snapshot)[1]).toMatchObject({ summary: "" });
});
test("a turn that remembered and edited says it edited, and its Remembered row keeps the note", () => {
  const trace = { id: "t", durationMs: 15_000, steering: false };
  const note = "Keep the grade warm";
  const memory = { operation: "add", id: "m1", text: note };
  const calls = [
    { op: "apply_commands(set_property)", tool: "apply_commands", label: "Set Grade intensity", ok: true },
    { op: "project_memory.add", tool: "project_memory", label: `Remember: ${note}`, ok: true },
  ];
  const rows = [
    step("history:u", { role: "user", text: "Warm it and remember that" }),
    step("history:t/step-0:a", {
      id: "a",
      kind: "tool",
      toolName: "run_script",
      label: "Run script",
      status: "done",
      output: "{}",
      effects: { ok: true, changed: true, memory: [memory], trace: calls, count: 2 },
    }, trace),
    step("history:t/step-1:b", { id: "b", kind: "text", text: "Warmer, and noted." }, trace),
  ];
  const list = entries(withRows(rows).snapshot);
  expect(list[1]).toMatchObject({ label: "Worked for 15s", summary: "Edited the composition" });
  expect(list[3]).toMatchObject({ kind: "kept", notes: [note], ids: ["m1"] });
  expect(workSummary(rows.map((r) => r.value as Record<string, never>))).toBe("Edited the composition");
  // A script whose trace was cut short might have edited past it.
  const cut = { ...rows[1]!, value: { ...rows[1]!.value, effects: { ok: true, changed: true, memory: [memory], trace: [calls[1]], count: 2 } } };
  expect(entries(withRows([rows[0]!, cut, rows[2]!]).snapshot)[1]).toMatchObject({ summary: "Edited the composition" });
});
test("a read-only watch turn with a types lookup never says it edited (PMV-7's Astra turn)", () => {
  const trace = { id: "t", durationMs: 60_000, steering: false };
  const run = (id: string, effects: Record<string, unknown>) =>
    step(`history:t/step-${id}:${id}`, {
      id,
      kind: "tool",
      toolName: "run_script",
      label: "Run script",
      status: "done",
      output: "{\"declarations\":\"Powermove `pm` API (strict TypeScript; err",
      effects,
    }, trace);
  const lookup = { ok: true, changed: false, memory: [], trace: [], count: 0, lookup: true };
  const watch = { ok: true, changed: false, memory: [], count: 2, trace: [
    { op: "get_timeline", tool: "get_timeline", label: "Read timeline", ok: true },
    { op: "script.watch", tool: "script.watch", label: "Watch the composition", ok: true },
  ] };
  const rows = [
    step("history:u", { role: "user", text: "Watch and listen to the cut. Don't change anything yet." }),
    run("a", lookup),
    run("b", watch),
    step("history:t/step-c:c", { id: "c", kind: "text", text: "Nothing was changed." }, trace),
  ];
  const list = entries(withRows(rows).snapshot);
  expect(list[1]!.summary).not.toMatch(/edited/i);
  expect(workSummary(rows.map((r) => r.value as Record<string, never>))).not.toMatch(/edited/i);
  const group = activity(rows.slice(1, 3))[0]!;
  if (group.kind !== "tools") throw new Error("tools");
  expect(JSON.stringify(group)).not.toContain("Edited the composition");
  expect(JSON.stringify(group)).toContain("Read the pm API");
});
test("a script whose output was cut reads as what it did: a watch, its steps, its failure", () => {
  // A watch returns frames and sound, so its output is always cut (PMV-7).
  const cut = `{"ok":true,"value":{"frames":"${"x".repeat(580)}…`;
  const watch = "Watched IMG_6475.MOV 0:00–0:10 · 31 frames · with sound";
  const run = (effects: Record<string, unknown>, status = "done") =>
    step("s", { kind: "tool", toolName: "mcp__powermove__run_script", label: "Run script", detail: "const w = await pm.watch({ clip });", output: cut, status, effects });
  const watched = activity([
    run({
      ok: true,
      changed: false,
      memory: [],
      count: 30,
      trace: [
        { label: watch, op: "script.watch", tool: "script.watch", durationMs: 7200, ok: true },
        { label: "Read timeline", op: "get_timeline", ok: true },
      ],
    }),
  ])[0]!;
  if (watched.kind !== "tools") throw new Error("tools");
  expect(watched.summary).toBe("Watched footage");
  expect(watched.details[0]).toMatchObject({ verb: watch, target: "30 calls" });
  expect(watched.details[0]!.trace).toEqual({
    changed: false,
    undo: "",
    count: 30,
    steps: [
      { label: watch, op: "script.watch", durationMs: 7200, ok: true },
      { label: "Read timeline", op: "get_timeline", ok: true },
    ],
  });
  // Watching and keeping a note says both.
  const both = activity([
    run({ ok: true, changed: false, memory: [{ operation: "add", id: "m1", text: "Oh my god at 7 s" }], trace: [{ label: watch, op: "script.watch", ok: true }] }),
  ])[0]!;
  if (both.kind !== "tools") throw new Error("tools");
  expect(both.summary).toBe("Kept a note · watched footage");
  // A failed one reads as its error and the call that failed.
  const failed = activity([
    run(
      {
        ok: false,
        changed: false,
        memory: [],
        count: 2,
        error: 'Line 2: Error: No layer "l9" in this composition.',
        failedCall: { label: "Watch l9", op: "script.watch", argsShape: { clip: "l9" }, error: 'No layer "l9" in this composition.' },
        trace: [{ label: watch, op: "script.watch", ok: true }, { label: "Watch l9", op: "script.watch", ok: false }],
      },
      "error",
    ),
  ])[0]!;
  if (failed.kind !== "tools") throw new Error("tools");
  expect(failed.details[0]!.failure).toEqual({
    error: 'No layer "l9" in this composition.',
    line: "Line 2",
    call: "Watch l9",
    op: "script.watch",
    args: '{"clip":"l9"}',
    calls: 2,
  });
});
test("a stopped turn folds whole behind “You stopped after”", () => {
  const trace = { id: "t", durationMs: 8_000, steering: false, stopped: true };
  const rows = [
    step("history:u", { role: "user", text: "Go" }),
    step("history:t/step-0:c", { kind: "tool", toolName: "bash", label: "Run", detail: "ls", status: "done" }, trace),
  ];
  const list = entries(withRows(rows).snapshot);
  expect(list.map((e) => e.kind)).toEqual(["message", "work"]);
  const work = list[1]!;
  if (work.kind !== "work") throw new Error("work");
  expect(work.label).toBe("You stopped after 8s");
  expect(work.summary).toBe("Ran 1 command");
  // An error after it (a later send that failed) doesn't unsay the stop.
  const after = entries(
    withRows([...rows, step("history:e", { role: "assistant", error: true, text: "Overloaded" })]).snapshot,
  );
  expect(after.find((e) => e.kind === "work")).toMatchObject({ label: "You stopped after 8s", stopped: true });
});
test("folded, a turn keeps the person's steers in view, in order", () => {
  const trace = (id: string) => ({ id, durationMs: 9_000, steering: id !== "t3" });
  const rows = [
    step("history:u", { role: "user", text: "Go" }),
    step("history:t1/step-0:c", { kind: "tool", toolName: "bash", label: "Run", detail: "ls", status: "done" }, trace("t1")),
    step("history:s1", { role: "user", text: "Keep the logo still", steering: true }),
    step("history:t2/step-0:c", { kind: "tool", toolName: "bash", label: "Run", detail: "rg", status: "done" }, trace("t2")),
    step("history:s2", { role: "user", text: "Then export a draft", steering: true }),
    step("history:t3/step-0:c", { kind: "tool", toolName: "bash", label: "Run", detail: "bun test", status: "done" }, trace("t3")),
    step("history:t3/step-1:a", { kind: "text", text: "Done." }, trace("t3")),
  ];
  const list = entries(withRows(rows).snapshot);
  const work = list.find((e) => e.kind === "work");
  if (work?.kind !== "work") throw new Error("work");
  expect(work.said.map((m) => m.value.text)).toEqual(["Keep the logo still", "Then export a draft"]);
  expect(work.summary).toBe("Ran 3 commands");
});

test("composition edits read as layers and the composition, never files (PM-763)", () => {
  const tool = (toolName: string, output?: unknown, detail = "") => ({
    kind: "tool",
    toolName,
    label: "Edit",
    detail,
    status: "done",
    ...(output === undefined ? {} : { output: JSON.stringify(output) }),
  });
  // An Aero turn: its calls are relabeled as the Powermove tools they ran.
  expect(
    workSummary([
      tool("apply_commands", { changedLayerIds: ["a", "b"], newIds: [] }),
      tool("apply_commands", { changedLayerIds: ["b"], newIds: ["c"] }),
      tool("transcribe_media"),
      tool("export_video"),
    ]),
  ).toBe("Edited 3 layers · transcribed speech · exported a video");
  expect(workSummary([tool("mcp__powermove__apply_commands", "not json")])).toBe(
    "Edited the composition",
  );
  expect(workSummary([tool("apply_commands", { changedLayerIds: ["a"], newIds: [] })])).toBe(
    "Edited 1 layer",
  );
  // A harness's file edit is still a file edit.
  expect(workSummary([tool("Edit", undefined, "src/a.ts")])).toBe("Edited 1 file");
});

test("Aero's ops read as a person would say them, failed or not (w187)", () => {
  // As the Aero host traces them: the op's name, its generic label, and the
  // label the host words itself where the name can't (the previewed effect).
  const tool = (toolName: string, label: string, status = "done") => ({
    kind: "tool",
    toolName,
    label,
    status,
  });
  const rows = activity([
    step("c1", tool("render_effect_lab", "Previewed the Color Wheels effect", "error")),
    step("c2", tool("read_docs", "Read docs")),
    step("c3", tool("get_timeline", "Get timeline")),
    step("c4", tool("apply_commands", "Apply commands")),
    step("c5", tool("list_extensions", "List extensions")),
    step("c6", tool("list_effects", "List effects")),
    step("c7", tool("read_extension_files", "Read extension files")),
  ]);
  const group = rows[0]!;
  if (group.kind !== "tools") throw new Error("group");
  expect(group.details.map((d) => d.verb)).toEqual([
    "Previewed the Color Wheels effect",
    "Read the docs",
    "Read the timeline",
    "Edited the composition",
    "Listed extensions",
    "Listed effects",
    "Read extension files",
  ]);
  expect(group.summary).toBe(
    "Previewed an effect · read the docs · read the timeline · edited the composition · listed extensions · listed effects · read extension files",
  );
  // A lone failed preview never reads as generated images.
  expect(workSummary([tool("render_effect_lab", "Render effect lab", "error")])).toBe(
    "Previewed an effect · 1 didn’t finish",
  );
});

test("recovered tool retries stay out of failure counts and run_script hides raw code", () => {
  const failReply = JSON.stringify({
    calls: "get_timeline",
    changed: false,
    error: 'Line 3: Error: No layer "Lcedyvwx" in this composition.',
    failedCall: {
      label: "Read timeline",
      op: "get_timeline",
      argsShape: { limit: 500, offset: 0 },
    },
    ok: false,
    trace: [
      { label: "Read timeline", op: "get_timeline", durationMs: 3, ok: true },
    ],
    typeCheckMs: 17,
  });
  const okReply = JSON.stringify({
    ok: true,
    changed: true,
    undo: "One Undo step: Agent · Raise captions.",
    trace: [
      { label: "Read timeline", op: "get_timeline", durationMs: 3, ok: true },
      { label: "Apply commands", op: "apply_commands", durationMs: 18, ok: true },
    ],
  });
  const rows = activity([
    step("s1", {
      kind: "tool",
      toolName: "mcp__powermove__run_script",
      label: "Run script",
      detail: "Raise captions",
      output: failReply,
      status: "error",
      startedAt: 0,
      endedAt: 1000,
    }),
    step("s2", {
      kind: "tool",
      toolName: "mcp__powermove__run_script",
      label: "Run script",
      detail: "const ls = await pm.compositions.list();",
      output: failReply,
      status: "error",
      startedAt: 1000,
      endedAt: 2000,
    }),
    step("s3", {
      kind: "tool",
      toolName: "mcp__powermove__run_script",
      label: "Run script",
      detail: "const ls = await pm.compositions.list();",
      output: okReply,
      status: "done",
      startedAt: 2000,
      endedAt: 3000,
    }),
  ]);
  const group = rows[0]!;
  if (group.kind !== "tools") throw new Error("group");
  expect(group.status).toBe("done");
  expect(group.failedCount).toBe(0);
  expect(group.meta).toBe("3s");
  expect(group.title).toBe("Raise captions");
  expect(group.summary).toBe("Edited the composition");
  expect(group.details.map((d) => d.family)).toEqual(["panel", "panel", "panel"]);
  expect(group.details.map((d) => d.recovered ?? false)).toEqual([true, true, false]);
  expect(group.details[1]!.target).toBe("");
  expect(group.details[1]!.call).toBe("");
  expect(group.details[2]!.verb).toBe("Raise captions");
  expect(group.details[2]!.target).toBe("2 calls");
  expect(group.details[2]!.trace).toEqual({
    changed: true,
    undo: "Raise captions",
    steps: [
      { label: "Read timeline", op: "get_timeline", durationMs: 3, ok: true },
      { label: "Apply commands", op: "apply_commands", durationMs: 18, ok: true },
    ],
  });
  expect(group.tooltip).toContain("Retried · Raise captions");
});

test("a failed script reads as its error, the failing call and its argument shape", () => {
  const plain = {
    error: "Supply assetId or layerId.",
    line: "Line 3",
    call: "Sample source frames",
    op: "sample_media_frames",
    args: '{"times":[10,90,180,300],"quality":"small"}',
    calls: 2,
  };
  expect(scriptFailure(FAILED_SCRIPT)).toEqual(plain);
  // The same reply from Claude Code (an MCP content list) or after a
  // harness's prefix.
  expect(scriptFailure(JSON.stringify([{ type: "text", text: FAILED_SCRIPT }]))).toEqual(plain);
  expect(scriptFailure(`Error: ${FAILED_SCRIPT}`)).toEqual(plain);
  // A throw in the script itself has no failing call: only its words.
  const threw = JSON.stringify({ ok: false, trace: [], error: "Line 2: Error: pm.look.source(of): expected { asset: MediaId } or { clip: LayerId }, got { id: string }.", calls: "none" });
  expect(scriptFailure(threw)).toEqual({ error: "pm.look.source(of): expected { asset: MediaId } or { clip: LayerId }, got { id: string }.", line: "Line 2", call: "", op: "", args: "", calls: 0 });
  // Anything else is not a failed script.
  expect(scriptFailure('{"ok":true,"trace":[]}')).toBeUndefined();
  expect(scriptFailure("Permission denied")).toBeUndefined();
  expect(scriptFailure('{"error":"x"}')).toBeUndefined();
});

test("calls a turn left unfinished (continued, no endedAt) never read as failed or as a negative time", () => {
  const rows = activity([
    step("s1", { kind: "tool", toolName: "mcp__powermove__run_script", label: "Run script", status: "done", startedAt: 1000, endedAt: 1400 }),
    step("r1", { kind: "tool", toolName: "mcp__powermove__render_frames", label: "Render frames", detail: "Cwc6zcaq", status: "continued", startedAt: 5000 }),
    step("s2", { kind: "tool", toolName: "mcp__powermove__run_script", label: "Run script", status: "continued", startedAt: 9000 }),
  ]);
  const group = rows[0]!;
  if (group.kind !== "tools") throw new Error("group");
  expect(group.status).toBe("done");
  expect(group.failedCount).toBe(0);
  expect(group.meta).not.toContain("failed");
  expect(group.meta).not.toContain("-");
  expect(group.tooltip).not.toContain("Failed");
  const continued = group.details.filter((d) => d.status === "continued");
  expect(continued).toHaveLength(2);
  for (const d of continued) {
    expect(d.span).toBe("");
    expect(d.failure).toBeUndefined();
  }
  // Out of order clocks never make a negative time either.
  const skewed = activity([step("x", { kind: "tool", toolName: "bash", label: "Run", status: "done", startedAt: 5000, endedAt: 1000 })])[0]!;
  if (skewed.kind !== "tools") throw new Error("skewed");
  expect(skewed.details[0]!.span).toBe("");
  expect(skewed.meta).toBe("");
});

describe("Review Cuts groups", () => {
  const cut = (id: string, kind: ReviewCut["kind"], time: number, length: number, extra: Partial<ReviewCut> = {}): ReviewCut => ({
    id, kind, time, length, reason: "", words: "", check: null, layerId: "v", ...extra,
  });
  test("checks come first; the rest group by kind with what they removed", () => {
    const { needs, safe } = cutGroups([
      cut("c3", "pause", 9, 1.24),
      cut("c1", "pause", 2, 0.8),
      cut("c2", "retake", 5, 1.5, { check: "unsure", words: "we went" }),
      cut("c4", "filler", 7, 0.3, { words: "um" }),
      cut("c5", "filler", 8, 0.25, { words: "uh" }),
    ]);
    expect(needs.map((c) => c.id)).toEqual(["c2"]);
    expect(safe.map((g) => [g.kind, g.cuts.map((c) => c.id), g.summary])).toEqual([
      ["pause", ["c1", "c3"], "Removed 2 pauses · 2.0 s"],
      ["filler", ["c4", "c5"], "Removed 2 fillers · 0.6 s"],
    ]);
  });
  test("a cut reads as its words, or its kind and length", () => {
    expect(cutLabel(cut("a", "filler", 0, 0.3, { words: "um" }))).toBe("“um”");
    expect(cutLabel(cut("b", "pause", 0, 1.26))).toBe("Pause · 1.3 s");
    expect(cutSummary("retake", [cut("c", "retake", 0, 1)])).toBe("Removed 1 restart · 1.0 s");
  });
});

describe("markdown images", () => {
  test("parses local image paths with unescaped macOS spaces into image blocks", () => {
    const blocks = markdown(
      "Before\n\n![Resolve-style editor](/Users/chike/Library/Application Support/com.powermove.native.preview/claude-runtime/tool-results/mcp-powermove-blob-1796348952884-zulpps.png)\n\nAfter",
    );
    expect(blocks).toEqual([
      { kind: "p", runs: [{ t: "Before" }] },
      {
        kind: "image",
        alt: "Resolve-style editor",
        path: "/Users/chike/Library/Application Support/com.powermove.native.preview/claude-runtime/tool-results/mcp-powermove-blob-1796348952884-zulpps.png",
        remote: false,
      },
      { kind: "p", runs: [{ t: "After" }] },
    ]);
  });

  test("handles file:// URLs, angle brackets, balanced parens, and remote images", () => {
    const blocks = markdown(
      "![Frame 1](file:///Users/chike/Application%20Support/shot%20(1).png)\n\n![Remote](https://example.test/a.png \"cap\")",
    );
    expect(blocks).toEqual([
      {
        kind: "image",
        alt: "Frame 1",
        path: "/Users/chike/Application Support/shot (1).png",
        remote: false,
      },
      {
        kind: "image",
        alt: "Remote",
        path: "https://example.test/a.png",
        remote: true,
      },
    ]);
  });

  test("decodes local preview paths once and preserves web addresses", () => {
    expect(markdown(
      "![Still](/My%20Exports/Frame%20%2520.png)\n\n![Web](https://example.test/Frame%201.png)",
    )).toEqual([
      { kind: "image", alt: "Still", path: "/My Exports/Frame %20.png", remote: false },
      { kind: "image", alt: "Web", path: "https://example.test/Frame%201.png", remote: true },
    ]);
  });

  test("inline strips raw markdown image syntax inside list items", () => {
    const blocks = markdown(
      "- ![Resolve shot](/Users/chike/Library/Application Support/shot.png)",
    );
    expect(blocks).toEqual([
      {
        kind: "li",
        marker: "•",
        depth: 0,
        runs: [{ t: "Resolve shot", c: true }],
      },
    ]);
  });
});
test("a script still running reads as what it does: a watch watches, a note is kept (PMV-7 Astra)", () => {
  const running = (scriptIntent?: string) =>
    activity([step("s", { kind: "tool", toolName: "mcp__powermove__run_script", label: "Run script", status: "running", ...(scriptIntent ? { scriptIntent } : {}) })])[0]!;
  const watching = running("watch");
  if (watching.kind !== "tools") throw new Error("tools");
  expect(watching.title).toBe("Watching footage");
  expect(watching.details[0]!.verb).toBe("Watching footage");
  const keeping = running("note");
  if (keeping.kind !== "tools") throw new Error("tools");
  expect(keeping.title).toBe("Keeping a note");
  const editing = running();
  if (editing.kind !== "tools") throw new Error("tools");
  // A script with no label and nothing to read says only that it works.
  expect(editing.title).toBe("Working in the project");
  const labelled = activity([step("s", { kind: "tool", toolName: "run_script", label: "Run script", detail: "Duck the guitar bed", status: "running" })])[0]!;
  if (labelled.kind !== "tools") throw new Error("tools");
  expect(labelled.title).toBe("Duck the guitar bed");
});
test("a script that changed nothing never reads as an edit, done or failed (PMV-11)", () => {
  const looked = activity([step("s", { kind: "tool", toolName: "run_script", label: "Run script", status: "done", effects: { ok: true, changed: false, trace: [] } })])[0]!;
  if (looked.kind !== "tools") throw new Error("tools");
  expect(looked.details[0]!.verb).toBe("Inspected the project");
  const failed = { kind: "tool", toolName: "run_script", label: "Run script", status: "error", output: FAILED_SCRIPT };
  const row = activity([step("f", failed)])[0]!;
  if (row.kind !== "tools") throw new Error("tools");
  expect(row.details[0]!.verb).toBe("Couldn’t sample source frames");
  expect(row.summary).toBe("Changed nothing");
  expect(workSummary([failed])).toBe("Changed nothing · 1 didn’t finish");
  expect(workSummary([{ kind: "tool", toolName: "apply_commands", status: "done", output: JSON.stringify({ changedLayerIds: ["a"] }) }, failed])).toBe("Edited 1 layer · 1 didn’t finish");
});
test("a list marker still waiting for its words is never an empty item (PMV-11)", () => {
  expect(markdown("1. **Trim** it\n2. ").map((b) => b.kind)).toEqual(["li"]);
  expect(markdown("Here:\n\n- one\n-").map((b) => b.kind)).toEqual(["p", "li"]);
  expect(markdown("1. one\n2. two").length).toBe(2);
});
test("an error names who failed, and what the turn left in the project (PMV-11)", () => {
  expect(presentError("stream disconnected before completion", "ChatGPT").title).toBe("ChatGPT stopped responding");
  expect(presentError("stream disconnected before completion").title).toBe("Connection interrupted");
  const tool = (id: string, detail: string, changed: boolean) => ({
    id, commandId: id, chosen: {}, open: false,
    value: { kind: "tool", toolName: "run_script", label: "Run script", detail, status: "done", effects: { ok: true, changed, trace: [] } },
  }) as Row;
  const rows: Row[] = [
    { id: "u0", commandId: "", chosen: {}, open: false, value: { role: "user", text: "Earlier" } },
    tool("old", "Graded the intro", true),
    { id: "u1", commandId: "", chosen: {}, open: false, value: { role: "user", text: "Tighten it" } },
    tool("a", "Read the timeline", false),
    tool("b", "Trimmed the second attempt", true),
    { id: "err", commandId: "", chosen: {}, open: false, value: { role: "assistant", error: true, text: "x" } },
  ];
  expect(keptBefore(rows, "err")).toEqual({ edits: 1, steps: 2, label: "Trimmed the second attempt" });
  expect(keptBefore(rows.slice(0, 4).concat(rows.slice(5)), "err")).toEqual({ edits: 0, steps: 1, label: "" });
  // The receipt says the edit in its own words.
  expect(workSummary(rows.slice(3, 5).map((r) => r.value))).toBe("Read the timeline · trimmed the second attempt");
});
test("a fold of read-only scripts says what they looked at, in their own words (PMV-11)", () => {
  const look = (detail: string) => ({ kind: "tool", toolName: "run_script", label: "Run script", detail, status: "done", effects: { ok: true, changed: false, trace: [] } });
  const clips = [1, 2, 3, 4].map((n) => look(`Check clip ${n} of 12`));
  expect(workSummary(clips)).toBe("Checked clips 1–4 of 12");
  expect(workSummary([look("Check clip 5 of 12"), look("Check clip 8 of 12")])).toBe("Checked clips 5, 8 of 12");
  expect(lookedAt(["Sample frame 3", "Sample frame 4"])).toBe("Sampled frames 3–4");
  expect(lookedAt(["Clip 1 of 3", "Clip 2 of 3"])).toBe("Clips 1–2 of 3");
  expect(workSummary([look("Read the timeline"), look("Find the handoff")])).toBe("Read the timeline · found the handoff");
  expect(workSummary([look("Read the timeline"), look("Find the handoff"), look("Measure the music")])).toBe("Read the timeline and 2 more");
  // An unlabelled look still says it inspected the project.
  expect(workSummary([look("")])).toBe("Inspected the project");
  // Done is done: one look, or a mixed few, read in the past as well.
  expect(lookedAt(["Check clip 1 of 12", "Check clip 1 of 12"])).toBe("Checked clip 1 of 12");
  expect(workSummary([look("Check clip 3 of 12")])).toBe("Checked clip 3 of 12");
  expect(lookedAt(["Check clip 1 of 12", "Measure the music", "Sample frame 4"])).toBe("Checked clip 1 of 12 and 2 more");
});
test("a provider under high demand reads as busy, by name (PMV-11)", () => {
  const p = presentError("We’re currently experiencing high demand, which may cause temporary errors. (request id req_7f3a91)", "ChatGPT");
  expect(p.title).toBe("ChatGPT is busy right now");
});

test("a turn's edits, counted or named, are not said again as editing the composition", () => {
  const edit = (id: string, detail: string) =>
    ({ id, kind: "tool", toolName: "run_script", label: "Run script", detail, status: "done", output: "{}",
      effects: { ok: true, changed: true, trace: [], count: 1 } }) as Record<string, never>;
  const plain = { id: "c", kind: "tool", toolName: "apply_commands", label: "Apply commands", status: "done", output: "{}" } as Record<string, never>;
  expect(workSummary([edit("a", "Added the warm wash"), edit("b", "Added the end card"), plain])).toBe("Made 2 edits");
  const script = { ...edit("s", ""), id: "s" } as Record<string, never>;
  expect(workSummary([edit("a", "Added the warm wash"), edit("b", "Added the end card"), script])).toBe("Made 2 edits");
  expect(workSummary([plain])).toBe("Edited the composition");
});
