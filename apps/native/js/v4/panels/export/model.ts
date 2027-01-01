import { HostClient, json, type Json } from "../../src";
import {
  LinkDraft,
  playable,
  unplayable,
  validSending,
  type Problem,
  type Sending,
} from "./link";
import {
  actions,
  audioCodings,
  builtIns,
  codecs,
  colorTags,
  extensions,
  fieldDefaults,
  formats,
  kindOf,
  profiles,
  sizeError,
  studioRenders,
  type AudioCoding,
  type Codec,
  type ColorTag,
  type Format,
  type Kind,
  type Profile,
} from "./spec";

/** A projection of pm-promedia + engine facts, never a writable project mirror. */
export type Options = {
  [key: string]: Json | undefined;
  format: Format;
  scale: number | "custom";
  width: number;
  height: number;
  fps: number;
  range: "work" | "all";
  quality: "draft" | "social" | "high" | "max";
  mblur: boolean;
  audio: boolean;
  alpha: boolean;
  captionsBurn: boolean;
  captionsSidecar: "none" | "srt" | "vtt";
  profile: Profile;
  codec: Codec;
  depth: 8 | 16;
  /** Absent from options saved before HDR delivery: read as SDR. */
  dynamicRange: "sdr" | "pq" | "hlg";
  /** Use Proxies (Draft); absent means originals. */
  useProxies?: boolean;
  /** Render 3D at 75% of the output size and scale up: faster, slightly
   * softer. Never automatic; absent means full size. */
  studioReducedSize?: boolean;
  /** 3D Quality. High traces many more rays. Never automatic; absent means
   * Fast. */
  studioRender?: "fast" | "high";
  /** The label of an SDR ProRes or MP4. Absent from options saved before
   * it existed: read as the QuickTime label. */
  colorTag: ColorTag;
  /** Start timecode of a QuickTime export; empty (or absent, in older
   * options) means the composition's own time. The host checks it against
   * the frame rate. */
  timecode: string;
  /** Sound coding of a QuickTime export. Absent from older options: read as
   * 24-bit PCM. */
  audioCoding: AudioCoding;
  /** HLG HEVC: the Dolby Vision 8.4 metadata macOS adds. Absent means on. */
  dolbyVision?: boolean;
  includeExtensions?: boolean;
};
/** Presets saved before profile, codec and depth existed keep today's output. */
const withDefaults = (o: Options): Options => ({ ...fieldDefaults, ...o });
const same = (a: unknown, b: unknown) =>
  JSON.stringify(a) === JSON.stringify(b);
// Immutable delivery facts, not the editor's current draft or a different window's job.
export type Run = {
  path?: string;
  format?: Format;
  output?: { width: number; height: number; fps: number };
  preview?: string;
} & (
  | {
      phase:
        | "idle"
        | "choosingDestination"
        | "preparing"
        | "finishing"
        | "cancelling";
    }
  | {
      phase: "rendering";
      frame: number;
      total: number;
      elapsed: number;
      eta?: number;
      extra?: string;
    }
  /** Every frame is encoded; the written file is checked against what was
   * rendered, frame by frame, before it is kept. */
  | {
      phase: "checking";
      frame: number;
      total: number;
      elapsed: number;
    }
  | {
      phase: "done";
      path: string;
      bytes?: number;
      notes?: string[];
    }
  /** `offline`: refused because clips are offline; Export Without Them applies. */
  | { phase: "failed"; message: string; offline?: boolean }
  | { phase: "cancelled" }
);
export type QueueJob = {
  id: number;
  name: string;
  format: string;
  profile?: string;
  finishedAt?: number;
  path: string;
  status: "Pending" | "Rendering" | "Sending" | "Interrupted" | "Done" | "Failed" | "Cancelled";
  /** A video on its way to a review link: which ("Launch Film · V3"). */
  link?: string;
  progress: number;
  error: string;
};
export type ProjectExtension = {
  id: string;
  name: string;
  version: string;
  storeId?: string;
  bytes: number;
  status: "included" | "excluded" | "storeOnly" | "unavailable" | "invalid";
};
/** Who else could render a shared project, and how the last one asked for
 * goes. Absent for any other project. */
