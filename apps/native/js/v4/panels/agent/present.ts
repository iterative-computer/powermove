/**
 * What the Agent panel shows, worked out from the model's rows. Pure: no
 * view, no host. Ported from the original app's panel so the two read the
 * same (activity-rows.ts, work-groups.ts, errors/presentation.ts,
 * slash-commands.ts and the conversation's copy).
 */
import type { Json } from "../../src/protocol";
import type { CutKind, ReviewCut, Row, Snapshot, ThreadSummary } from "./contract";

type Obj = Record<string, Json>;
const obj = (v: unknown): Obj =>
  v && typeof v === "object" && !Array.isArray(v) ? (v as Obj) : {};
export const str = (v: unknown) => (typeof v === "string" ? v : "");
const num = (v: unknown) =>
  typeof v === "number" && Number.isFinite(v) ? v : undefined;

// ── Durations ────────────────────────────────────────────────────────────

/** "4s", "1m 12s"; sub-second work reads "<1s", never "0s". */
export function durationLabel(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return "";
  const seconds = Math.round(ms / 1000);
  if (seconds < 1) return "<1s";
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ${seconds % 60}s`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}
/** "Working for 12s", "Worked for 2m 30s". */
export function workDuration(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  return seconds < 60
    ? `${seconds}s`
    : seconds < 3600
      ? `${Math.floor(seconds / 60)}m ${seconds % 60}s`
      : `${Math.floor(seconds / 3600)}h ${Math.floor((seconds % 3600) / 60)}m ${seconds % 60}s`;
}

// ── Tools ────────────────────────────────────────────────────────────────

export type ToolFamily =
  | "thread"
  | "run"
  | "edit"
  | "read"
  | "search"
  | "image"
  | "computer"
  | "panel"
  | "think"
  | "watch"
  | "listen"
  | "tool";
const FAMILY_RULES: [RegExp, ToolFamily][] = [
  [/^(probe_media|sample_media_frames|media_contact_sheet)$/, "watch"],
  [/^(media_waveform|transcribe_media|generate_captions)$/, "listen"],
  [/^export_captions$/, "panel"],
  [/^check_project$/, "panel"],
  [/^(run_script|script)$/, "panel"],
  [
    /^(delegate_task|orchestrator_capabilities|task_status|task_cancel|task_send)$/,
    "think",
  ],
  [/^thread_(launch|list|read|send|watch|unwatch|cancel)$/, "thread"],
  [
    /panel|workspace|project_state|render_frames|apply_commands|edit_video|rollback/,
    "panel",
  ],
  [/^(web|search|browse|fetch|grep|glob|find|ls$|list)|url/, "search"],
  [/^(bash|command|shell|terminal|exec|run|process)/, "run"],
  [
    /^(edit|write|create|patch|apply|delete|move|multiedit|notebook)|file_change/,
    "edit",
  ],
  [/^(read|view|cat)/, "read"],
  [/^(compact|wait$)/, "think"],
  [/^(image|render|draw|screenshot)/, "image"],
  [/^computer/, "computer"],
  [/^(agent|task|todo|plan)/, "think"],
];
const short = (toolName: unknown) => {
  const name = str(toolName).trim().toLowerCase();
  return name.startsWith("mcp__") ? name.split("__").at(-1) || name : name;
};
export function toolFamily(toolName?: unknown): ToolFamily {
  const name = short(toolName);
  if (!name) return "tool";
  for (const [pattern, family] of FAMILY_RULES)
    if (pattern.test(name)) return family;
  return "tool";
}
/** The SF Symbol for a tool family (the original's glyph set, natively). */
export const FAMILY_SYMBOL: Record<ToolFamily, string> = {
  thread: "bubble.left.and.bubble.right",
  run: "terminal",
  edit: "pencil",
  read: "doc.text",
  search: "magnifyingglass",
  image: "photo",
  computer: "display",
  panel: "sidebar.left",
  think: "sparkles",
  watch: "film",
  listen: "waveform",
  tool: "wrench.and.screwdriver",
};
const ACTION_RULES: [RegExp, string][] = [
  [/^delegate_task$/, "asked subagents"],
  [/^task_status$/, "checked on subagents"],
  [/^task_cancel$/, "stopped a subagent"],
  [/^task_send$/, "redirected a subagent"],
  [/^thread_launch$/, "started a thread"],
  [/^thread_send$/, "messaged a thread"],
  [/^thread_(watch|unwatch)$/, "followed a thread"],
  [/^thread_(read|list)$/, "checked threads"],
  [/^thread_cancel$/, "stopped a thread"],
  [/^orchestrator_capabilities$/, "checked available models"],
  [/^compact/, "compacted the conversation"],
  [/^view_image$/, "viewed images"],
  [/^wait$/, "waited"],
  [/^(agent|task)$/, "worked with subagents"],
  [/^get_project_state$/, "inspected the project"],
  [/^list_media$/, "inspected project media"],
  [/^replace_media$/, "replaced media"],
  [/^import_media(_to_timeline)?$/, "imported media"],
  [/^export_video$/, "exported a video"],
  [/^export_status$/, "checked an export"],
  [/^manage_media$/, "managed project media"],
  [/^get_panel_layout$/, "checked the panel layout"],
  [/^open_panel$/, "opened a panel"],
  [/^get_panel_state$/, "checked panel controls"],
  [/^interact_panel$/, "used panel controls"],
  [/^capture_panel$/, "captured a panel"],
  [/^computer_use_panel$/, "tested panel controls"],
  [/^get_workspace_state$/, "inspected the workspace"],
  [/^render_frames$/, "previewed composition frames"],
  [/^probe_media$/, "probed media"],
  [/^sample_media_frames$/, "sampled footage"],
  [/^media_contact_sheet$/, "built contact sheets"],
  [/^media_waveform$/, "mapped silences"],
  [/^transcribe_media$/, "transcribed speech"],
  [/^check_project$/, "checked the project"],
  [/^generate_captions$/, "captioned speech"],
  [/^export_captions$/, "exported captions"],
  [/^apply_commands$/, "edited the composition"],
  [/^(run_script|script)$/, "edited the composition"],
  [/^edit_video$/, "edited video clips"],
  [/^rollback_changes$/, "undid agent changes"],
  [/^(web|search|browse|fetch)|url/, "searched the web"],
  [/^(bash|command|shell|terminal|exec|run|process)/, "ran commands"],
  [/^(edit|write|create|patch|file|apply|delete|move)/, "edited files"],
  [/^(read|grep|glob|ls|list|find|view)/, "read files"],
  [/^(image|render|draw|screenshot)/, "generated images"],
  [/^computer/, "operated the computer"],
];
const ACTIVE_RULES: [RegExp, string][] = [
  [/^delegate_task$/, "Asking subagents"],
  [/^task_status$/, "Checking on subagents"],
  [/^task_cancel$/, "Stopping a subagent"],
  [/^task_send$/, "Redirecting a subagent"],
  [/^thread_launch$/, "Starting a thread"],
  [/^thread_send$/, "Messaging a thread"],
  [/^thread_(watch|unwatch)$/, "Following a thread"],
  [/^thread_(read|list)$/, "Checking threads"],
  [/^thread_cancel$/, "Stopping a thread"],
  [/^get_project_state$/, "Inspecting the project"],
  [/^list_media$/, "Inspecting project media"],
  [/^replace_media$/, "Replacing media"],
  [/^import_media(_to_timeline)?$/, "Importing media"],
  [/^export_video$/, "Exporting a video"],
  [/^export_status$/, "Checking an export"],
  [/^manage_media$/, "Managing project media"],
  [/^get_panel_layout$/, "Checking the panel layout"],
  [/^open_panel$/, "Opening a panel"],
  [/^get_panel_state$/, "Checking panel controls"],
  [/^interact_panel$/, "Using panel controls"],
  [/^capture_panel$/, "Capturing a panel"],
  [/^computer_use_panel$/, "Testing panel controls"],
  [/^get_workspace_state$/, "Inspecting the workspace"],
  [/^render_frames$/, "Previewing frames"],
  [/^probe_media$/, "Probing media"],
  [/^sample_media_frames$/, "Sampling footage"],
  [/^media_contact_sheet$/, "Building contact sheets"],
  [/^media_waveform$/, "Mapping silences"],
  [/^transcribe_media$/, "Transcribing speech"],
  [/^check_project$/, "Checking the project"],
  [/^generate_captions$/, "Captioning speech"],
  [/^export_captions$/, "Exporting captions"],
  [/^(apply_commands|run_script|script)$/, "Editing the composition"],
  [/^edit_video$/, "Editing video clips"],
  [/^rollback_changes$/, "Undoing agent changes"],
  [/^(web|search|browse|fetch)|url/, "Searching the web"],
  [/^(bash|command|shell|terminal|exec|run|process)/, "Running a command"],
  [/^(edit|write|create|patch|file|apply|delete|move)/, "Editing files"],
  [/^(read|grep|glob|ls|list|find|view)/, "Reading files"],
  [/^(image|render|draw|screenshot)/, "Generating images"],
  [/^computer/, "Operating the computer"],
];
function activeAction(toolName?: unknown): string {
  const name = short(toolName);
  if (!name) return "Working";
  for (const [pattern, action] of ACTIVE_RULES)
    if (pattern.test(name)) return action;
  return `Using ${name.replace(/[_-]+/g, " ")}`;
}
const isScriptTool = (toolName: unknown) =>
  /^(run_script|script)$/.test(short(toolName));
/** What a script still running is doing, as its settled row will say it:
 * the host reads its source (`scriptIntent`), since the row never carries it. */
const WORKING = "Working in the project";
const WORKED = "Worked in the project";
function runningScript(intent: unknown): string {
  return intent === "watch" ? "Watching footage" : WORKING;
}
/** Powermove's own tool, by its own name: Codex and Aero name it bare,
 * Claude Code and compatible clients `mcp__powermove__<name>`, exactly. A
 * server named `powermove__aux` names its tools `mcp__powermove__aux__…`:
 * another server's tool is never Powermove's. */
const ownTool = (toolName: unknown): string | undefined => {
  const name = str(toolName).trim();
  if (name.startsWith("mcp__powermove__")) {
    const own = name.slice("mcp__powermove__".length);
    return own && !own.includes("__") ? own.toLowerCase() : undefined;
  }
  return name.toLowerCase().startsWith("mcp__") ? undefined : name.toLowerCase();
};
/** True when a string looks like raw JS/TS source rather than a human label. */
export function looksLikeScript(text: string): boolean {
  const s = text.trim();
  if (!s) return false;
  return (
    /^(const|let|var|await|return|async|function|for|if|try)\b/.test(s) ||
    /\bpm\.[a-z]/i.test(s) ||
    s.includes("=>") ||
    s.includes("⏎") ||
    (s.includes(";") && s.includes("("))
  );
}
function cleanUndoLabel(undo: string): string {
  return undo
    .replace(/^One Undo step:\s*/i, "")
    .replace(/^Agent\s*·\s*/i, "")
    .replace(/\.$/, "")
    .trim();
}
/** Indices of non-task tool errors that recovered via a later succeeding non-task tool in the same sequence. */
function recoveredToolIndices(steps: Obj[]): Set<number> {
  let lastSuccess = -1;
  for (let i = steps.length - 1; i >= 0; i--) {
    const v = steps[i]!;
    if (v.kind === "tool" && !v.task && v.status !== "error" && v.status !== "running") {
      lastSuccess = i;
      break;
    }
  }
  const recovered = new Set<number>();
  for (let i = 0; i < steps.length; i++) {
    const v = steps[i]!;
    if (v.kind === "tool" && !v.task && v.status === "error" && i < lastSuccess) {
      recovered.add(i);
    }
  }
  return recovered;
}
/** Tools named exactly, as a person says what they did (Aero's ops run as
 * these names, so its rows read the same as MCP's). They outrank the
 * family words ("read 1 file") a prefix like read_ or list_ would give. */
const NAMED: Record<string, string> = {
  render_effect_lab: "previewed an effect",
  get_timeline: "read the timeline",
  get_3d_scene: "read the 3D scene",
  list_effects: "listed effects",
  list_extensions: "listed extensions",
  check_extension: "checked an extension",
  publish_extensions: "saved to Powermove",
  fork_builtin_extension: "forked a built-in extension",
  stage_fork_rebase: "rebased an extension",
  read_docs: "read the docs",
  read_extension_files: "read extension files",
  edit_extension_files: "edited extension files",
  update_plan: "updated the plan",
  undo_extension_change: "undid an extension change",
  edit_layer_strips: "edited timeline strips",
  edit_3d: "edited the 3D scene",
  select_layers: "selected layers",
  update_svg_from_file: "updated an SVG layer",
  run_command: "ran a menu command",
  panel_begin: "started a panel",
  panel_build: "built a panel",
};
export function toolAction(toolName?: unknown): string {
  const name = short(toolName);
  if (!name) return "used a tool";
  if (Object.hasOwn(NAMED, name)) return NAMED[name];
  for (const [pattern, action] of ACTION_RULES)
    if (pattern.test(name)) return action;
  return `used ${name.replace(/[_-]+/g, " ")}`;
}
const THREAD_LABELS: Record<string, string> = {
  thread_launch: "Started a thread",
  thread_send: "Messaged a thread",
  thread_watch: "Following a thread",
  thread_unwatch: "Stopped following a thread",
  thread_read: "Read a thread",
  thread_list: "Checked threads",
  thread_cancel: "Stopped a thread",
};
/** The chip for a thought is its opening: first sentence, one line. */
export function thoughtLead(text: string): string {
  const flat = String(text ?? "")
    .replace(/\*\*/g, "")
    .replace(/\s+/g, " ")
    .trim();
  const sentence = flat.match(/^.{12,}?[.!?](\s|$)/)?.[0]?.trim();
  const lead = sentence && sentence.length < flat.length ? sentence : flat;
  return lead.length > 96 ? `${lead.slice(0, 95).trimEnd()}…` : lead;
}
const basename = (path: string) =>
  path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
const capital = (text: string) => text.replace(/^./, (c) => c.toUpperCase());

/** What a harness's own tool label says, while it runs and once it's done. */
const VERBS: Record<string, [string, string]> = {
  run: ["Running", "Ran"],
  edit: ["Editing", "Edited"],
  "edit notebook": ["Editing", "Edited"],
  write: ["Writing", "Wrote"],
  read: ["Reading", "Read"],
  search: ["Searching", "Searched"],
  "search web": ["Searching the web for", "Searched the web for"],
  list: ["Listing", "Listed"],
  fetch: ["Fetching", "Fetched"],
  plan: ["Updating the plan", "Updated the plan"],
  "view image": ["Viewing", "Viewed"],
  wait: ["Waiting", "Waited"],
};
/** Tools whose generic label ("Get project state") reads better as what
 * they did ("Inspected the project") once they're done. */
const DOINGS = new Set<ToolFamily>([
  "panel", "watch", "listen", "think", "image", "computer", "tool",
]);
/** A row's verb: the harness's label, in the tense of where the tool is. */
export function toolVerb(step: Obj): string {
  // What the call came to (a model is needed, a transcription runs on)
  // outranks what the tool would have done.
  if (step.outcome === "pending" || step.outcome === "needs-model")
    return settledLabel(step);
  const running = step.status === "running";
  const label = str(step.label).trim();
  const known = VERBS[label.toLowerCase()];
  if (known) return known[running ? 0 : 1];
  const name = short(step.toolName);
  const generic = !label || label.toLowerCase() === name.replace(/[_-]+/g, " ");
  if (
    !running &&
    generic &&
    (DOINGS.has(toolFamily(step.toolName)) || Object.hasOwn(NAMED, name)) &&
    !THREAD_LABELS[name]
  )
    return capital(toolAction(step.toolName));
  return settledLabel(step);
}
const searchesWeb = (toolName: unknown) =>
  /^(web|browse|fetch|search$)|url/.test(short(toolName));
/**
 * What a run of tools did, counted as a person would say it: "Ran 3
 * commands · edited 2 files · searched the web · 1 failed". Powermove's own
 * tools keep their specific words ("inspected the project").
 */
export function workSummary(
  steps: Obj[],
  failures = true,
): string {
  const counts = new Map<string, number>();
  const files = new Set<string>();
  const layers = new Set<string>();
  const recovered = recoveredToolIndices(steps);
  let failed = 0;
  let untouchedFailures = 0;
  const scriptEdits: string[] = [];
  // Scripts that only looked, in their own words ("Check clip 3 of 12").
  const looks: string[] = [];
  for (let i = 0; i < steps.length; i++) {
    const v = steps[i]!;
    if (v.kind !== "tool") continue;
    if (v.status === "error" && !recovered.has(i)) failed++;
    const family = toolFamily(v.toolName);
    const composition = COMPOSITION_EDITS.test(short(v.toolName));
    const effects = callEffects(v);
    // One that hasn't answered, or was stopped first, says nothing it did.
    if (noReply(v)) continue;
    // A script that failed before it changed anything did nothing but fail.
    if (v.status === "error" && isScriptTool(v.toolName) && untouched(v)) {
      untouchedFailures++;
      continue;
    }
    // A script that edited the project in its own words says them.
    const own = str(v.detail).trim();
    if (
      v.status !== "error" && isScriptTool(v.toolName) && effects.changed === true &&
      own && !looksLikeScript(own)
    ) {
      if (!scriptEdits.length) counts.set("script edits", 0);
      scriptEdits.push(own);
      continue;
    }
    const quiet = v.status !== "error" && isScriptTool(v.toolName) && effects.changed === false;
    const watched =
      Array.isArray(effects.trace) &&
      effects.trace.some((s) => obj(s).op === "script.watch" && obj(s).ok !== false);
    const said = watched ? ["watched footage"] : [];
    // A look the script named says what it looked at, not "inspected".
    if (quiet && !said.length && isScriptTool(v.toolName) && own && !looksLikeScript(own)) {
      if (!looks.length) counts.set("looks", 0);
      looks.push(own);
      continue;
    }
    const keys = !quiet
      ? []
      : said.length
        ? said
        : ["inspected the project"];
    const key = keys[0] ?? (composition
      ? "composition"
      : Object.hasOwn(NAMED, short(v.toolName))
        ? toolAction(v.toolName)
      : family === "run" || family === "read" || family === "edit"
        ? family
        : family === "search"
          ? searchesWeb(v.toolName) ? "web" : "search"
          : v.outcome === "pending"
            ? "started a transcription"
            : v.outcome === "needs-model"
              ? "needs a transcription model"
              : toolAction(v.toolName));
    for (const one of keys.length ? keys : [key]) counts.set(one, (counts.get(one) ?? 0) + 1);
    if (family === "edit" && !composition && key === "edit" && v.status !== "error")
      for (const f of str(v.detail).split(/,\s*/))
        if (f.trim()) files.add(basename(f.trim()));
    if (composition && v.status !== "error")
      for (const id of editedLayers(v.output)) layers.add(id);
  }
  const parts = [...counts].map(([key, n]) => {
    const many = (one: string, other: string) => (n === 1 ? one : other);
    switch (key) {
      case "run":
        return many("ran 1 command", `ran ${n} commands`);
      case "read":
        return many("read 1 file", `read ${n} files`);
      case "edit": {
        const f = files.size || n;
        return f === 1 ? "edited 1 file" : `edited ${f} files`;
      }
      case "looks":
        return lookedAt(looks).replace(/^./, (c) => c.toLowerCase());
      case "script edits":
        return scriptEdits.length === 1
          ? scriptEdits[0]!.replace(/^./, (c) => c.toLowerCase())
          : `made ${scriptEdits.length} edits`;
      case "composition":
        // Edits already counted or named say the composition changed.
        return layers.size === 0
          ? scriptEdits.length ? "" : "edited the composition"
          : layers.size === 1
            ? "edited 1 layer"
            : `edited ${layers.size} layers`;
      case "web":
        return many("searched the web", `searched the web ${n} times`);
      case "search":
        return many("searched once", `searched ${n} times`);
      default:
        // Edits already counted or named say the composition changed.
        return key === "edited the composition" && scriptEdits.length ? "" : key;
    }
  });
  if (!parts.some(Boolean) && untouchedFailures) parts.push("changed nothing");
  if (failed && failures) parts.push(`${failed} didn’t finish`);
  return capital(parts.filter(Boolean).join(" · "));
}

/** Verbs a look's label starts with, as the finished group says them. */
const LOOKED: Record<string, string> = {
  check: "checked", inspect: "inspected", read: "read", review: "reviewed", scan: "scanned",
  measure: "measured", compare: "compared", render: "rendered", sample: "sampled", find: "found",
  list: "listed", preview: "previewed", verify: "verified", probe: "probed", view: "viewed",
  look: "looked", count: "counted", analyze: "analyzed", test: "tested", load: "loaded", open: "opened",
};
/**
 * What a run of read-only scripts looked at, in their own words: one says
 * itself; a series that differs only in one number reads as what was done
 * across its range ("Check clip 1 of 12" … "Check clip 4 of 12": "Checked
 * clips 1–4 of 12"); others read as the first and how many more. The work
 * is done, so a known verb always reads in the past ("Checked clip 3 of 12").
 */
export function lookedAt(labels: string[]): string {
  const unique = [...new Set(labels)];
  const done = (label: string) =>
    label.replace(/^([A-Za-z]+)/, (verb) => {
      const past = LOOKED[verb.toLowerCase()];
      return past ? (verb[0] === verb[0]!.toUpperCase() ? past[0]!.toUpperCase() + past.slice(1) : past) : verb;
    });
  if (unique.length <= 1) return done(unique[0] ?? "");
  const NUMBER = /\d+/;
  const shape = (l: string) => l.replace(NUMBER, "#");
  const numbers = unique.map((l) => Number(l.match(NUMBER)?.[0]));
  if (unique.every((l) => NUMBER.test(l) && shape(l) === shape(unique[0]!))) {
    const lo = Math.min(...numbers);
    const hi = Math.max(...numbers);
    const run = hi - lo + 1 === numbers.length;
    // The thing counted, many of it: "clip #" reads "clips #".
    const many = done(shape(unique[0]!)).replace(/\b([A-Za-z]+) #/, (_, noun: string) =>
      `${/s$/i.test(noun) ? noun : /[^aeiou]y$/i.test(noun) ? `${noun.slice(0, -1)}ies` : `${noun}s`} #`);
    return many.replace("#", run ? `${lo}–${hi}` : numbers.join(", "));
  }
  return unique.length === 2
    ? `${done(unique[0]!)} · ${done(unique[1]!).replace(/^./, (c) => c.toLowerCase())}`
    : `${done(unique[0]!)} and ${unique.length - 1} more`;
}

