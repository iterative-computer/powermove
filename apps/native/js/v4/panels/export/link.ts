import type { Json } from "../../src";
import type { ExportSnapshot, Options } from "./model";

/** Something that stands in the way, and the ways out. */
export interface Problem {
  title: string;
  note: string;
  actions: { id: string; label: string }[];
}
export interface ReviewLink {
  id: string;
  name: string;
  /** When it was made, for two of the same name. */
  made: string;
  /** The number the next video gets. */
  next: number;
  /** Notes that are done, which its page doesn't say yet. */
  done: { id: string; by: string; text: string }[];
}
/** The review links the open composition can go to. The host says it anew
 * when the edit or the links change. */
export interface Sending {
  title: string;
  links: ReviewLink[];
  /** What a page plays at most. */
  most: { side: number; fps: number; seconds: number; bytes: number };
  problem: Problem | null;
  /** The workspaces are still being read. */
  reads: boolean;
  /** Why the last press came to nothing. */
  refused: string | null;
  waits: boolean;
  /** Goes up when the host turns the sheet to a link: `to`, or to choose. */
  wanted: number;
  to: string | null;
}
const object = (x: unknown): x is Record<string, unknown> =>
  !!x && typeof x === "object" && !Array.isArray(x);
const texts = (...all: unknown[]) => all.every((x) => typeof x === "string");
const maybe = (x: unknown) => x === null || typeof x === "string";
const validProblem = (x: unknown): x is Problem =>
  object(x) &&
  texts(x.title, x.note) &&
  Array.isArray(x.actions) &&
  x.actions.every((a) => object(a) && texts(a.id, a.label));
export function validSending(x: unknown): x is Sending {
  if (!object(x) || !object(x.most)) return false;
  const { most } = x;
  return (
    typeof x.title === "string" &&
    [most.side, most.fps, most.seconds, most.bytes].every(
      (n) => typeof n === "number" && n > 0,
    ) &&
    [x.refused, x.to].every(maybe) &&
    [x.reads, x.waits].every((v) => typeof v === "boolean") &&
    Number.isSafeInteger(x.wanted) &&
    (x.problem === null || validProblem(x.problem)) &&
    Array.isArray(x.links) &&
    x.links.every(
      (link) =>
        object(link) &&
        texts(link.id, link.name, link.made) &&
        Number.isSafeInteger(link.next) &&
        Array.isArray(link.done) &&
        link.done.every((n) => object(n) && texts(n.id, n.by, n.text)),
    )
  );
}

type Project = NonNullable<ExportSnapshot["project"]>;
/** The size `options` export at. */
export const sizeOf = (o: Options, p: Project) =>
  o.scale === "custom"
    ? { width: o.width, height: o.height }
    : {
        width: Math.round(p.width * o.scale),
        height: Math.round(p.height * o.scale),
      };
const MBPS = { draft: 4, social: 8, high: 16, max: 40 };
/** `options` with only what no page plays changed, and where they stream
 * badly the best that does: 1080p, High. The person can raise both again. */
export function playable(o: Options, p: Project, most: Sending["most"]): Options {
  const next: Options = {
    ...o,
    format: "mp4",
    codec: "h264",
    dynamicRange: "sdr",
    quality: "high",
    fps: o.fps / Math.max(1, Math.ceil(o.fps / most.fps - 1e-3)),
  };
  const { width, height } = sizeOf(o, p);
  const fit = Math.min(
    1,
    1920 / Math.max(width, height),
    1080 / Math.min(width, height),
  );
  if (fit === 1) return next;
  const even = (side: number) => 2 * Math.floor((side * fit) / 2 + 1e-6);
  const [w, h] = [even(width), even(height)];
  const scale = ([0.5, 1] as const).find(
    (s) => p.width * s === w && p.height * s === h,
  );
  return scale
    ? { ...next, scale }
    : { ...next, scale: "custom", width: w, height: h };
}
/** Why no page plays a video of `options`. */
export function unplayable(
  o: Options,
  p: Project,
  most: Sending["most"],
): Problem | undefined {
  const no = (title: string, note: string) => ({ title, note, actions: [] });
  const { width, height } = sizeOf(o, p);
  if (Math.max(width, height) > most.side)
    return no("That’s larger than a page plays.", "Choose 4K or less.");
  const [from, to] =
    o.range === "work" && p.workArea ? p.workArea : [0, p.duration ?? 0];
  const seconds = to - from;
  if (seconds > most.seconds)
    return no(
      `It’s longer than ${Math.round(most.seconds / 3600)} hours.`,
      "Set a work area and send that part.",
    );
  if ((seconds * MBPS[o.quality] * 1e6) / 8 > most.bytes)
    return no(
      `The video would be larger than ${Math.round(most.bytes / 2 ** 30)} GB.`,
      "Send a shorter part, or lower the quality.",
    );
  return undefined;
}

export const ends = [
  { v: 0, label: "Never" },
  { v: 7, label: "In a Week" },
  { v: 30, label: "In a Month" },
  { v: 90, label: "In 3 Months" },
];
/** What the person set for the link, kept until it is sent. */
export class LinkDraft {
  /** The link they chose; "" a new one. */
  private chosen?: string;
  /** Set by hand; the composition's name until then. */
  title?: string;
  password = "";
  ends = 0;
  download = true;
  private hidden = new Set<string>();
  constructor(private readonly facts: () => Sending | undefined) {}

  private get links() {
    return this.facts()?.links ?? [];
  }
  /** The one it goes to: the one chosen, or the only one there is. */
  get to(): ReviewLink | undefined {
    if (this.chosen === "") return undefined;
    return (
      this.links.find((link) => link.id === this.chosen) ??
      (this.links.length === 1 ? this.links[0] : undefined)
    );
  }
  /** A link is made for it. */
  get makes() {
    return !this.links.length || this.chosen === "";
  }
  choose(id?: string) {
    this.chosen = id;
  }
  tells(note: string) {
    return !this.hidden.has(note);
  }
  tell(note: string, on: boolean) {
    if (on) this.hidden.delete(note);
    else this.hidden.add(note);
  }
  get ready() {
    const facts = this.facts();
    return (
      !!facts &&
      !facts.reads &&
      !facts.waits &&
      !facts.problem &&
      (this.makes || !!this.to)
    );
  }
  get input(): { [key: string]: Json } {
    const facts = this.facts()!;
    const to = this.to;
    return {
      to: to?.id ?? null,
      done: (to?.done ?? []).map((n) => n.id).filter((id) => this.tells(id)),
      ...(to
        ? {}
        : {
            title: this.title?.trim() || facts.title,
            password: this.password,
            ends: this.ends || null,
            download: this.download,
          }),
    };
  }
}