export interface Asking {
  /** Null while they are looked up. */
  people: { id: string; name: string; note: string; can: boolean }[] | null;
  /** Why nobody can be asked. */
  problem: string | null;
  /** Something is asked for already. */
  waits: boolean;
  /** Goes up when the host turns the sheet to asking someone. */
  wanted: number;
  line: null | {
    title: string;
    note: string;
    value?: number;
    warning?: boolean;
    action: null | { id: string; label: string };
    closes: boolean;
  };
}
export interface ExportSnapshot {
  /** The system it runs on, where that isn't macOS. */
  system?: "linux";
  queue?: QueueJob[];
  ask?: Asking;
  /** Where a review link could go; absent with nothing to send. */
  send?: Sending;
  destination?: { path: string; format: Format };
  destinationChoosing?: boolean;
  version: 1;
  /** Monotonic export-observation sequence, independent of document revision. */
  sequence: number;
  project: null | {
    id: string;
    name: string;
    width: number;
    height: number;
    hasAudio: boolean;
    captionLayers: number;
    hasWorkArea: boolean;
    /** The work area in seconds, and the composition's length: "Work area"
     * says what it covers (a work area starts as the whole composition). */
    workArea?: [number, number] | null;
    duration?: number;
    /** The project keeps HDR light, so HDR delivery is on offer. */
    hdr?: boolean;
    /** The composition has 3D layers. */
    studio?: {
      /** The render time for the Render Time row ("12–60 min", "measuring…"). */
      estimate?: string;
      /** Where `estimate` comes from: the viewer's measurement or a static guess. */
      state?: "measured" | "measuring" | "guess";
      /** "guided" when this build has no Open Image Denoise (the engine's own filter cleans the frames). */
      denoiser?: "oidn" | "guided";
    };
    /** Host planner uses engine tick/rate/range semantics, including still timecode. */
    summary: string;
    frames?: number | null;
    note?: string;
  };
  options: Options;
  extensions?: ProjectExtension[] | null;
  /** Native generation-owned draft bindings, registered before this projection. */
  bindings: Record<string, string>;
  presets: { id: string; name: string; options: Options }[];
  capabilities: Record<
    Format,
    /** `never`: no computer of this kind makes it, so the menu leaves it out. */
    {
      available: boolean;
      never?: boolean;
      /** H.264 can use the processor on a computer without HEVC. */
      noHevc?: boolean;
      needsOpenH264?: boolean;
      processorMbps?: { high: number; max: number };
      /** The codec an MP4 can be made in where the chosen one can't. */
      codec?: Codec;
      reason?: string;
      detail?: string;
    }
  >;
  openH264?: boolean;
  run: Run;
}
const object = (x: unknown): x is Record<string, unknown> =>
  !!x && typeof x === "object" && !Array.isArray(x);