/** Whether a script changed the project, by its reply or what its call kept
 * whole. */
function changed(step: Obj): unknown {
  return callEffects(step).changed ?? replyObject(str(step.output))?.changed;
}
const untouched = (step: Obj): boolean => changed(step) === false;
/** A script that ended, or goes on, without a word of what it changed. */
const noReply = (step: Obj): boolean =>
  isScriptTool(step.toolName) && /^(running|continued|error)$/.test(str(step.status)) &&
  typeof changed(step) !== "boolean";
/** What a call did (`trace::effects`); a Powermove script's row from
 * before reads its own reply. */
function callEffects(step: Obj): Obj {
  const effects = obj(step.effects);
  if (Array.isArray(effects.trace)) return effects;
  const own = ownTool(step.toolName);
  const reply = own === "run_script" || own === "script" ? replyObject(str(step.output)) : undefined;
  if (!reply || !Array.isArray(reply.trace)) return effects;
  const calls = reply.trace.map(obj);
  return {
    ...reply,
    count: num(reply.count) ?? calls.length,
  };
}
/**
 * What a turn that ended in an error left in the project: the edits it made
 * before the error row (since the person's request), and the last one's
 * own words. `steps` is 0 when the turn did no work at all.
 */
export function keptBefore(
  rows: Row[],
  errorRow: string,
): { edits: number; steps: number; label: string } {
  const at = rows.findIndex((r) => r.id === errorRow || (r.commandId && r.commandId === errorRow));
  let edits = 0;
  let steps = 0;
  let label = "";
  for (let i = (at < 0 ? rows.length : at) - 1; i >= 0; i--) {
    const v = rows[i]!.value as Obj;
    if (v.role === "user" && v.steering !== true) break;
    if (v.kind !== "tool") continue;
    steps++;
    const script = isScriptTool(v.toolName);
    const changed = script
      ? callEffects(v).changed === true
      : COMPOSITION_EDITS.test(short(v.toolName)) && v.status !== "error";
    if (!changed) continue;
    edits++;
    const own = str(v.detail).trim();
    if (!label && own && !looksLikeScript(own)) label = own;
  }
  return { edits, steps, label };
}
/** Powermove's edits of the composition, worded as layers, not files. */
const COMPOSITION_EDITS = /^(apply_commands|edit_layer_strips|edit_3d)$/;
/** The layers an edit's reply names as changed or new. */
function editedLayers(output: unknown): string[] {
  try {
    const reply = JSON.parse(str(output)) as Obj;
    return [reply.changedLayerIds, reply.newIds]
      .flatMap((ids) => (Array.isArray(ids) ? ids : []))
      .filter((id): id is string => typeof id === "string");
  } catch {
    return [];
  }
}

