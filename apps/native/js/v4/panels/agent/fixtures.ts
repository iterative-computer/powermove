/** Synthetic evidence only; never installed as a success-shaped host backend. */
import type { NativeFacts, Publication, Row, Snapshot } from "./contract";
export function fixture(): Publication {
  return {
    generation: 1,
    sequence: 1,
    snapshot: {
      projectId: "synthetic-project",
      threadId: "thread",
      runId: null,
      phase: "idle",
      sendable: false,
      composerDisabled: false,
      stopping: false,
      backgroundRuns: 0,
      saveError: null,
      stopError: null,
      elapsedMs: null,
      showJump: false,
      draft: { text: "", selection: [0, 0], armed: null },
      attachments: [],
      settings: {
        provider: "chatgpt",
        model: "GPT-6.1",
        effort: "High",
        access: "editor",
        scope: "workspace",
      },
      catalog: {
        models: [["GPT-6.1", "GPT-6.1"]],
        providers: [["chatgpt", "ChatGPT"]],
        efforts: ["High"],
      },
      slash: { visible: false, index: 0, choices: [] },
      rows: { count: 0, range: [0, 0], items: [] },
    },
    native: {
      connection: "connected",
      reason: "ChatGPT couldn’t be reached.",
      presentation: "popover",
      atMinimumDockWidth: false,
      visible: true,
      extensionContext: false,
      loadingHistory: false,
      dropTarget: false,
      needsAnswer: false,
      keyboardFocus: "composer",
      textSelected: false,
      hoverRow: null,
      increaseContrast: false,
      reduceTransparency: false,
      reduceMotion: false,
      slashCopy: {},
      bindings: { access: "", model: "" },
    },
  };
}
export function messages(): Row[] {
  return [
    {
      id: "history:message-0",
      commandId: "",
      chosen: {},
      value: { role: "user", text: "Make the headline" },
      open: false,
    },
    {
      id: "live:text-1",
      commandId: "text-1",
      chosen: {},
      value: { kind: "text", text: "Done. Headline now scales from 92 % …" },
      open: false,
    },
  ];
}
export function state(s: Partial<Snapshot> = {}, n: Partial<NativeFacts> = {}) {
  const p = fixture();
  Object.assign(p.snapshot, s);
  Object.assign(p.native, n);
  return p;
}
export function withRows(items: Row[], n: Partial<NativeFacts> = {}) {
  return state(
    { rows: { count: items.length, range: [0, items.length], items } },
    n,
  );
}
export const states: Record<string, () => Publication> = {
  empty: fixture,
  "empty-other-access": () => {
    const p = fixture();
    p.snapshot.settings.access = "supervised";
    return p;
  },
  "empty-extension": () => state({}, { extensionContext: true }),
  checking: () => state({}, { connection: "checking" }),
  "sign-in": () => state({}, { connection: "waiting" }),
  unavailable: () => state({}, { connection: "unavailable" }),
  loading: () => withRows(messages(), { loadingHistory: true }),
  working: () => state({ runId: "run", elapsedMs: 62_000 }, {}),
  stopping: () => state({ runId: "run", stopping: true, elapsedMs: 62_000 }),
  "awaiting-answer": () =>
    withRows(
      [
        {
          id: "live:q",
          commandId: "q",
          chosen: {},
          open: false,
          value: {
            id: "q",
            kind: "question",
            status: "open",
            transport: "reply",
            questions: [
              {
                id: "q",
                question:
                  "Apply the same entrance to Kicker? It would start 0.2 s after…",
                options: [{ label: "Yes" }, { label: "No" }],
              },
            ],
          },
        },
      ],
      { needsAnswer: true },
    ),
  hover: () =>
    withRows(
      [
        {
          id: "live:tool",
          commandId: "tool",
          chosen: {},
          open: true,
          value: {
            id: "tool",
            kind: "tool",
            toolName: "apply_commands",
            label: "Make the headline",
            detail: "apply_commands",
            status: "running",
            output: "Done.",
          },
        },
      ],
      { hoverRow: "live:tool" },
    ),
  focus: () => withRows(messages(), { keyboardFocus: "conversation" }),
  selected: () => withRows(messages(), { textSelected: true }),
  disabled: () => state({ composerDisabled: true }),
  error: () => {
    const p = withRows([
      {
        id: "error",
        commandId: "",
        chosen: {},
        open: false,
        value: {
          role: "assistant",
          error: true,
          text: "ChatGPT couldn’t be reached.",
        },
      },
    ]);
    p.snapshot.saveError = "synthetic";
    p.snapshot.stopError = "synthetic";
    return p;
  },
  "drag-drop": () => state({}, { dropTarget: true }),
  "multi-select-na": () => withRows(messages()),
  "60k": () => {
    const p = withRows(messages());
    p.snapshot.rows = {
      count: 60_000,
      range: [30_000, 30_002],
      items: messages(),
    };
    return p;
  },
  narrow: () =>
    withRows(messages(), { presentation: "docked", atMinimumDockWidth: true }),
  docked: () => withRows(messages(), { presentation: "docked" }),
  "increase-contrast": () => state({}, { increaseContrast: true }),
  "reduce-transparency": () => state({}, { reduceTransparency: true }),
  "reduce-motion": () => state({}, { reduceMotion: true }),
  /** The provider went quiet mid-turn: the status pill's amber card. */
  stalled: () => {
    const p = withRows(messages());
    Object.assign(p.snapshot, {
      runId: "run",
      elapsedMs: 52_000,
      stalled: { silentMs: 32_000 },
      activity: "Still waiting on ChatGPT…",
    });
    return p;
  },
};