function validOptions(x: unknown): x is Options {
  if (!object(x) || !formats.some((f) => f.v === x.format)) return false;
  return (
    (x.scale === "custom" || [0.5, 1, 2].includes(x.scale as number)) &&
    [x.width, x.height, x.fps].every(
      (v) => typeof v === "number" && Number.isFinite(v) && v > 0,
    ) &&
    ["work", "all"].includes(x.range as string) &&
    ["draft", "social", "high", "max"].includes(x.quality as string) &&
    ["none", "srt", "vtt"].includes(x.captionsSidecar as string) &&
    [x.mblur, x.audio, x.alpha, x.captionsBurn].every(
      (v) => typeof v === "boolean",
    ) &&
    (x.useProxies === undefined || typeof x.useProxies === "boolean") &&
    (x.studioReducedSize === undefined ||
      typeof x.studioReducedSize === "boolean") &&
    (x.studioRender === undefined ||
      studioRenders.some((r) => r.v === x.studioRender)) &&
    (x.profile === undefined || profiles.some((p) => p.v === x.profile)) &&
    (x.codec === undefined || codecs.includes(x.codec as Codec)) &&
    (x.depth === undefined || x.depth === 8 || x.depth === 16) &&
    (x.colorTag === undefined || colorTags.some((c) => c.v === x.colorTag)) &&
    (x.timecode === undefined || typeof x.timecode === "string") &&
    (x.audioCoding === undefined ||
      audioCodings.some((c) => c.v === x.audioCoding))
  );
}
function validAsking(x: unknown): x is Asking {
  if (!object(x)) return false;
  const { people, problem, line } = x;
  return (
    (people === null ||
      (Array.isArray(people) &&
        people.every(
          (p) =>
            object(p) &&
            [p.id, p.name, p.note].every((v) => typeof v === "string") &&
            typeof p.can === "boolean",
        ))) &&
    (problem === null || typeof problem === "string") &&
    typeof x.waits === "boolean" &&
    Number.isSafeInteger(x.wanted) &&
    (line === null ||
      (object(line) &&
        typeof line.title === "string" &&
        typeof line.note === "string" &&
        typeof line.closes === "boolean" &&
        (line.value === undefined || typeof line.value === "number") &&
        (line.action === null ||
          (object(line.action) &&
            typeof line.action.id === "string" &&
            typeof line.action.label === "string"))))
  );
}
export function snapshot(value: unknown): ExportSnapshot {
  json(value);
  if (
    !object(value) ||
    value.version !== 1 ||
    !Number.isSafeInteger(value.sequence) ||
    (value.sequence as number) < 0 ||
    !validOptions(value.options) ||
    !object(value.bindings) ||
    ![
      "format",
      "scale",
      "width",
      "height",
      "fps",
      "range",
      "quality",
      "mblur",
      "audio",
      "alpha",
      "captionsBurn",
      "captionsSidecar",
      "profile",
      "codec",
      "depth",
      "preset",
      "presetName",
    ].every(
      (k) =>
        typeof (value.bindings as Record<string, unknown>)[k] === "string" &&
        (value.bindings as Record<string, string>)[k].length > 0,
    ) ||
    !Array.isArray(value.presets) ||
    !value.presets.every(
      (p) =>
        object(p) &&
        typeof p.id === "string" &&
        typeof p.name === "string" &&
        validOptions(p.options),
    ) ||
    !object(value.capabilities) ||
    !formats.every((f) => {
      const c = (value.capabilities as Record<string, unknown>)[f.v];
      return (
        object(c) &&
        typeof c.available === "boolean" &&
        (c.available || typeof c.reason === "string")
      );
    }) ||
    !object(value.run)
  )
    throw new TypeError("Invalid export projection");
  if (
    value.destination !== undefined &&
    (!object(value.destination) ||
      typeof value.destination.path !== "string" ||
      !formats.some(
        (f) => f.v === (value.destination as Record<string, unknown>).format,
      ))
  )
    throw new TypeError("Invalid export destination");
  if (
    value.destinationChoosing !== undefined &&
    typeof value.destinationChoosing !== "boolean"
  )
    throw new TypeError("Invalid destination picker state");
  if (value.ask !== undefined && !validAsking(value.ask))
    throw new TypeError("Invalid export asking state");
  if (value.send !== undefined && !validSending(value.send))
    throw new TypeError("Invalid review link state");
  const p = value.project;
  if (
    p !== null &&
    (!object(p) ||
      typeof p.id !== "string" ||
      typeof p.name !== "string" ||
      typeof p.summary !== "string" ||
      typeof p.hasAudio !== "boolean" ||
      typeof p.hasWorkArea !== "boolean" ||
      !Number.isSafeInteger(p.captionLayers) ||
      (p.captionLayers as number) < 0 ||
      ![p.width, p.height].every(
        (v) => typeof v === "number" && v > 0 && Number.isFinite(v),
      ))
  )
    throw new TypeError("Invalid export project facts");
  const r = value.run;
  if (
    ![
      "idle",
      "choosingDestination",
      "preparing",
      "rendering",
      "checking",
      "finishing",
      "cancelling",
      "done",
      "failed",
      "cancelled",
    ].includes(r.phase as string) ||
    ((r.phase === "rendering" || r.phase === "checking") &&
      (!Number.isSafeInteger(r.frame) ||
        !Number.isSafeInteger(r.total) ||
        (r.total as number) <= 0 ||
        (r.frame as number) < 0 ||
        (r.frame as number) > (r.total as number) ||
        typeof r.elapsed !== "number" ||
        r.elapsed < 0 ||
        (r.eta !== undefined && (typeof r.eta !== "number" || r.eta < 0)))) ||
    (r.phase === "done" &&
      (typeof r.path !== "string" ||
        (r.bytes !== undefined &&
          (typeof r.bytes !== "number" ||
            !Number.isFinite(r.bytes) ||
            r.bytes < 0)) ||
        (r.notes !== undefined &&
          (!Array.isArray(r.notes) ||
            !r.notes.every((note) => typeof note === "string"))))) ||
    (r.path !== undefined && typeof r.path !== "string") ||
    (r.format !== undefined && !formats.some((f) => f.v === r.format)) ||
    (r.output !== undefined &&
      (!object(r.output) ||
        ![r.output.width, r.output.height, r.output.fps].every(
          (n) => typeof n === "number" && Number.isFinite(n) && n > 0,
        ))) ||
    (r.preview !== undefined && typeof r.preview !== "string") ||
    (r.phase === "failed" &&
      (typeof r.message !== "string" ||
        (r.offline !== undefined && typeof r.offline !== "boolean")))
  )
    throw new TypeError("Invalid export run");
  return structuredClone(value) as unknown as ExportSnapshot;
}
export const isProgress = (run: Run) =>
  [
    "preparing",
    "rendering",
    "checking",
    "finishing",
    "cancelling",
    "failed",
  ].includes(run.phase);