/** A tool's own words once it settles (a transcription still pending…). */
function settledLabel(step: Obj): string {
  const label = str(step.label) || str(step.title);
  if (step.outcome === "pending") return "Started a transcription";
  if (step.outcome === "needs-model") return "Needs a transcription model";
  return (
    label || toolAction(step.toolName).replace(/^./, (c) => c.toUpperCase())
  );
}

// ── Activity rows (one turn's trail) ─────────────────────────────────────

export type Status = "running" | "partial" | "error" | "done";
export interface ToolDetail {
  /** The row the model knows (for Stop on a subagent). */
  rowId: string;
  sourceId: string;
  kind: "tool" | "thought";
  id: string;
  label: string;
  status: string;
  detail: string;
  output: string;
  family: ToolFamily;
  span: string;
  /** The row's verb ("Ran", "Edited") and what it acted on, on one line. */
  verb: string;
  target: string;
  /** The whole call (a long command), when the line says less. */
  call: string;
  exitCode?: number;
  task?: Obj;
  progress?: string;
  /** A transcription tool found no speech model: offer Settings › Transcription. */
  needsModel?: boolean;
  /** True when a later call in the same group succeeded after this error. */
  recovered?: boolean;
  /** A failed script in plain words; its whole reply stays in `output`. */
  failure?: ScriptFailure;
  /** Inner Powermove operations from a succeeding `run_script`; raw reply stays in `output`. */
  trace?: ScriptTrace;
}
/** What a failed `run_script` came to: the error, and the call that failed
 * (its label, op and argument shape) when a call failed. */
export interface ScriptFailure {
  error: string;
  /** "Line 3", when the error names the script's line. */
  line: string;
  call: string;
  op: string;
  args: string;
  calls: number;
}
export interface ScriptTraceStep {
  label: string;
  op: string;
  durationMs?: number;
  ok: boolean;
}
export interface ScriptTrace {
  steps: ScriptTraceStep[];
  undo: string;
  changed: boolean;
  /** How many calls the script made, when more than its steps list. */
  count?: number;
}
/** A tool's reply as an object: the JSON itself, an MCP content list, or
 * JSON after a harness's prefix ("Error: {…}"). */
function replyObject(output: string): Obj | undefined {
  const text = output.trim();
  const parse = (s: string): unknown => {
    try {
      return JSON.parse(s);
    } catch {
      return undefined;
    }
  };
  let value = parse(text);
  if (value === undefined && text.indexOf("{") > 0) value = parse(text.slice(text.indexOf("{")));
  if (Array.isArray(value)) {
    const part = value.find((p) => obj(p).type === "text");
    value = part ? parse(str(obj(part).text)) : undefined;
  }
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Obj) : undefined;
}
/** A failed script's reply (`{ok:false, error, failedCall, trace}`), or
 * what its call kept whole (`trace::effects`), in words a person reads;
 * any other output is not one. */