/** A failed run_script reply, as the host sends it (`script.rs` outcome). */
export const FAILED_SCRIPT = JSON.stringify({
  ok: false,
  calls: "list_media, sample_media_frames (1 failed)",
  trace: [
    { index: 1, tool: "list_media", op: "list_media", label: "List media", ok: true, durationMs: 2, argsShape: { offset: 0, limit: 200 } },
    { index: 2, tool: "sample_media_frames", op: "sample_media_frames", label: "Sample source frames", ok: false, durationMs: 1, argsShape: { times: [10, 90, 180, 300], quality: "small" }, error: "Supply assetId or layerId." },
  ],
  changed: false,
  error: 'Line 3: Error: Call #2 (sample_media_frames, args {"times":[10,90,180,300],"quality":"small"}): Supply assetId or layerId.',
  failedCall: { index: 2, tool: "sample_media_frames", op: "sample_media_frames", label: "Sample source frames", argsShape: { times: [10, 90, 180, 300], quality: "small" }, error: "Supply assetId or layerId." },
});

/** Two finished turns with Changes cards (pm-panel-agentpanel `changes`):
 * the first taken back by its Undo, the second whole under its reply. */
export function changesRows(): Row[] {
  const turn = (n: number, ask: string, label: string, reply: string): Row[] => {
    const trace = { id: `t${n}`, durationMs: 48_000, steering: false, runId: `run-${n}` };
    return [
      { id: `history:m${n}`, commandId: "", chosen: {}, open: false, value: { role: "user", text: ask } },
      {
        id: `history:t${n}/0`, commandId: `tool-${n}`, chosen: {}, open: false, trace,
        value: { kind: "tool", toolName: "mcp__powermove__run_script", label, status: "completed", output: "{}" },
      },
      {
        id: `history:t${n}/1`, commandId: `text-${n}`, chosen: {}, open: false, trace,
        value: { kind: "text", text: reply, reply: true },
      },
    ];
  };
  return [
    ...turn(1, "tighten the middle", "Tighter middle", "Tightened the middle by 2.4 s."),
    ...turn(2, "warm up the opening and add an end card that says Charge anywhere", "Warm the opening",
      "Warmed the first three seconds and put the line on the end card."),
  ];
}
export function changesCards(): NonNullable<Snapshot["changes"]> {
  const span = (layerId: string, from: number, to: number, label: string, changed = false) =>
    ({ layerId, from, to, label, changed });
  return [
    {
      runId: "run-1", label: "Tighter middle", state: "undone", canUndo: false, canRedo: true, duration: 23,
      rows: [{ layerId: "c3", name: "IMG_6476", kind: "changed", type: "video", label: "teal",
        lines: ["Speed 1 → 1.2"], from: 9, to: 14 }],
      lanes: [[span("c1", 0, 9, "teal"), span("c3", 9, 14, "teal")]],
    },
    {
      runId: "run-2", label: "Warm the opening", state: "applied", canUndo: true, canRedo: false, duration: 23,
      rows: [
        { layerId: "wash", name: "Warm wash", kind: "added", type: "solid", label: "violet",
          lines: ["Added Blur"], from: 0, to: 3 },
        { layerId: "title", name: "Charge anywhere.", kind: "added", type: "text", label: "blue",
          lines: [], from: 20, to: 23 },
      ],
      lanes: [
        [span("title", 20, 23, "blue", true)],
        [span("wash", 0, 3, "violet", true)],
        [span("c1", 0, 9, "teal"), span("c3", 9, 14, "teal"), span("c4", 14, 23, "teal")],
        [span("music", 0, 22.5, "green")],
      ],
    },
  ];
}
states["changes"] = () => {
  const p = withRows(changesRows(), { presentation: "docked" });
  p.snapshot.changes = changesCards();
  return p;
};