export function progress(run: Run): {
  leading: string;
  eta?: string;
  value?: number;
  ax?: string;
} {
  switch (run.phase) {
    case "rendering": {
      const pct = Math.round((run.frame / run.total) * 100);
      const eta =
        run.frame >= 8 && run.elapsed >= 1 && run.eta !== undefined
          ? run.eta >= 90
            ? `About ${Math.round(run.eta / 60)} min left`
            : `About ${Math.max(1, Math.round(run.eta))} s left`
          : undefined;
      return {
        leading: `Frame ${run.frame} of ${run.total} · ${pct} %${run.extra ? ` · ${run.extra}` : ""}`,
        eta,
        value: run.frame / run.total,
        ax: `${pct} percent, frame ${run.frame} of ${run.total}`,
      };
    }
    case "checking":
      // The render is complete. Verification counts frames, not another render.
      return {
        leading: `Checking the file · frame ${run.frame} of ${run.total}`,
        value: 1,
        ax: `Rendered, checking frame ${run.frame} of ${run.total}`,
      };
    case "finishing":
      return { leading: "Finishing…", value: 1 };
    case "cancelling":
      return { leading: "Cancelling…" };
    default:
      return { leading: "Preparing…" };
  }
}

/** Worker-side sheet draft. All persisted state, destinations, jobs and completion
 * effects go through HostClient to the single native writer/worker. No UI wait. */