export function scriptFailure(output: string | Obj): ScriptFailure | undefined {
  const reply = typeof output === "string" ? replyObject(output) : output;
  if (!reply || reply.ok !== false || !Array.isArray(reply.trace) || !str(reply.error)) return undefined;
  const failed = reply.failedCall ? obj(reply.failedCall) : undefined;
  const whole = str(reply.error).trim();
  const line = /^Line (\d+):/.exec(whole)?.[1];
  // The call's own message; else the error without its "Line n:" and
  // "Call #n (op, args …):" prefixes, which the rows below say.
  const error =
    str(failed?.error).trim() ||
    whole
      .replace(/^Line \d+:\s*/, "")
      .replace(/^(?:Uncaught\s+)?(?:Error:\s*)?/, "")
      .replace(/^Call #\d+ \([^,]+, args [\s\S]*?\):\s*/, "");
  const shape = failed?.argsShape;
  return {
    error,
    line: line ? `Line ${line}` : "",
    call: str(failed?.label),
    op: str(failed?.op) || str(failed?.tool),
    args: shape === undefined || shape === null ? "" : JSON.stringify(shape),
    calls: num(reply.count) ?? reply.trace.length,
  };
}
/** A succeeding script's structured reply (`{ok:true, trace:[...], undo?}`),
 * or what its call kept whole (`trace::effects`). */
export function scriptTrace(output: string | Obj): ScriptTrace | undefined {
  const reply = typeof output === "string" ? replyObject(output) : output;
  if (!reply || reply.ok !== true || !Array.isArray(reply.trace)) return undefined;
  const steps: ScriptTraceStep[] = [];
  for (const item of reply.trace) {
    const entry = obj(item);
    const op = str(entry.op) || str(entry.tool);
    const label = str(entry.label) || op.replace(/[_-]+/g, " ");
    if (!label) continue;
    const durationMs = num(entry.durationMs);
    steps.push({
      label,
      op,
      ...(durationMs !== undefined ? { durationMs } : {}),
      ok: entry.ok !== false,
    });
  }
  const undo = cleanUndoLabel(str(reply.undo));
  if (!steps.length && !undo) return undefined;
  const count = num(reply.count) ?? 0;
  return {
    steps,
    undo,
    changed: reply.changed === true,
    ...(count > steps.length ? { count } : {}),
  };
}
export interface ToolsRow {
  kind: "tools";
  key: string;
  label: string;
  /** Active present-tense verb while running; editorial outcome when settled. */
  title: string;
  summary: string;
  status: Status;
  failedCount: number;
  toolCount: number;
  meta: string;
  details: ToolDetail[];
  tooltip?: string;
}
export type Activity =
  | { kind: "text"; key: string; text: string; row: Row }
  | { kind: "thought"; key: string; text: string; live: boolean }
  | { kind: "question"; key: string; row: Row }
  | ToolsRow;

interface Step {
  row: Row;
  v: Obj;
}
// Older recordings store only the operation label, newer ones may also
// have an op. Skip bookkeeping and prefer a change over its setup reads.
const TRACE_ACTIONS: Record<string, string> = {
  "get 3d scene": "Checked 3D scene",
  "edit 3d": "Edited 3D scene",
  "get panel layout": "Checked panel layout",
  "get panel state": "Checked panel controls",
  "interact panel": "Used panel controls",
  "computer use panel": "Tested panel controls",
  "capture panel": "Captured panel",
  "get workspace state": "Checked workspace layout",
  "list commands": "Checked available commands",
  "store search": "Searched the store",
  "publish extensions": "Updated extensions",
  "read timeline": "Read timeline",
  "get timeline": "Read timeline",
  "list media": "Checked project media",
  "update layer": "Updated layer",
  "delete layers": "Deleted layers",
  "update composition": "Updated composition",
  "add composition": "Added composition",
  "run delete composition": "Removed composition",
  "script.watch": "Watched footage",
};
function traceCaption(trace: ScriptTrace): string {
  let read = "";
  for (const step of trace.steps) {
    if (!step.ok) continue;
    if (step.op === "script.watch" && /^Watched /.test(step.label)) return step.label;
    const key = (step.op || step.label).toLowerCase().replace(/_/g, " ");
    const action = Object.hasOwn(TRACE_ACTIONS, key) ? TRACE_ACTIONS[key] : "";
    if (!action) continue;
    if (/^(Edited|Updated|Added|Deleted|Tested|Used)/.test(action)) return action;
    if (!read || key === "get 3d scene" || (read === "Read timeline" && key === "get panel state"))
      read = action;
  }
  return read;
}

// Summarize familiar commands without copying arguments, home directories,
// environment assignments or script bodies onto the collapsed line.
function commandCaption(command: string): string {
  const inDocs = /\/api["']?\s*(?:;|&&)/.test(command);
  for (const part of command.split("⏎", 1)[0]!.split(/\s*(?:;|&&)\s*/)) {
    const cmd = part.split("|", 1)[0]!.trim();
    if (/^(?:bun|npm|pnpm|yarn|cargo) (?:run )?test\b/.test(cmd)) return "Ran tests";
    const wait = cmd.match(/^sleep (\d+(?:\.\d+)?)s?$/);
    if (wait) return `Waited ${wait[1]}s`;
    if (/^python3?\b/.test(cmd)) return "Ran Python script";
    if (/^node\s/.test(cmd)) return "Ran Node script";
    if (/^git status\b/.test(cmd)) return "Checked Git status";
    if (/^git diff\b/.test(cmd)) return "Reviewed changes";
    const search = /^(?:rg|grep)\s/.test(cmd);
    if (!search && !/^(?:cat|head|tail|sed -n)\s/.test(cmd)) continue;
    const file = cmd.match(/(?:^|[\s/"'])([\w.-]+\.(?:[cm]?[jt]sx?|rs|py|md|css|html|json))["']?$/i)?.[1];
    if (file) return (search ? "Searched " : "Read ") + file;
    if (search) return inDocs ? "Searched API docs" : "Searched files";
  }
  if (/(?:^|;|&&)\s*ls(?:\s|$)/.test(command)) return "Listed files";
  if (command === "pwd") return "Checked working folder";
  return "";
}

function targetCaption(v: Obj, detail: string): string {
  const name = short(v.toolName);
  if (name === "get_3d_scene") return "Checked 3D scene";
  if (name === "get_timeline") return "Read timeline";
  const subject = str(v.subjectName);
  if (subject) return capital(toolAction(name)) + " · " + subject;
  if (!detail) return "";
  if (/^(bash|shell|exec_command|command_execution)$/.test(name)) return commandCaption(detail);
  if (/^(read|edit|write)(_file)?$/.test(name) && !/[,\n⏎]/.test(detail)) {
    const verb = name.startsWith("read") ? "Read" : name.startsWith("write") ? "Wrote" : "Edited";
    return verb + " " + basename(detail);
  }
  if (name === "capture_panel" && /^[\w -]+$/.test(detail))
    return detail === "window" ? "Captured window" : "Captured " + detail + " panel";
  return "";
}

function compactCaption(captions: string[], fallback: string): string {
  const unique = [...new Set(captions)];
  const [first, second] = unique;
  if (!first) return fallback;
  if (!second) return first;
  // Leave room for the disclosure and status in the narrow dock.
  const pair = first.length + second.length <= (unique.length === 2 ? 42 : 36);
  const label = pair ? first + " · " + second.replace(/^[A-Z](?=[a-z])/, (c) => c.toLowerCase()) : first;
  const more = unique.length - (pair ? 2 : 1);
  return more ? label + " +" + more : label;
}

// In the narrow turn header, lead with a named task before generic counts.
function turnSummary(steps: Obj[]): string {
  const summary = workSummary(steps);
  if (!/^(Inspected the project|Ran \d+ commands?|Made \d+ edits|Edited the composition)\b/.test(summary))
    return summary;
  for (let i = steps.length - 1; i >= 0; i--) {
    const v = steps[i]!;
    if (v.kind !== "tool" || !isScriptTool(v.toolName) || v.status !== "done") continue;
    const label = str(v.detail).trim();
    if (!label || label === v.toolName || looksLikeScript(label)) continue;
    const rest = summary.split(" · ").filter((part) => part.toLowerCase() !== label.toLowerCase());
    return [label, ...rest].join(" · ");
  }
  return summary;
}

function groupedToolRow(work: Step[]): ToolsRow {
  const steps = work.filter((s) => s.v.kind === "tool");
  const thoughts = work.filter((s) => s.v.kind === "thought");
  const recoveredIdx = recoveredToolIndices(steps.map((s) => s.v));
  const recoveredSteps = new Set<Step>();
  for (const idx of recoveredIdx) recoveredSteps.add(steps[idx]!);
  const failedCount = steps.filter(
    (s) => s.v.status === "error" && !recoveredSteps.has(s),
  ).length;
  const settled = steps.filter((s) => s.v.status !== "running").length;
  const thinking = thoughts.some((s) => s.v.live === true);
  const status: Status =
    steps.some((s) => s.v.status === "running") || thinking
      ? "running"
      : failedCount === settled && failedCount > 0
        ? "error"
        : failedCount > 0
          ? "partial"
          : "done";
  const started = work
    .map((s) => num(s.v.startedAt))
    .filter((n): n is number => n !== undefined);
  const ended = work
    .map((s) => num(s.v.endedAt))
    .filter((n): n is number => n !== undefined);
  const span =
    started.length && ended.length && status !== "running"
      ? durationLabel(Math.max(...ended) - Math.min(...started))
      : "";
  const taskCount = steps.filter((s) => s.v.task).length;
  const callCount = steps.length - taskCount;
  const label = steps.length
    ? [
        taskCount ? `${taskCount} ${taskCount === 1 ? "task" : "tasks"}` : "",
        callCount
          ? `${callCount} tool ${callCount === 1 ? "call" : "calls"}`
          : "",
      ]
        .filter(Boolean)
        .join(" · ")
    : thinking
      ? "Thinking"
      : span
        ? `Thought for ${span}`
        : "Thought";
  const summary = steps.length
    ? workSummary(steps.map((s) => s.v), false) || (status === "running" ? WORKING : WORKED)
    : label;
  const meta =
    status === "running"
      ? ""
      : [
          status === "error"
            ? "Didn’t finish"
            : status === "partial"
              ? `${failedCount} didn’t finish`
              : "",
          span,
        ]
          .filter(Boolean)
          .join(" · ");
  const intents: string[] = [];
  const actions: string[] = [];
  const supporting: string[] = [];
  const details: ToolDetail[] = work
    .map((s): ToolDetail => {
      const v = s.v;
      const s0 = num(v.startedAt),
        s1 = num(v.endedAt);
      const each =
        s0 !== undefined && s1 !== undefined ? durationLabel(s1 - s0) : "";
      if (v.kind === "thought") {
        const live = v.live === true;
        return {
          sourceId: s.row.id,
          rowId: s.row.commandId,
          kind: "thought",
          id: str(v.id),
          label: live ? "Thinking" : each ? `Thought for ${each}` : "Thought",
          status: live ? "running" : "done",
          detail: thoughtLead(str(v.label)),
          output: str(v.label),
          family: "think",
          span: "",
          verb: live ? "Thinking" : each ? `Thought for ${each}` : "Thought",
          target: thoughtLead(str(v.label)),
          call: "",
        };
      }
      const name = short(v.toolName);
      const thread = obj(v.thread);
      const task = v.task ? obj(v.task) : undefined;
      const rawOutput = task?.status === "cancelled" ? "" : str(v.output);
      // What the call kept whole beside its cut output (`trace::effects`);
      // a row from before reads its output.
      const effects = obj(v.effects);
      const reply = Array.isArray(effects.trace) ? effects : rawOutput;
      const failure = v.status === "error" ? scriptFailure(reply) : undefined;
      const trace = v.status !== "error" ? scriptTrace(reply) : undefined;
      const rawDetail =
        str(v.detail) && str(v.detail) !== str(v.toolName) ? str(v.detail) : "";
      const script = isScriptTool(v.toolName);
      let rowLabel = THREAD_LABELS[name] ?? settledLabel(v);
      let rowVerb = THREAD_LABELS[name] ?? toolVerb(v);
      let rowDetail = str(thread.title) || str(v.subjectName) || rawDetail;
      let rowTarget =
        str(thread.title) ||
        str(v.subjectName) ||
        (rawDetail ? rawDetail.replace(/\s+/g, " ") : "");
      let rowCall = rawDetail;
      let caption = "";
      let named = false;
      if (script) {
        const cleanDetail = looksLikeScript(rawDetail) ? "" : rawDetail;
        const generic = /^(run script|script|edited the composition|(?:mcp__powermove__)?run_script)$/i.test(rowVerb.trim());
        const intent =
          cleanDetail ||
          (trace?.undo && !/^(?:run script|only the interface changed|the script's changes|another edit landed|one undo step)/i.test(trace.undo)
            && !looksLikeScript(trace.undo) ? trace.undo : "");
        if (generic && intent) {
          rowVerb = intent;
          rowLabel = intent;
          caption = intent;
          named = true;
        } else if (generic && trace?.steps.length) {
          caption = traceCaption(trace);
          rowVerb = trace.steps[0]!.label;
          rowLabel = rowVerb;
        } else if (generic) {
          rowVerb =
            v.status === "running"
              ? runningScript(v.scriptIntent)
              : v.status === "error"
                ? failure?.call
                  ? `Couldn’t ${failure.call.replace(/^./, (c) => c.toLowerCase())}`
                  : "The script stopped"
                : noReply(v)
                  ? WORKED
                  : effects.lookup === true
                    ? "Read the pm API"
                    : untouched(v) || trace?.changed === false
                      ? "Inspected the project"
                      : "Edited the composition";
          rowLabel = rowVerb;
        } else if (!looksLikeScript(rowVerb)) {
          caption = rowVerb;
          named = true;
        }
        // Never leak raw script source into the inline target or call box.
        if (
          rowTarget === rowVerb ||
          looksLikeScript(rowTarget) ||
          rowTarget === rawDetail.replace(/\s+/g, " ")
        ) {
          rowTarget =
            trace && (trace.count ?? trace.steps.length) > 1
              ? `${trace.count ?? trace.steps.length} calls`
              : trace &&
                  trace.steps.length === 1 &&
                  trace.steps[0]!.label !== rowVerb
                ? trace.steps[0]!.label
                : "";
          rowDetail = rowTarget;
        }
        if (looksLikeScript(rowCall) || rowCall === rowVerb) {
          rowCall = "";
        }
        if (obj(v.effects).lookup === true && !caption) caption = "Read API docs";
      } else {
        caption = targetCaption(v, rawDetail);
      }
      if (caption && v.status === "done") {
        if (named) intents.push(caption);
        else if (/^(?:Captured window|Read API docs|Waited |Ran (?:Python|Node) script)/.test(caption))
          supporting.push(caption);
        else actions.push(caption);
      }
      return {
        sourceId: s.row.id,
        rowId: s.row.commandId,
        kind: "tool",
        id: str(v.id),
        label: rowLabel,
        status: str(v.status),
        detail: rowDetail,
        // Opened: what it printed, or its error (the call has its own well).
        output: rawOutput,
        family: toolFamily(v.toolName),
        span: each,
        verb: rowVerb,
        target: rowTarget,
        call: rowCall,
        ...(num(v.exitCode) !== undefined ? { exitCode: num(v.exitCode) } : {}),
        ...(task ? { task, progress: str(task.progress) } : {}),
        ...(v.outcome === "needs-model" ? { needsModel: true } : {}),
        ...(recoveredSteps.has(s) ? { recovered: true } : {}),
        ...(failure ? { failure } : {}),
        ...(trace ? { trace } : {}),
      };
    })
    .filter((d) => !!d.label);
  let title = summary;
  if (status === "running") {
    const runningStep = [...steps].reverse().find((s) => s.v.status === "running");
    if (runningStep) {
      const runningDetail = str(runningStep.v.detail);
      if (
        isScriptTool(runningStep.v.toolName) &&
        runningDetail &&
        !looksLikeScript(runningDetail)
      ) {
        title = runningDetail;
      } else if (isScriptTool(runningStep.v.toolName)) {
        title = runningScript(runningStep.v.scriptIntent);
      } else {
        title = activeAction(runningStep.v.toolName);
      }
    } else if (thinking) {
      title = "Thinking";
    }
  } else if (status === "done" || status === "partial") {
    title = compactCaption([...intents, ...actions, ...supporting], summary);
  }
  const anyFailed = failedCount > 0 || recoveredSteps.size > 0;
  const toolDetails = details.filter((d) => d.kind === "tool");
  const tooltip =
    status !== "running" && steps.length > 1
      ? [
          summary,
          ...toolDetails.map((d) =>
            anyFailed
              ? `${
                  d.recovered
                    ? "Retried"
                    : d.status === "error"
                      ? "Didn’t finish"
                      : d.status === "continued"
                        ? "Continued"
                        : "Succeeded"
                } · ${d.verb}`
              : d.verb,
          ),
        ].join("\n")
      : undefined;
  return {
    kind: "tools",
    key: `tools-${work[0]?.row.id ?? "activity"}`,
    label,
    title,
    summary,
    status,
    failedCount,
    toolCount: steps.length,
    meta,
    details,
    ...(tooltip ? { tooltip } : {}),
  };
}
/**
 * One turn's steps as the original reads them: calls share one group;
 * prose, reasoning and questions break it, so the trail stays in order.
 */
export function activity(steps: Row[]): Activity[] {
  const out: Activity[] = [];
  let work: Step[] = [];
  const flush = () => {
    if (work.length) out.push(groupedToolRow(work));
    work = [];
  };
  for (const row of steps) {
    const v = row.value;
    const kind = str(v.kind);
    if (kind === "text") {
      const text = str(v.text);
      if (!text.trim()) continue;
      flush();
      out.push({ kind: "text", key: row.id, text, row });
    } else if (kind === "thought") {
      if (!str(v.label).trim()) continue;
      flush();
      out.push({
        kind: "thought",
        key: row.id,
        text: str(v.label),
        live: v.live === true,
      });
    } else if (kind === "question") {
      flush();
      out.push({ kind: "question", key: row.id, row });
    } else if (kind === "tool") {
      work.push({ row, v });
    } else flush();
  }
  flush();
  return out;
}

// ── The conversation ─────────────────────────────────────────────────────

export interface Message {
  key: string;
  /** The model's id for the row (Try Again names the failed turn). */
  rowId: string;
  role: "user" | "assistant" | "trace";
  value: Obj;
  steps: Row[];
  durationMs?: number;
  steering: boolean;
  /** The running turn's trace (rows still streaming). */
  live: boolean;
  /** A trace the person stopped. */
  stopped?: boolean;
}
export type Entry =
  | { kind: "message"; key: string; message: Message; pending?: boolean }
  | {
      kind: "work";
      key: string;
      label: string;
      summary: string;
      items: Message[];
      /** The person's own words during the turn (steers): shown while folded. */
      said: Message[];
      /** The person stopped it. */
      stopped?: boolean;
      /** The turn still runs: the directions in it the agent hasn't answered. */
      live?: { unanswered: Set<string> };
    };

// These messages were saved as errors by earlier desktop versions.
const stopPlaceholders = new Set([
  "The run was stopped.",
  "Stopped.",
  "The Codex run was cancelled.",
  "The Claude run was cancelled.",
]);
const savedCompletionPlaceholders = new Set([
  "The run was stopped.",
  "The task was stopped.",
  "Agent runtime stopped.",
  "The model run ended.",
  "Stopped.",
  "The Codex run was cancelled.",
  "The Claude run was cancelled.",
  "ChatGPT generation completed without a result.",
  "Claude generation completed without a result.",
]);

/** Archived steps carry their trace message; group them back into it. */
export function messages(s: Snapshot): Message[] {
  const out: Message[] = [];
  let live: Message | undefined;
  for (const row of s.rows.items) {
    const v = row.value as Obj;
    if (row.id.startsWith("live:")) {
      if (!live) {
        live = {
          key: `live-${row.id}`,
          rowId: "",
          role: "trace",
          value: {},
          steps: [],
          steering: false,
          live: true,
        };
        out.push(live);
      }
      live.steps.push(row);
      continue;
    }
    const trace = obj((row as Row & { trace?: Json }).trace);
    if (str(trace.id)) {
      const last = out.at(-1);
      if (
        last &&
        last.role === "trace" &&
        last.rowId === `history:${str(trace.id)}`
      )
        last.steps.push(row);
      else {
        const duration = num(trace.durationMs);
        out.push({
          key: row.id,
          rowId: `history:${str(trace.id)}`,
          role: "trace",
          value: {},
          steps: [row],
          ...(duration !== undefined ? { durationMs: duration } : {}),
          steering: trace.steering === true,
          live: false,
          ...(trace.stopped === true ? { stopped: true } : {}),
        });
      }
      continue;
    }
    // A bare step (an older publication or a window that begins mid-trace).
    if (v.kind && !v.role) {
      const last = out.at(-1);
      if (last && last.role === "trace" && !last.live) last.steps.push(row);
      else
        out.push({
          key: row.id,
          rowId: "",
          role: "trace",
          value: {},
          steps: [row],
          steering: false,
          live: false,
        });
      continue;
    }
    const role = v.role === "user" ? "user" : "assistant";
    if (
      role === "assistant" &&
      v.error === true &&
      savedCompletionPlaceholders.has(str(v.text).trim())
    ) {
      // A turn the person stopped ends on that, quietly (not an error).
      if (stopPlaceholders.has(str(v.text).trim()))
        out.push({
          key: row.id,
          rowId: row.id,
          role: "assistant",
          value: { stopped: true },
          steps: [],
          steering: false,
          live: false,
        });
      continue;
    }
    out.push({
      key: row.id,
      rowId: row.id,
      role,
      value: v,
      steps: [],
      steering: v.steering === true,
      live: false,
    });
  }
  return out;
}
const isPrompt = (m: Message) => m.role === "user" && !m.steering;
/** A turn has one reply: the message its run settled on (`reply`, in as
 * many rows as it streamed in), or else its last message, what the agent
 * said after its last step. Any other message (a note between steps, an
 * answer a repair replaced, a status after the answer) is part of the work. */
function trailing(steps: Row[]) {
  const settled = steps.filter((step) => step.value.reply === true);
  if (settled.length)
    return { work: steps.filter((step) => step.value.reply !== true), reply: settled };
  const cut = steps.at(-1)?.value.kind === "text" ? steps.length - 1 : steps.length;
  return { work: steps.slice(0, cut), reply: steps.slice(cut) };
}
function fold(
  body: Message[],
): { work: Message[]; reply: Message[]; durationMs?: number; stopped?: boolean } | null {
  const last = body.at(-1);
  if (!last) return null;
  // A stopped turn folds whole: what it did before the stop.
  if (last.role === "trace" && last.stopped && !last.live) {
    const durations = body.flatMap((m) => (m.durationMs === undefined ? [] : [m.durationMs]));
    return {
      work: body,
      reply: [],
      stopped: true,
      ...(durations.length ? { durationMs: Math.max(...durations) } : {}),
    };
  }
  const work: Message[] = [];
  const reply: Message[] = [];
  let end = body.length;
  if (last.role === "assistant") {
    reply.push(last);
    end -= 1;
    const before = body[end - 1];
    // An answer of its own is the reply, and the prose before it is work; an
    // error or a result card keeps the words that led to it.
    const answered = last.value.error !== true && str(last.value.text).trim() !== "";
    if (!answered && before?.role === "trace" && !before.steering) {
      const split = trailing(before.steps);
      if (split.reply.length) {
        end -= 1;
        if (split.work.length)
          work.push({
            ...before,
            key: `${before.key}:work`,
            steps: split.work,
          });
        reply.unshift({
          ...before,
          key: `${before.key}:reply`,
          steps: split.reply,
        });
      }
    }
  } else if (last.role === "trace") {
    const split = trailing(last.steps);
    if (!split.reply.length) return null;
    end -= 1;
    if (split.work.length)
      work.push({ ...last, key: `${last.key}:work`, steps: split.work });
    reply.push({ ...last, key: `${last.key}:reply`, steps: split.reply });
  } else return null;
  work.unshift(...body.slice(0, end));
  // Visual replies are deliverables: they stay in view. So does a step that
  // needs a speech model: its Open Transcription Settings is the way on.
  const artifacts = work.filter(
    (m) =>
      (Array.isArray(m.value.visualReplies) &&
        m.value.visualReplies.length > 0) ||
      m.steps.some((step) => step.value.outcome === "needs-model"),
  );
  for (let i = work.length - 1; i >= 0; i--)
    if (artifacts.includes(work[i]!)) work.splice(i, 1);
  reply.unshift(...artifacts);
  if (!work.length) return null;
  // Stopped, whatever followed it (an error card, a message sent again).
  const stopped = work.some((m) => m.stopped === true);
  const durations = body
    .filter((m) => m.role === "trace" && m.durationMs !== undefined)
    .map((m) => m.durationMs!);
  return {
    work,
    reply,
    ...(stopped ? { stopped: true } : {}),
    ...(durations.length ? { durationMs: Math.max(...durations) } : {}),
  };
}
const liveWork = (key: string, s: Snapshot, items: Message[], unanswered: Set<string>): Entry => ({
  kind: "work",
  key,
  label: s.elapsedMs === null ? "Working" : `Working for ${workDuration(s.elapsedMs)}`,
  summary: turnSummary(items.flatMap((m) => m.steps.map((row) => row.value as Obj))),
  items,
  said: items.filter((m) => m.role === "user"),
  live: { unanswered },
});
/** The words of a finished turn's reply, whole, as Copy takes them. */
export function replyText(list: Entry[]): string {
  return list
    .flatMap((e) => (e.kind === "message" && e.message.role !== "user" ? [e.message] : []))
    .flatMap((m) =>
      m.role === "assistant"
        ? m.value.error === true || m.value.stopped === true ? [] : [str(m.value.text)]
        : m.steps.filter((row) => row.value.kind === "text").map((row) => str(row.value.text)))
    .filter((text) => text.trim() !== "")
    .join("\n\n");
}
/** A long message folds to its first lines (null: it is short enough whole). */
export function foldedMessage(text: string): string | null {
  const wide = 44; // characters on a line of a docked panel's bubble
  const lines = (part: string) => Math.max(1, Math.ceil(part.length / wide));
  const total = text.split("\n").reduce((sum, part) => sum + lines(part), 0);
  if (total <= 12) return null;
  const kept: string[] = [];
  let room = 8;
  for (const part of text.split("\n")) {
    if (lines(part) > room) {
      if (room > 0) kept.push(part.slice(0, room * wide).replace(/\s+\S*$/, ""));
      break;
    }
    kept.push(part);
    room -= lines(part);
  }
  return kept.join("\n").trimEnd();
}
/** One thing a running turn shows: a message whole, or one row of its trace
 * (`only`: which of a run of tool calls). */
export type Latest =
  | { kind: "message"; message: Message }
  | { kind: "row"; message: Message; row: Activity; only?: Set<number> };
/** How many of a running turn's latest steps stand in view. */
export const LATEST_STEPS = 4;
/**
 * What a running turn shows while its work is folded: its latest steps, a
 * window that rolls on in place, so a long turn never grows down the panel.
 * What the person said, asked for or must act on always stays; the step in
 * flight is the live line's.
 */
export function latestWork(items: Message[], keep = LATEST_STEPS): Latest[] {
  const out: Latest[] = [];
  let left = keep;
  for (const message of [...items].reverse()) {
    if (message.role !== "trace") {
      out.push({ kind: "message", message });
      continue;
    }
    for (const row of activity(message.steps).reverse()) {
      // A finished batch takes one line, so a burst of commands doesn't
      // push the agent's last update out of the rolling window.
      if (row.kind === "tools" && (row.status !== "done" ||
          row.details.some((d) => d.needsModel || d.task || d.recovered))) {
        const only = new Set<number>();
        for (let i = row.details.length - 1; i >= 0; i--) {
          const d = row.details[i]!;
          if (d.status === "running" && !d.task) continue;
          if (d.needsModel || (d.task && d.status === "running")) only.add(i);
          else if (left > 0) {
            only.add(i);
            left--;
          }
        }
        if (only.size) out.push({ kind: "row", message, row, only });
      } else if (row.kind === "question") out.push({ kind: "row", message, row });
      else if (left > 0) {
        out.push({ kind: "row", message, row });
        left--;
      }
    }
  }
  return out.reverse();
}
/**
 * A turn reads prompt → "Worked for 2m 30s" → answer; the work it did folds
 * behind that row. The running turn has the same row in the same place,
 * counting ("Working for 12s").
 */
export function entries(s: Snapshot, list = messages(s)): Entry[] {
  // Queued messages wait above the composer (`s.queue`), not in the thread.
  list = list.filter((message) => message.value.delivery !== "queued");
  const out: Entry[] = [];
  const running = s.runId !== null;
  // A direction sent mid-run reads "Steering" until the agent shows anything
  // after it: the trailing steering messages with nothing following them.
  const unanswered = new Set<string>();
  if (running)
    for (let k = list.length - 1; k >= 0; k--) {
      const m = list[k]!;
      if (m.role !== "user" || !m.steering) break;
      unanswered.add(m.key);
    }
  const plain = (m: Message) =>
    out.push({
      kind: "message",
      key: m.key,
      message: m,
      ...(unanswered.has(m.key) ? { pending: true } : {}),
    });
  let i = 0;
  while (i < list.length && !isPrompt(list[i]!)) plain(list[i++]!);
  while (i < list.length) {
    const start = i;
    let end = start + 1;
    while (end < list.length && !isPrompt(list[end]!)) end++;
    i = end;
    plain(list[start]!);
    const body = list.slice(start + 1, end);
    if (running && end === list.length) {
      out.push(liveWork(`work-${list[start]!.key}`, s, body, unanswered));
      continue;
    }
    const grouped = fold(body);
    if (!grouped) {
      body.forEach(plain);
      continue;
    }
    const work = grouped.work.flatMap((m) => m.steps.map((row) => row.value as Obj));
    out.push({
      kind: "work",
      key: `work-${list[start]!.key}`,
      label: grouped.stopped
        ? grouped.durationMs === undefined
          ? "Stopped"
          : `You stopped after ${workDuration(grouped.durationMs)}`
        : grouped.durationMs === undefined
          ? "Work"
          : `Worked for ${workDuration(grouped.durationMs)}`,
      summary: turnSummary(work),
      items: grouped.work,
      said: grouped.work.filter((m) => m.role === "user"),
      ...(grouped.stopped ? { stopped: true } : {}),
    });
    grouped.reply.forEach(plain);
  }
  if (running && !out.some((e) => e.kind === "work" && e.live))
    out.push(liveWork("work-live", s, [], unanswered));
  return out;
}

// ── Errors ───────────────────────────────────────────────────────────────

export interface ErrorPresentation {
  title: string;
  message: string;
  details: string;
}
/** A provider's JSON error (`{"type":"error","error":{"message":…}}`) in words. */
function unwrap(raw: string): string {
  const text = raw.trim();
  const start = text.indexOf("{");
  if (start < 0) return text;
  try {
    const value = obj(JSON.parse(text.slice(start)));
    const inner = obj(value.error);
    const message =
      str(inner.message) ||
      str(value.message) ||
      str(value.detail) ||
      str(inner.type) ||
      str(value.error);
    if (!message) return text;
    const prefix = text
      .slice(0, start)
      .trim()
      .replace(/[:\s]+$/, "");
    return prefix && !/^error$/i.test(prefix)
      ? `${prefix}: ${message}`
      : message;
  } catch {
    return text;
  }
}
/** Built-in names for the models Powermove offers, by id without its
 *  `pm/<provider>/` prefix. */
const KNOWN_MODELS: Record<string, string> = {
  "claude-opus-5-6": "Claude Opus 5.6",
  "claude-sonnet-5-6": "Claude Sonnet 5.6",
  "claude-opus-5-5": "Claude Opus 5.5",
  "claude-sonnet-5-5": "Claude Sonnet 5.5",
  "claude-haiku-5-5": "Claude Haiku 5.5",
  "claude-fable-5-2": "Claude Fable 5.2",
  "gpt-6.3-astra": "GPT-6.3 Astra",
  "gpt-6.2-sol": "GPT-6.2 Sol",
  "gpt-6.1-sol": "GPT-6.1 Sol",
  "gpt-6-sol": "GPT-6 Sol",
  "gpt-6-luna": "GPT-6 Luna",
  "gemini-3-pro": "Gemini 3 Pro",
  "gemini-3-flash": "Gemini 3 Flash",
};
/** How a model the catalogue doesn't list is named: a built-in name, else
 *  its id made readable
 *  (`pm/anthropic/claude-opus-5-5` → "Claude Opus 5.5"); never a `pm/` or
 *  provider prefix. */
export function modelDisplayName(id: string): string {
  const bare = (id.startsWith("pm/") ? id.slice(3) : id).split("/").pop() ?? id;
  const key = bare.toLowerCase().replace(/(\d)\.(\d)/g, "$1-$2");
  const known = KNOWN_MODELS[bare.toLowerCase()] ?? KNOWN_MODELS[key];
  if (known) return known;
  const words = bare.split(/[-_\s]+/).filter(Boolean);
  if (!id.includes("/") || words.length === 0) return bare;
  const out: string[] = [];
  for (const word of words) {
    const last = out[out.length - 1];
    // Version digits join with dots ("5-5" → "5.5").
    if (/^\d+$/.test(word) && last && /^\d+(\.\d+)*$/.test(last)) out[out.length - 1] = `${last}.${word}`;
    else out.push(/^gpt$/i.test(word) ? "GPT" : word.charAt(0).toUpperCase() + word.slice(1));
  }
  // "GPT 6.2 Sol" reads as OpenAI writes it: "GPT-6.2 Sol".
  return out.join(" ").replace(/^GPT (\d)/, "GPT-$1");
}
/** Error text with every catalogue id (`pm/<provider>/<model>`) named. */
export function nameModels(text: string): string {
  return text.replace(/\bpm\/[a-z0-9-]+\/[A-Za-z0-9._-]*[A-Za-z0-9]/g, (id) => modelDisplayName(id));
}
/** An error's words without the provider's request id ("(request id
 * req_7f3a91)", "Request ID: abc-123"), which Details keeps. */
export function withoutRequestId(text: string): string {
  return text
    .replace(/\s*[([]\s*(?:x-)?request[ _-]?id\s*[:=]?\s*[\w.-]+\s*[)\]]/gi, "")
    .replace(/[\s.;,]*(?:x-)?request[ _-]?id\s*[:=]?\s*[\w.-]*\d[\w.-]*\.?/gi, "")
    .trim();
}
/** The title of every sign-in failure; the card then offers a sign-in. */
export const SIGN_IN_TITLE = "Sign-in needs attention";
/** Diagnostics stay available; nobody has to decipher a transport log. */
export function presentError(
  raw: string,
  /** Who answered (the provider's name), so the title says who failed. */
  who?: string,
): ErrorPresentation {
  const details = raw.trim();
  const text = nameModels(unwrap(details));
  const result = (title: string, message: string) => ({
    title,
    message,
    details,
  });
  const outdated = text.match(
    /(Claude Code|Codex(?: CLI)?)\s+v?(\d+(?:\.\d+)+)\s+does not support this model;?\s*version\s+v?(\d+(?:\.\d+)+)\s+or newer/i,
  );
  if (
    outdated ||
    /(?:requires?|needs?) a newer version of (Claude Code|Codex)/i.test(text)
  ) {
    const claude = /claude/i.test(outdated?.[1] ?? text);
    return result(
      `Update ${claude ? "Claude Code" : "Codex"} to use this model`,
      "This model needs a newer version than the one Powermove has. Install the update, then try again.",
    );
  }
  if (/active writer|saved agent session couldn[’']t reopen/i.test(text))
    return result(
      "Agent session couldn’t reopen",
      "Try sending your request again. If it repeats, restart Powermove to reconnect the agent.",
    );
  if (
    /already (?:active|running).*conversation|run .*already active/i.test(text)
  )
    return result(
      "Conversation is busy",
      "Wait for the current run to finish, or stop it before sending your request again.",
    );
  if (
    /no rollout found|(?:thread|session).{0,80}(?:not found|could not be resumed)/i.test(
      text,
    )
  )
    return result(
      "Couldn’t reopen the conversation",
      "Send your request again. If this continues, start a new conversation.",
    );
  if (/rate.?limit|\b429\b|\b503\b|overloaded|usage limit|high demand|over capacity/i.test(text))
    return result(
      who ? `${who} is busy right now` : "Agent is temporarily unavailable",
      "Wait a moment, then send your request again. Check your account if you’ve reached a usage limit.",
    );
  if (
    /not signed in|not logged in|signed out|logged out|login required|unauthorized|\b401\b|authenticat|oauth|(?:session|token|login).{0,20}expired|sign.{0,8}again/i.test(
      text,
    )
  )
    return result(
      SIGN_IN_TITLE,
      // A login can fail once while it renews and work on the next try.
      /could not be refreshed|refresh/i.test(text)
        ? "Try again. If it keeps happening, sign in again."
        : "Sign in again, then send your request again.",
    );
  if (/too long|timed? out|timeout/i.test(text))
    return result(
      who ? `${who} took too long to answer` : "The request timed out",
      "Check the current result before trying again; the agent may have completed part of the work.",
    );
  if (/ENOSPC|disk.{0,10}full|no space left/i.test(text))
    return result(
      "Your disk is full",
      "Free up some storage, then try the operation again.",
    );
  if (/EACCES|EPERM|permission denied/i.test(text))
    return result(
      "File access was denied",
      "Choose a location you can access, or check the app’s file permissions in System Settings.",
    );
  if (
    /network|ECONNRESET|ENOTFOUND|fetch failed|connection.{0,30}(?:interrupted|closed|refused)|stream disconnected/i.test(
      text,
    )
  )
    return result(
      who && /stream disconnected|ECONNRESET|connection.{0,30}closed/i.test(text)
        ? `${who} stopped responding`
        : who
          ? `The connection to ${who} was interrupted`
          : "Connection interrupted",
      "Check your internet connection, then try again.",
    );
  if (
    /invalid (?:result|section)|returned.{0,30}invalid|response format.*rejected|without a result/i.test(
      text,
    )
  )
    return result(
      "The agent couldn’t finish the result",
      "Review any changes already made, then send your request again.",
    );
  // A request id is for support, not for reading: it stays in Details.
  const readable = withoutRequestId(text.replace(/^(?:The agent failed:\s*|Error:\s*)+/i, ""));
  const technical =
    /(?:\b(?:TypeError|ReferenceError|SyntaxError)\b|\bat \S+ \(|thread\/|code -\d+|\b[A-Z_]{4,}:|^[[{])/.test(
      readable,
    );
  return result(
    "Something needs attention",
    !technical && readable && readable.length <= 400
      ? readable
      : "This operation couldn’t finish. Try again; if it continues, open Details to see what happened.",
  );
}

// ── Markdown, as native text ─────────────────────────────────────────────

export interface Run {
  href?: string;
  t: string;
  b?: true;
  i?: true;
  c?: true;
  a?: true;
  /** A moment of the composition: pressed, the playhead goes there. */
  at?: true;
}
export type Block =
  | { kind: "p"; runs: Run[] }
  | { kind: "h"; level: number; runs: Run[] }
  | { kind: "li"; marker: string; depth: number; runs: Run[] }
  | { kind: "quote"; runs: Run[] }
  | { kind: "code"; text: string }
  | { kind: "rule" }
  | { kind: "image"; alt: string; path: string; remote: boolean }
  | { kind: "table"; headers: Run[][]; rows: Run[][][] };

function normalizeLinkDest(raw: string): string | null {
  let dest = raw.trim();
  if (!dest) return null;
  const angle = dest.startsWith("<") && dest.endsWith(">");
  if (angle) {
    dest = dest.slice(1, -1).trim();
  } else {
    dest = dest.replace(/\s+(?:"[^"]*"|'[^']*')\s*$/, "").trim();
  }
  if (!dest || dest.includes("\0") || /[\r\n]/.test(dest)) return null;
  if (/^https?:\/\/.+/i.test(dest)) {
    if (!angle && /\s/.test(dest)) return null;
    return dest;
  }
  if (/^mailto:\S+/i.test(dest)) {
    if (!angle && /\s/.test(dest)) return null;
    return dest;
  }
  if (/^file:\/\/(?:localhost)?\/.*/i.test(dest)) return dest;
  if (/^\/(?:[^/]|$)/.test(dest) || /^~\/.*/.test(dest)) return dest;
  return null;
}

function trimBareUrl(raw: string): { url: string; trailing: string } {
  // Keep paired delimiters in paths, IPv6 hosts and JSON query values.
  // Only unmatched closers and prose punctuation can trail the link.
  const closers: string[] = [];
  let end = 0;
  for (let i = 0; i < raw.length; i++) {
    const ch = raw[i]!;
    if (ch === "(") closers.push(")");
    else if (ch === "[") closers.push("]");
    else if (ch === "{") closers.push("}");
    else if (ch === closers.at(-1)) closers.pop();
    else if (/[.,;:!?'"\])}]/.test(ch)) continue;
    end = i + 1;
  }
  return { url: raw.slice(0, end), trailing: raw.slice(end) };
}

/** Scans a Markdown `[label](dest)` starting at `openBracket`, supporting
 * angle brackets, balanced parentheses, and unescaped macOS paths with spaces. */
function scanMarkdownLink(
  text: string,
  openBracket: number,
  refs?: ReadonlyMap<string, string>,
): { end: number; label: string; dest: string } | null {
  if (text[openBracket] !== "[") return null;
  let i = openBracket + 1;
  let bracketDepth = 1;
  while (i < text.length) {
    const ch = text[i]!;
    if (ch === "\n") return null;
    if (ch === "\\") {
      i += 2;
      continue;
    }
    if (ch === "[") bracketDepth++;
    else if (ch === "]") {
      bracketDepth--;
      if (bracketDepth === 0) break;
    }
    i++;
  }
  if (bracketDepth !== 0 || i >= text.length) return null;
  const label = text.slice(openBracket + 1, i);
  if (!label) return null;
  const after = i + 1;
  if (text[after] === "(") {
    let j = after + 1;
    let depth = 1;
    let inAngle = text[j] === "<";
    let closeParen = -1;
    while (j < text.length) {
      const ch = text[j]!;
      if (ch === "\n") break;
      if (inAngle) {
        if (ch === ">") inAngle = false;
      } else if (ch === "(") {
        depth++;
      } else if (ch === ")") {
        depth--;
        if (depth === 0) {
          closeParen = j;
          break;
        }
      }
      j++;
    }
    if (closeParen < 0) return null;
    return {
      end: closeParen + 1,
      label,
      dest: text.slice(after + 1, closeParen),
    };
  }
  if (refs && refs.size > 0) {
    if (text[after] === "[") {
      const closeRef = text.indexOf("]", after + 1);
      if (closeRef > after && !text.slice(after + 1, closeRef).includes("\n")) {
        const key = (text.slice(after + 1, closeRef) || label).trim().toLowerCase();
        const dest = refs.get(key);
        if (dest) return { end: closeRef + 1, label, dest };
      }
    } else {
      const dest = refs.get(label.trim().toLowerCase());
      if (dest) return { end: after, label, dest };
    }
  }
  return null;
}

export type MarkdownImageMatch = {
  start: number;
  end: number;
  alt: string;
  path: string;
  remote: boolean;
};

const IMAGE_PATH_EXT = /\.(png|jpe?g|webp|gif|bmp|svg|avif)$/i;

function normalizeImageDest(raw: string): { path: string; remote: boolean } | null {
  let dest = raw.trim();
  if (!dest) return null;
  if (dest.startsWith("<") && dest.endsWith(">")) {
    dest = dest.slice(1, -1).trim();
  } else {
    // Strip optional markdown title `"..."` or `'...'` at the end.
    dest = dest.replace(/\s+(?:"[^"]*"|'[^']*')\s*$/, "").trim();
  }
  if (!dest) return null;
  if (/^https?:\/\//i.test(dest)) {
    return { path: dest, remote: true };
  }
  // Inline previews and their buttons must match the native reply media path.
  if (/^file:\/\//i.test(dest) || dest.startsWith("/") || dest.startsWith("~/")) {
    let local = dest.replace(/^file:\/\//i, "");
    try {
      local = decodeURIComponent(local);
    } catch {
      // keep raw path if percent-encoding is malformed
    }
    return local ? { path: local, remote: false } : null;
  }
  if (IMAGE_PATH_EXT.test(dest)) {
    return { path: dest, remote: false };
  }
  return null;
}

/** Finds `![alt](dest)` tokens, supporting macOS paths with spaces (e.g. `Application Support`)
 * and balanced parentheses in filenames. */
export function findMarkdownImages(text: string): MarkdownImageMatch[] {
  const out: MarkdownImageMatch[] = [];
  let i = 0;
  while (i < text.length) {
    const bang = text.indexOf("![", i);
    if (bang < 0) break;
    const closeBracket = text.indexOf("]", bang + 2);
    if (closeBracket < 0 || text[closeBracket + 1] !== "(") {
      i = bang + 2;
      continue;
    }
    const alt = text.slice(bang + 2, closeBracket);
    if (alt.includes("\n")) {
      i = bang + 2;
      continue;
    }
    let j = closeBracket + 2;
    let depth = 1;
    let inAngle = text[j] === "<";
    let closeParen = -1;
    while (j < text.length) {
      const ch = text[j]!;
      if (ch === "\n") break;
      if (inAngle) {
        if (ch === ">") inAngle = false;
      } else if (ch === "(") {
        depth++;
      } else if (ch === ")") {
        depth--;
        if (depth === 0) {
          closeParen = j;
          break;
        }
      }
      j++;
    }
    if (closeParen < 0) {
      i = closeBracket + 2;
      continue;
    }
    const rawDest = text.slice(closeBracket + 2, closeParen);
    const parsed = normalizeImageDest(rawDest);
    if (parsed) {
      out.push({
        start: bang,
        end: closeParen + 1,
        alt: alt.trim(),
        path: parsed.path,
        remote: parsed.remote,
      });
      i = closeParen + 1;
    } else {
      i = closeBracket + 2;
    }
  }
  return out;
}

function imageBaseName(path: string): string {
  const clean = path.split(/[?#]/)[0] ?? path;
  const parts = clean.split(/[\\/]/).filter(Boolean);
  return parts.at(-1) ?? path;
}

/** Inline emphasis, code and links as styled runs; no markup is executed. */
/** "0:12", "1:02:03", "0:06.5" or "00:00:12:05"; not a clock time ("3:20 pm"). */
const TIMECODE =
  /(?<![\w:./])(?:\d{1,2}:){1,3}[0-5]\d(?:\.\d{1,3})?(?![\w:]|\.\d|\s?[ap]\.?m\b)/gi;
/** Shapes a frame comes in, which read as times but never are. */
const RATIOS = new Set(["9:16", "10:16", "9:21", "16:10"]);
function moments(text: string): Run[] {
  const runs: Run[] = [];
  let from = 0;
  for (const m of text.matchAll(TIMECODE)) {
    if (RATIOS.has(m[0])) continue;
    if (m.index > from) runs.push({ t: text.slice(from, m.index) });
    runs.push({ t: m[0], at: true, href: `timeline:${m[0]}` });
    from = m.index + m[0].length;
  }
  if (from < text.length) runs.push({ t: text.slice(from) });
  return runs;
}

export function inline(
  text: string,
  refs?: ReadonlyMap<string, string>,
  allowLinks = true,
): Run[] {
  const images = findMarkdownImages(text);
  if (images.length > 0) {
    const runs: Run[] = [];
    let cursor = 0;
    for (const img of images) {
      if (img.start > cursor) {
        runs.push(...inline(text.slice(cursor, img.start), refs, allowLinks));
      }
      const label = img.alt || imageBaseName(img.path) || "Image";
      if (img.remote && allowLinks) runs.push({ t: label, a: true, href: img.path });
      else runs.push({ t: label, c: true });
      cursor = img.end;
    }
    if (cursor < text.length) {
      runs.push(...inline(text.slice(cursor), refs, allowLinks));
    }
    return runs;
  }
  const runs: Run[] = [];
  const push = (run: Run) => {
    if (!run.t) return;
    const last = runs.at(-1);
    if (
      last &&
      !!last.b === !!run.b &&
      !!last.i === !!run.i &&
      !!last.c === !!run.c &&
      !!last.a === !!run.a &&
      last.href === run.href
    )
      last.t += run.t;
    else runs.push(run);
  };
  const say = (t: string) => (allowLinks ? moments(t).forEach(push) : push({ t }));
  const pattern =
    /(`+)([^`]+?)\1|\*\*([^*]+?)\*\*|__([^_]+?)__|(?<![\w*])\*([^*\s][^*]*?)\*(?!\w)|(?<![\w_])_([^_\s][^_]*?)_(?![\w])|<((?:https?:\/\/|mailto:|file:\/\/)[^>\s]+)>|(?<![\w/])(https?:\/\/[^\s<>]+)|\[/g;
  let at = 0;
  let m: RegExpExecArray | null;
  while ((m = pattern.exec(text)) !== null) {
    const start = m.index;
    if (start < at) continue;
    if (m[0] === "[") {
      if (!allowLinks) continue;
      const link = scanMarkdownLink(text, start, refs);
      if (!link) continue;
      say(text.slice(at, start));
      const href = normalizeLinkDest(link.dest);
      if (href) {
        for (const r of inline(link.label, refs, false)) {
          push({ ...r, a: true, href });
        }
      } else {
        push({ t: link.label, c: true });
      }
      at = link.end;
      pattern.lastIndex = at;
      continue;
    }
    say(text.slice(at, start));
    if (m[2] !== undefined) {
      // A time set in code is still a time.
      const time = allowLinks ? moments(m[2]) : [];
      push(time.length === 1 && time[0]!.at ? time[0]! : { t: m[2], c: true });
    }
    else if (m[3] !== undefined || m[4] !== undefined)
      for (const r of inline(m[3] ?? m[4]!, refs, allowLinks)) push({ ...r, b: true });
    else if (m[5] !== undefined || m[6] !== undefined)
      for (const r of inline(m[5] ?? m[6]!, refs, allowLinks)) push({ ...r, i: true });
    else if (m[7] !== undefined) {
      const href = allowLinks ? normalizeLinkDest(m[7]) : null;
      if (href) {
        const display = /^mailto:/i.test(m[7]) ? m[7].slice(7) : m[7];
        push({ t: display, a: true, href });
      } else push({ t: m[7] });
    } else if (m[8] !== undefined) {
      if (allowLinks) {
        const { url, trailing } = trimBareUrl(m[8]);
        const href = normalizeLinkDest(url);
        if (href) {
          push({ t: url, a: true, href });
          if (trailing) push({ t: trailing });
        } else {
          push({ t: m[8] });
        }
      } else {
        push({ t: m[8] });
      }
    }
    at = start + m[0].length;
  }
  say(text.slice(at));
  return runs;
}
export function markdown(source: string): Block[] {
  const blocks: Block[] = [];
  const rawLines = source.replace(/\r\n?/g, "\n").split("\n");
  // Collect reference-style link definitions `[id]: url` outside fenced code blocks.
  const refs = new Map<string, string>();
  const lines: string[] = [];
  let refFence: string | null = null;
  for (const line of rawLines) {
    const f = line.match(/^\s*(```|~~~)/);
    if (f) {
      if (!refFence) refFence = f[1]!;
      else if (line.trimStart().startsWith(refFence)) refFence = null;
      lines.push(line);
      continue;
    }
    if (!refFence) {
      const def = line.match(/^\s{0,3}\[([^\]]+)\]:\s*(.+?)\s*$/);
      if (def) {
        const dest = normalizeLinkDest(def[2]!);
        if (dest) {
          refs.set(def[1]!.trim().toLowerCase(), dest);
          continue;
        }
      }
    }
    lines.push(line);
  }
  // A list marker with nothing after it yet (a reply still arriving) is
  // never drawn as an empty item.
  while (lines.length && !lines.at(-1)!.trim()) lines.pop();
  if (lines.length && /^\s*([-*+]|\d{1,3}[.)])\s*$/.test(lines.at(-1)!)) lines.pop();
  const runInline = (s: string) => inline(s, refs.size > 0 ? refs : undefined);
  let para: string[] = [];
  const flush = () => {
    if (!para.length) return;
    const joined = para.join(" ");
    const images = findMarkdownImages(joined);
    if (!images.length) {
      blocks.push({ kind: "p", runs: runInline(joined) });
    } else {
      let cursor = 0;
      for (const img of images) {
        const before = joined.slice(cursor, img.start).trim();
        if (before) blocks.push({ kind: "p", runs: runInline(before) });
        blocks.push({
          kind: "image",
          alt: img.alt,
          path: img.path,
          remote: img.remote,
        });
        cursor = img.end;
      }
      const after = joined.slice(cursor).trim();
      if (after) blocks.push({ kind: "p", runs: runInline(after) });
    }
    para = [];
  };
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]!;
    const fence = line.match(/^\s*(```|~~~)/);
    if (fence) {
      flush();
      const body: string[] = [];
      while (++i < lines.length && !lines[i]!.trimStart().startsWith(fence[1]!))
        body.push(lines[i]!);
      blocks.push({ kind: "code", text: body.join("\n") });
      continue;
    }
    if (!line.trim()) {
      flush();
      continue;
    }
    const cells = (line: string) =>
      line
        .trim()
        .replace(/^\||\|$/g, "")
        .split(/(?<!\\)\|/)
        .map((s) => s.trim().replace(/\\\|/g, "|"));
    if (
      line.includes("|") &&
      i + 1 < lines.length &&
      cells(lines[i + 1]!).every((c) => /^:?-{3,}:?$/.test(c))
    ) {
      const headers = cells(line).map(runInline);
      if (cells(lines[i + 1]!).length === headers.length) {
        flush();
        i++;
        const rows: Run[][][] = [];
        while (
          i + 1 < lines.length &&
          lines[i + 1]!.includes("|") &&
          lines[i + 1]!.trim()
        ) {
          const row = cells(lines[++i]!);
          rows.push(headers.map((_, c) => runInline(row[c] || "")));
        }
        blocks.push({ kind: "table", headers, rows });
        continue;
      }
    }
    const heading = line.match(/^\s{0,3}(#{1,6})\s+(.*?)\s*#*\s*$/);
    if (heading) {
      flush();
      blocks.push({
        kind: "h",
        level: heading[1]!.length,
        runs: runInline(heading[2]!),
      });
      continue;
    }
    if (/^\s{0,3}([-*_])(\s*\1){2,}\s*$/.test(line)) {
      flush();
      blocks.push({ kind: "rule" });
      continue;
    }
    const item = line.match(/^(\s*)([-*+]|\d{1,3}[.)])\s+(.*)$/);
    if (item) {
      flush();
      const depth = Math.min(
        3,
        Math.floor(item[1]!.replace(/\t/g, "  ").length / 2),
      );
      const marker = /\d/.test(item[2]!) ? item[2]!.replace(")", ".") : "•";
      blocks.push({ kind: "li", marker, depth, runs: runInline(item[3]!) });
      continue;
    }
    const quote = line.match(/^\s*>\s?(.*)$/);
    if (quote) {
      flush();
      blocks.push({ kind: "quote", runs: runInline(quote[1]!) });
      continue;
    }
    // A list item's wrapped continuation joins it.
    const last = blocks.at(-1);
    if (!para.length && last?.kind === "li" && /^\s{2,}\S/.test(line)) {
      last.runs.push(...runInline(` ${line.trim()}`));
      continue;
    }
    para.push(line.trim());
  }
  flush();
  return blocks;
}
/** Long unbroken tokens (paths, links, JSON) get zero-width break points
 * after their punctuation, so native text wraps them instead of clipping. */
export function breakable(text: string): string {
  return text.replace(/\S{24,}/g, (word) =>
    word.replace(/([,:;/\\.\-_&?=}\])])/g, "$1\u200b"),
  );
}
/** One line of plain words (a chip, a heading): markers removed. */
export function plain(text: string): string {
  return inline(text)
    .map((r) => r.t)
    .join("")
    .replace(/\s+/g, " ")
    .trim();
}

/** Native thread rows keep v1's parent order; corrupt cycles never recurse. */
export function nestedThreads(threads: ThreadSummary[]) {
  const byId = new Map(threads.map((t) => [t.id, t]));
  const seen = new Set<string>();
  const rows: { thread: ThreadSummary; depth: number }[] = [];
  const visit = (thread: ThreadSummary, depth: number) => {
    if (seen.has(thread.id)) return;
    seen.add(thread.id);
    rows.push({ thread, depth: Math.min(3, depth) });
    for (const child of threads.filter((t) => t.parentId === thread.id))
      visit(child, depth + 1);
  };
  for (const thread of threads.filter(
    (t) => !t.parentId || !byId.has(t.parentId),
  ))
    visit(thread, 0);
  for (const thread of threads) visit(thread, 0);
  return rows;
}
export function threadPath(threads: ThreadSummary[], id: string) {
  const byId = new Map(threads.map((t) => [t.id, t]));
  const path: ThreadSummary[] = [];
  const seen = new Set<string>();
  for (
    let thread = byId.get(id);
    thread && !seen.has(thread.id);
    thread = thread.parentId ? byId.get(thread.parentId) : undefined
  ) {
    seen.add(thread.id);
    path.unshift(thread);
  }
  return path;
}

/** File locations belong to attachment tiles, never thread titles. */
export function threadName(title: string) {
  // A path can contain spaces and older generated titles may truncate it.
  // Keep the request's words before it; never show a leftover path segment.
  return (
    title.replace(/(?:^|\s)(?:\/|~\/|file:\/\/).*$/i, "").trim() || "New thread"
  );
}

// ── Copy shared with the original app ────────────────────────────────────

export const ACCESS = {
  editor: {
    label: "Composition only",
    detail: "Edit the composition. No shell, files or web.",
  },
  supervised: {
    label: "Supervised",
    detail: "Ask before anything outside the project sandbox.",
  },
  auto: {
    label: "Auto",
    detail: "Codex and Claude approve routine actions; API models still ask.",
  },
  full: {
    label: "Full access",
    detail: "Run commands and edit files anywhere without prompts.",
  },
} as const;
export const EFFORT: Record<string, string> = {
  none: "None",
  minimal: "Minimal",
  low: "Low",
  medium: "Medium",
  high: "High",
  xhigh: "Extra high",
  max: "Max",
  ultra: "Ultra",
};
export function effortLabel(id: string) {
  return EFFORT[id] ?? id.charAt(0).toUpperCase() + id.slice(1);
}
/** An effort's name where the dock is at its narrowest ("Med"). */
const EFFORT_SHORT: Record<string, string> = { minimal: "Min", medium: "Med", xhigh: "X-High" };
export function effortShort(id: string) {
  return EFFORT_SHORT[id] ?? effortLabel(id);
}
export function suggestions(
  access: string,
  app: boolean,
): [label: string, prompt: string][] {
  return app
    ? [
        [
          "Create an extension",
          "Help me design and build a new Powermove extension",
        ],
        [
          "Improve an extension",
          "Help me improve one of my existing Powermove extensions",
        ],
        [
          "Check compatibility",
          "Help me check an extension for Store sandbox compatibility",
        ],
      ]
    : access === "editor"
      ? [
          [
            "Animate a title",
            "Animate the selected title with a confident entrance using editable keyframes",
          ],
          [
            "Shape the scene",
            "Refine the composition with editable shapes, thoughtful spacing, and a clear visual hierarchy",
          ],
          [
            "Arrange my workspace",
            "Organize my panels into a focused animation workspace",
          ],
        ]
      : [
          [
            "Find useful footage",
            "Research and download useful licensed footage for this composition, then import the strongest choices",
          ],
          [
            "Build an integration",
            "Build and test the project-local integration needed to complete this project",
          ],
          [
            "Finish the project",
            "Use any useful project tools and web research to finish this composition end to end",
          ],
        ];
}
/** The shortcuts menu's rows (the model lists which apply). */
/** Where an "@" just typed starts a word (`before`: the draft until then),
 * or -1. One inside a word, as in an address, names nothing. */
export function mentionAt(before: string, text: string): number {
  if (text.length !== before.length + 1) return -1;
  let at = 0;
  while (at < before.length && before[at] === text[at]) at++;
  return text[at] === "@" && (at === 0 || /[\s(“"]/.test(text[at - 1]!)) ? at : -1;
}
export function slashCopy(
  id: string,
  value: string | null,
  s: Pick<Snapshot, "catalog" | "runId">,
): { label: string; description: string } {
  if (value !== null) {
    const command = id.slice(0, id.indexOf("-"));
    if (command === "skill") {
      const described = s.catalog.skills?.find(([name]) => name === value)?.[1];
      return { label: `/${value}`, description: described ?? "Use this skill" };
    }
    const named =
      command === "model"
        ? s.catalog.models.find(([v]) => v === value)?.[1]
        : command === "provider"
          ? s.catalog.providers.find(([v]) => v === value)?.[1]
          : command === "effort"
            ? value === "xhigh"
              ? "Extra high"
              : effortLabel(value)
            : undefined;
    return {
      label: named ?? value,
      description:
        command === "model" && !named
          ? "Use Claude model ID"
          : `Set ${command}`,
    };
  }
  const working = s.runId !== null;
  const copy: Record<string, string> = {
    new: working
      ? "Start a new conversation and leave this one running"
      : "Start a new conversation",
    model: "Choose a model",
    effort: "Set reasoning effort",
    provider: "Switch AI provider",
    attach: "Attach files or images",
    settings: "Open agent connections",
    stop: "Stop the current run",
  };
  return { label: `/${id}`, description: copy[id] ?? "" };
}
export function providerName(provider: string) {
  if (provider === "aero") return "Aero";
  return provider === "compatible"
    ? "API or local model"
    : provider === "claude"
      ? "Claude"
      : "ChatGPT";
}

/** Review Cuts: cuts the agent asked a person to check come first (in time
 * order); the rest are safe edits, grouped by kind with what they removed. */
export interface CutGroup {
  kind: CutKind;
  cuts: ReviewCut[];
  summary: string;
}
const CUT_NOUN: Record<CutKind, [string, string]> = {
  pause: ["pause", "pauses"],
  filler: ["filler", "fillers"],
  retake: ["restart", "restarts"],
  aside: ["aside", "asides"],
  other: ["other cut", "other cuts"],
};
const CUT_ORDER: CutKind[] = ["pause", "filler", "retake", "aside", "other"];
export function seconds(s: number) {
  return `${(Math.round(s * 10) / 10).toFixed(1)} s`;
}
export function cutSummary(kind: CutKind, cuts: readonly ReviewCut[]) {
  const total = cuts.reduce((sum, c) => sum + c.length, 0);
  const [one, many] = CUT_NOUN[kind] ?? CUT_NOUN.other;
  return `Removed ${cuts.length} ${cuts.length === 1 ? one : many} · ${seconds(total)}`;
}
/** One cut's line: what it took out, or its kind for a pause. */
export function cutLabel(c: ReviewCut) {
  const words = c.words.trim();
  if (words) return `“${words}”`;
  const [one] = CUT_NOUN[c.kind] ?? CUT_NOUN.other;
  return `${one[0].toUpperCase()}${one.slice(1)} · ${seconds(c.length)}`;
}
export function cutGroups(cuts: readonly ReviewCut[]): { needs: ReviewCut[]; safe: CutGroup[] } {
  const byTime = [...cuts].sort((a, b) => a.time - b.time);
  const needs = byTime.filter((c) => c.check !== null && c.check !== undefined);
  const safe = CUT_ORDER.map((kind) => {
    const mine = byTime.filter((c) => !c.check && (CUT_NOUN[c.kind] ? c.kind : "other") === kind);
    return { kind, cuts: mine, summary: cutSummary(kind, mine) };
  }).filter((g) => g.cuts.length > 0);
  return { needs, safe };
}

/** A sentence written for the Mac, as another system has it. */
export const localWords = (words: string, system?: string) =>
  system
    ? words
        .replace("this Mac", "this computer")
        .replace("Show in Finder", "Show in Folder")
        .replace(" in System Settings", "")
    : words;