export class ExportModel {
  private current: ExportSnapshot;
  private listeners = new Set<() => void>();
  private stop?: () => Promise<void>;
  private disposed = false;
  private busy = false;
  private draftVersion = 0;
  private planVersion = 0;
  private readyPlanVersion = 0;
  private remembered: Record<Kind, Format> = {
    video: "mp4",
    images: "still",
    project: "json",
  };
  options: Options;
  private sizeDraft?: { width: number; height: number };
  get size() {
    return (
      this.sizeDraft ?? {
        width: this.options.width,
        height: this.options.height,
      }
    );
  }
  presetName = "";
  private chosenPreset = "";
  /** The settings are being given a name. */
  naming = false;
  /** The settings few people change are shown too. */
  more = false;
  open = false;
  queueOpen = false;
  /** Rendered here, or by someone else in the project. */
  by: "here" | "someone" = "here";
  private chosenPerson = "";
  /** The video becomes a file, or goes to a review link. */
  goes: "file" | "link" = "file";
  /** What the sheet was set to before it turned to a link, and what of it
   * was changed for one. */
  private asFile?: { options: Options; preset: string; changed: Options };
  link = new LinkDraft(() => this.current.send);
  error?: string;
  planningError?: string;
  presetError = false;
  presetFault?: unknown;
  /** Transport/projection failures are inspectable; no unapproved error copy. */
  fault?: unknown;
  constructor(
    readonly host: HostClient,
    initial: ExportSnapshot,
  ) {
    this.current = snapshot(initial);
    this.options = withDefaults(structuredClone(initial.options));
    this.remembered[kindOf(this.options.format)] = this.options.format;
    this.validateSize();
  }
  get state() {
    return structuredClone(this.current);
  }
  get kind() {
    return kindOf(this.options.format);
  }
  /** Someone else is to render this. */
  get asking() {
    return (
      this.by === "someone" &&
      !!this.current.ask &&
      this.kind === "video" &&
      !this.linking
    );
  }
  /** Who is asked: the one chosen, or the first who can. */
  get person() {
    const people = this.current.ask?.people ?? [];
    return (
      people.find((p) => p.can && p.id === this.chosenPerson) ??
      people.find((p) => p.can)
    );
  }
  choosePerson(id: string) {
    this.chosenPerson = id;
    this.changed();
  }
  renderBy(by: "here" | "someone") {
    if (this.locked || this.disposed) return;
    this.by = by;
    this.changed();
  }
  /** The video goes to a review link. */
  get linking() {
    return (
      this.goes === "link" && !!this.current.send && this.kind === "video"
    );
  }
  /** Where the video goes. Its settings stay: only what a page can't play
   * changes on the way to a link, and comes back on the way to a file. */
  goTo(goes: "file" | "link") {
    if (this.locked || this.disposed || goes === this.goes) return;
    this.goes = goes;
    const { project, send } = this.current;
    if (this.linking) {
      const changed = playable(this.options, project!, send!.most);
      this.asFile = {
        options: this.options,
        preset: this.chosenPreset,
        changed,
      };
      this.options = changed;
      this.chosenPreset = "";
    } else if (this.asFile) {
      const { options, preset, changed } = this.asFile;
      this.asFile = undefined;
      // What was set since stays set.
      const back = Object.fromEntries(
        Object.keys(changed)
          .filter((key) => same(this.options[key], changed[key]))
          .map((key) => [key, options[key]]),
      );
      this.options = { ...this.options, ...back };
      this.chosenPreset = this.chosenPreset || preset;
    }
    this.sizeDraft = undefined;
    this.remembered.video = this.options.format;
    this.replan();
  }
  /** The options changed: they are checked, shown and planned anew. */
  private replan() {
    this.draftVersion++;
    this.readyPlanVersion = -1;
    this.validateSize();
    this.changed();
  }
  /** Changes what the next link's video is sent with. */
  draft(change: () => void) {
    if (this.disposed) return;
    change();
    this.changed();
    // What was refused was about what it was.
    if (this.current.send?.refused)
      void this.pressLink("changed").catch(() => {});
  }
  /** What stands between these settings and a link. */
  get linkProblem(): Problem | undefined {
    const { send, project } = this.current;
    if (!send || !project) return undefined;
    return send.problem ?? unplayable(this.options, project, send.most);
  }
  get canSend() {
    return (
      this.linking &&
      !this.locked &&
      !this.fault &&
      !this.error &&
      !this.planningError &&
      this.current.capabilities.mp4.available &&
      this.link.ready &&
      !this.linkProblem
    );
  }
  async send() {
    if (!this.canSend) return;
    this.busy = true;
    this.changed();
    try {
      await this.command("export.send", {
        ...this.link.input,
        options: json(this.options),
      });
    } finally {
      this.busy = false;
      this.changed();
    }
  }
  async pressLink(action: string) {
    await this.command("export.send.press", { action });
  }
  get canAsk() {
    return this.canExport && !!this.person && !this.current.ask?.waits;
  }
  async ask() {
    if (!this.asking || !this.canAsk) return;
    this.busy = true;
    this.changed();
    try {
      await this.command("export.ask", {
        to: this.person!.id,
        options: json(this.options),
      });
    } finally {
      this.busy = false;
      this.changed();
    }
  }
  async pressAsked(action: string) {
    await this.command("export.ask.press", { action });
  }
  get destination() {
    return this.current.destination?.format === this.options.format
      ? this.current.destination
      : undefined;
  }
  showQueue() {
    this.queueOpen = true;
    this.changed();
  }
  backToSettings() {
    this.queueOpen = false;
    this.changed();
  }
  async dismiss() {
    this.open = false;
    this.queueOpen = false;
    this.changed();
    await this.command("export.dismiss");
  }
  async chooseDestination() {
    if (this.locked || this.error || this.disposed) return;
    this.busy = true;
    this.changed();
    try {
      this.accept(
        (
          await this.command("export.destination.choose", {
            options: json(this.options),
          })
        ).value,
      );
    } finally {
      this.busy = false;
      this.changed();
    }
  }
  get pending() {
    return this.busy;
  }
  get activeQueueJobs() {
    return (this.current.queue ?? []).filter(
      (job) => job.status === "Pending" || job.status === "Rendering" || job.status === "Sending" || job.status === "Interrupted",
    );
  }
  get rendering() {
    // A link's video goes on by itself and leaves the sheet free.
    return this.activeQueueJobs.find((job) => job.status === "Rendering" && !job.link);
  }
  /** The queue's job the sheet shows the progress of: another window's, or
   * one from the queue, with no run of its own here. */
  get elsewhere() {
    return ["idle", "done", "failed", "cancelled"].includes(
      this.current.run.phase,
    )
      ? this.rendering
      : undefined;
  }
  get locked() {
    return (
      this.busy ||
      !!this.current.destinationChoosing ||
      !["idle", "done", "cancelled"].includes(this.current.run.phase)
    );
  }
  get canExport() {
    return (
      !!this.current.project &&
      !this.locked &&
      !this.error &&
      !this.planningError &&
      !this.fault &&
      this.readyPlanVersion === this.planVersion &&
      this.current.capabilities[this.options.format].available
    );
  }
  /** Export pressed (or Return) while its plan was still out: it starts the
   * moment the plan returns, with the settings it shows. A press is never
   * lost to a plan in flight. */
  startWanted = false;
  /** Export could start once the plan in flight returns. */
  get canPress() {
    return (
      !!this.current.project &&
      !this.locked &&
      !this.error &&
      !this.planningError &&
      !this.fault &&
      !this.startWanted &&
      this.current.capabilities[this.options.format].available
    );
  }
  get actionLabel() {
    return this.startWanted ? "Preparing…" : actions[this.options.format];
  }
  subscribe(listener: () => void) {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
  private changed() {
    for (const listener of this.listeners) listener();
  }
  private accept(value: unknown, replaceDraft = false) {
    if (this.disposed) return;
    let next: ExportSnapshot;
    try {
      next = snapshot(value);
    } catch (error) {
      this.fault = error;
      this.changed();
      throw error;
    }
    if (next.sequence < this.current.sequence) return;
    if (this.current.project?.id !== next.project?.id) {
      this.open = false;
      this.queueOpen = false;
      this.by = "here";
      this.goes = "file";
      this.asFile = undefined;
      this.chosenPreset = "";
      this.naming = false;
      this.link = new LinkDraft(() => this.current.send);
      this.draftVersion++;
      replaceDraft = true;
    }
    if (next.ask && next.ask.wanted > (this.current.ask?.wanted ?? 0)) {
      this.by = "someone";
      this.queueOpen = false;
    }
    const wanted = next.send && next.send.wanted > (this.current.send?.wanted ?? 0);
    this.current = next;
    if (wanted) this.turnToLink();
    if (replaceDraft) {
      this.options = withDefaults(structuredClone(next.options));
      this.sizeDraft = undefined;
      this.remembered[kindOf(this.options.format)] = this.options.format;
      this.validateSize();
    }
    if (next.run.phase === "cancelled") this.open = false;
    this.changed();
  }
  /** The host asks for a link: to the one it names, or to choose. */
  private turnToLink() {
    this.queueOpen = false;
    if (this.kind !== "video") this.chooseKind("video");
    this.goTo("link");
    void this.refreshPlan().catch(() => {});
    this.link = new LinkDraft(() => this.current.send);
    this.link.choose(this.current.send!.to ?? undefined);
  }
  async connect(subscriptionId: string) {
    this.stop = await this.host.subscribe(
      subscriptionId,
      "project",
      (v) => this.accept(v, this.readyPlanVersion === this.planVersion),
      ["export"],
    );
    if (this.disposed) await this.stop();
    // Also has the formats checked before the sheet is first opened.
    else await this.command("export.queue.list");
  }
  async command(id: string, args: Json = {}) {
    if (this.disposed) throw new Error("Export panel retired");
    try {
      return await this.host.command(id, args);
    } catch (error) {
      this.fault = error;
      this.changed();
      throw error;
    }
  }
  async show() {
    if (!this.current.project || this.disposed) return;
    // Exports from before a restart, and another window's, are in it too.
    void this.command("export.queue.list").catch(() => {});
    if (
      isProgress(this.current.run) ||
      this.current.run.phase === "choosingDestination"
    ) {
      this.open = true;
      this.changed();
      await this.command("export.reveal");
      return;
    }
    if (["done", "cancelled"].includes(this.current.run.phase))
      this.accept((await this.command("export.reset")).value, true);
    this.queueOpen = false;
    delete this.options.includeExtensions;
    this.open = true;
    // Closed, the sheet is not planned on every edit (PM-376): it plans as it
    // opens, and Export waits for that plan as for any other.
    this.readyPlanVersion = -1;
    this.changed();
    await this.refreshPlan();
  }
  set<K extends keyof Options>(key: K, value: Options[K]) {
    if (this.locked || this.disposed) return;
    const next = { ...this.options, [key]: value };
    if (!validOptions(next)) throw new TypeError("Invalid export option");
    if (key === "format" && !this.makes(next)) return;
    if (key === "audio" && !this.current.project?.hasAudio) return;
    this.chosenPreset = "";
    this.options = next;
    if (key === "scale") this.sizeDraft = undefined;
    this.remembered[this.kind] = this.options.format;
    this.replan();
  }
  /** The Format row's choice, which says an MP4's codec too. */
  setFormat(choice: string) {
    if (choice === "hevc") {
      this.set("codec", "hevc");
      this.set("format", "mp4");
    } else {
      if (choice === "mp4") this.set("codec", "h264");
      this.set("format", choice as Format);
    }
  }
  /** Whether this computer makes a video of `options`, as far as is known. */
  makes({ format, codec }: { format: Format; codec?: Codec }) {
    const c = this.current.capabilities[format];
    if (format === "mp4" && codec === "hevc" && c.noHevc) return false;
    return c.available || (!!c.codec && c.codec === (codec ?? "h264"));
  }
  chooseKind(kind: Kind) {
    if (this.locked || this.disposed) return;
    this.chosenPreset = "";
    // Changing kind must still expose an unavailable remembered format, with
    // its reason and a disabled default action; never choose a fallback codec.
    this.options = { ...this.options, format: this.remembered[kind] };
    this.replan();
  }
  customSize(axis: "width" | "height", value: number) {
    if (this.locked || this.disposed || !this.current.project) return;
    if (!Number.isFinite(value)) {
      this.error = sizeError;
      this.changed();
      return;
    }
    const p = this.current.project;
    const other = axis === "width" ? "height" : "width";
    const pair = {
      ...this.options,
      [axis]: value,
      [other]: Math.round((value * p[other]) / p[axis]),
    };
    this.sizeDraft = { width: pair.width, height: pair.height };
    this.options = { ...this.options, scale: "custom" };
    // Invalid native text drafts are inspectable UI state, never remembered
    // render options. Project delivery can always ignore hidden raster fields.
    if (
      [pair.width, pair.height].every(
        (n) => Number.isInteger(n) && n >= 16 && n <= 8192,
      )
    )
      this.options = {
        ...this.options,
        width: pair.width,
        height: pair.height,
      };
    this.chosenPreset = "";
    this.replan();
  }
  private validateSize() {
    this.error =
      this.options.format !== "json" &&
      this.options.scale === "custom" &&
      ![this.size.width, this.size.height].every(
        (n) => Number.isInteger(n) && n >= 16 && n <= 8192,
      )
        ? sizeError
        : undefined;
  }
  /** Planner is native: exact ticks, endpoint rules and codec constraints stay in Rust.
   * Older async plan acks cannot overwrite a newer draft/summary. */
  async refreshPlan(openH264?: boolean) {
    const version = ++this.planVersion;
    const draft = this.draftVersion;
    if (this.error) return;
    let ack;
    try {
      ack = await this.command("export.plan", {
        options: json(this.options),
        ...(openH264 === undefined ? {} : { openH264 }),
      });
    } catch (error) {
      if (
        !this.disposed &&
        version === this.planVersion &&
        draft === this.draftVersion
      ) {
        this.planningError =
          error instanceof Error ? error.message : String(error);
        this.readyPlanVersion = -1;
        // The plan failed: a held press does not start; the sheet says why.
        this.startWanted = false;
        this.changed();
      }
      throw error;
    }
    if (
      this.disposed ||
      version !== this.planVersion ||
      draft !== this.draftVersion
    )
      return;
    this.accept(ack.value, true);
    this.readyPlanVersion = version;
    this.planningError = undefined;
    this.fault = undefined;
    this.changed();
    if (this.startWanted) {
      this.startWanted = false;
      if (this.canExport) await this.start();
      else this.changed();
    }
  }
  /** The preset the sheet is set to: the one chosen until something is
   * changed, or the one of ours that says the same. "" for neither. */
  get preset(): string {
    return (
      this.chosenPreset ||
      (builtIns.find(
        (p) =>
          p.set.format === this.options.format &&
          Object.entries(p.set).every(([key, value]) =>
            same(this.options[key] ?? (key === "dynamicRange" ? "sdr" : null), value),
          ),
      )?.id ??
        "")
    );
  }
  /** Whether what `options` make plays on a page: H.264, in standard color. */
  plays(o: Partial<Options>) {
    return (
      o.format === "mp4" &&
      (o.codec ?? "h264") === "h264" &&
      (o.dynamicRange ?? "sdr") === "sdr"
    );
  }
  async choosePreset(id: string) {
    if (this.locked) return;
    const own = builtIns.find((p) => p.id === id);
    const saved = this.current.presets.find((p) => p.id === id);
    const options = own
      ? { ...this.options, ...own.set }
      : saved && withDefaults(structuredClone(saved.options));
    if (!options || !this.makes(options)) return;
    if (this.linking && !this.plays(options)) return;
    this.options = options;
    this.sizeDraft = undefined;
    this.remembered[this.kind] = this.options.format;
    this.chosenPreset = id;
    this.naming = false;
    this.replan();
    await this.refreshPlan();
  }
  /** Turns the sheet to naming its settings, or back. */
  name(on: boolean) {
    if (this.locked) return;
    this.naming = on;
    this.changed();
  }
  showMore(on: boolean) {
    this.more = on;
    this.changed();
  }
  namePreset(name: string) {
    if (!this.locked) {
      this.presetName = name;
      this.changed();
    }
  }
  async savePreset() {
    if (this.locked || !this.presetName.trim() || this.error) return;
    this.presetError = false;
    this.busy = true;
    this.changed();
    try {
      // Native actor appends a fresh ID, archives same-name predecessors (N4).
      const ack = await this.command("export.preset.save", {
        name: this.presetName.trim(),
        options: json(this.options),
      });
      this.accept(ack.value);
      this.chosenPreset =
        [...this.current.presets]
          .reverse()
          .find((p) => p.name === this.presetName.trim())?.id ??
        this.chosenPreset;
      this.naming = false;
      this.presetName = "";
    } catch (error) {
      this.presetError = true;
      this.presetFault = error;
      this.fault = undefined;
      throw error;
    } finally {
      this.busy = false;
      this.changed();
    }
  }
  async start() {
    if (!this.canExport) {
      if (this.canPress && this.readyPlanVersion !== this.planVersion) {
        this.startWanted = true;
        this.changed();
      }
      return;
    }
    this.busy = true;
    this.current.run = { phase: "choosingDestination" };
    this.changed();
    try {
      const ack = await this.command("export.begin", {
        options: json(this.options),
        destination: {
          kind: this.options.format === "png" ? "folder" : "file",
          suggestedName: `${this.current.project!.name}.${extensions[this.options.format]}`,
        },
      });
      this.accept(ack.value);
    } catch (error) {
      if (this.current.run.phase === "choosingDestination")
        this.current.run = { phase: "idle" };
      throw error;
    } finally {
      this.busy = false;
      this.changed();
    }
  }
  async cancel() {
    this.startWanted = false;
    if (this.current.run.phase === "idle") {
      this.open = false;
      this.changed();
      await this.command("export.dismiss");
      return;
    }
    if (
      ["preparing", "rendering", "checking", "finishing"].includes(
        this.current.run.phase,
      )
    ) {
      this.current.run = { ...this.current.run, phase: "cancelling" };
      this.changed();
      this.accept((await this.command("export.cancel")).value);
    }
  }
  async addToQueue() {
    if (!this.canExport) return;
    this.busy = true;
    this.changed();
    try {
      this.accept(
        (
          await this.command("export.queue.add", {
            options: json(this.options),
          })
        ).value,
      );
    } finally {
      this.busy = false;
      this.changed();
    }
  }
  async queueAction(id: number, action: string) {
    await this.command("export.queue.action", { id, action });
  }
  async showInFinder() {
    if (this.current.run.phase === "done")
      await this.command("export.showInFinder");
  }
  async dismissCompleted() {
    if (this.current.run.phase !== "done") return;
    this.open = false;
    this.changed();
    await this.command("export.dismiss");
  }
  async closeFailure() {
    if (this.current.run.phase !== "failed" || this.busy) return;
    this.accept((await this.command("export.closeFailure")).value);
    this.open = false;
    this.changed();
    await this.command("export.dismiss");
  }
  async retry() {
    if (this.current.run.phase !== "failed" || this.busy || this.fault) return;
    this.busy = true;
    this.changed();
    try {
      this.accept((await this.command("export.retry")).value);
    } finally {
      this.busy = false;
      this.changed();
    }
  }
  /** The person's explicit choice after a refusal naming offline clips: the
   * same export again, leaving them out. Never automatic. */
  async exportWithout() {
    const run = this.current.run;
    if (run.phase !== "failed" || !run.offline || this.busy || this.fault)
      return;
    this.busy = true;
    this.changed();
    try {
      this.accept((await this.command("export.without")).value);
    } finally {
      this.busy = false;
      this.changed();
    }
  }
  async key(key: string, meta = false, shift = false, presetField = false) {
    if (meta && key.toLowerCase() === "e") {
      await this.show();
      return true;
    }
    if (!this.open) return false;
    const other = this.elsewhere;
    if (other && meta && key === ".") {
      await this.queueAction(other.id, "cancel");
      return true;
    }
    if (other && !this.queueOpen && (key === "Escape" || key === "Enter")) {
      await this.dismiss();
      return true;
    }
    if (
      !this.queueOpen &&
      this.current.run.phase === "done" &&
      (key === "Enter" || key === "Escape")
    ) {
      await this.dismissCompleted();
      return true;
    }
    if (this.queueOpen) {
      if (key === "Escape") {
        this.backToSettings();
        return true;
      }
      if (!(meta && key === ".")) return false;
    }
    if (presetField && key === "Enter") {
      await this.savePreset();
      return true;
    }
    if (key === "Escape" && this.naming) {
      this.name(false);
      return true;
    }
    if (key === "Escape" && this.current.run.phase === "idle") {
      await this.cancel();
      return true;
    }
    // A failed export's sheet: Escape is its Close, as Return is its Retry.
    if (key === "Escape" && this.current.run.phase === "failed") {
      await this.closeFailure();
      return true;
    }
    // Hide never cancels work. Cancellation is explicit or Command-period.
    if (isProgress(this.current.run) && this.current.run.phase !== "failed") {
      if (meta && key === ".") {
        await this.cancel();
        return true;
      }
      if (key === "Escape" || key === "Enter") {
        await this.dismiss();
        return true;
      }
    }
    if (key === "Enter" && !isProgress(this.current.run)) {
      await (this.linking ? this.send() : this.asking ? this.ask() : this.start());
      return true;
    }
    if (key === "Enter" && this.current.run.phase === "failed") {
      await this.retry();
      return true;
    }
    void shift; // Both shipped export shortcuts; shell owns registry arbitration.
    return false;
  }
  async dispose() {
    this.disposed = true;
    this.listeners.clear();
    await this.stop?.();
  }
}
