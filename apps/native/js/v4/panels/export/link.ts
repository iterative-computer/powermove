import type { Json } from "../../src";

/** Something that stands in the way, and the ways out. */
export interface Problem {
  title: string;
  note: string;
  actions: { id: string; label: string }[];
}
export interface ClientLink {
  id: string;
  client: string;
  /** The number the next video gets. */
  next: number;
  /** Notes that are done, which the client hasn't been told of. */
  done: { id: string; by: string; text: string }[];
}
/** The review links the open composition can go to. The host says it anew
 * when the edit or the links change. */
export interface Sending {
  title: string;
  links: ClientLink[];
  /** The larger size there is besides 1080p, by name. */
  most: string | null;
  /** The work area, where it is a part of the composition. */
  part: string | null;
  hdr: boolean;
  problem: Problem | null;
  /** What can't be sent, by size and part (`hd.all`). */
  cant: Record<string, Problem>;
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
  return (
    object(x) &&
    typeof x.title === "string" &&
    [x.most, x.part, x.refused, x.to].every(maybe) &&
    [x.hdr, x.reads, x.waits].every((v) => typeof v === "boolean") &&
    Number.isSafeInteger(x.wanted) &&
    (x.problem === null || validProblem(x.problem)) &&
    object(x.cant) &&
    Object.values(x.cant).every(validProblem) &&
    Array.isArray(x.links) &&
    x.links.every(
      (link) =>
        object(link) &&
        texts(link.id, link.client) &&
        Number.isSafeInteger(link.next) &&
        Array.isArray(link.done) &&
        link.done.every((n) => object(n) && texts(n.id, n.by, n.text)),
    )
  );
}

export const ends = [
  { v: 0, label: "Never" },
  { v: 7, label: "In a Week" },
  { v: 30, label: "In a Month" },
  { v: 90, label: "In 3 Months" },
];
/** What the person set for the next video, kept until it is sent. */
export class LinkDraft {
  /** The link they chose, when there are several to choose from. */
  private chosen?: string;
  private typed = "";
  size: "hd" | "most" = "hd";
  part = false;
  /** Set by hand; the composition's name until then. */
  title?: string;
  password = "";
  ends = 0;
  download = false;
  private hidden = new Set<string>();
  constructor(private readonly facts: () => Sending | undefined) {}

  /** The one it goes to: the one chosen, or the only one there is. */
  get to(): ClientLink | undefined {
    const links = this.facts()?.links ?? [];
    if (this.typed) return undefined;
    return (
      links.find((link) => link.id === this.chosen) ??
      (links.length === 1 ? links[0] : undefined)
    );
  }
  choose(id?: string) {
    this.chosen = id;
    this.typed = "";
  }
  get client() {
    return this.typed;
  }
  set client(name: string) {
    this.typed = name;
    // Cleared again, nothing is picked for them.
    this.chosen = undefined;
  }
  tells(note: string) {
    return !this.hidden.has(note);
  }
  tell(note: string, on: boolean) {
    if (on) this.hidden.delete(note);
    else this.hidden.add(note);
  }
  /** The video it would be: "V3", or a new link's "V1". */
  get number() {
    return this.to?.next ?? 1;
  }
  get problem(): Problem | undefined {
    const facts = this.facts();
    if (!facts) return undefined;
    const size = facts.most ? this.size : "hd";
    return (
      facts.problem ??
      facts.cant[`${size}.${facts.part && this.part ? "part" : "all"}`]
    );
  }
  get ready() {
    const facts = this.facts();
    return (
      !!facts &&
      !facts.reads &&
      !facts.waits &&
      !this.problem &&
      (!!this.to || !!this.typed.trim())
    );
  }
  get input(): Json {
    const facts = this.facts()!;
    const to = this.to;
    return {
      to: to?.id ?? null,
      size: facts.most ? this.size : "hd",
      all: !(facts.part && this.part),
      done: (to?.done ?? []).map((n) => n.id).filter((id) => this.tells(id)),
      ...(to
        ? {}
        : {
            client: this.typed.trim(),
            title: (this.title ?? facts.title).trim() || facts.title,
            password: this.password,
            ends: this.ends || null,
            download: this.download,
          }),
    };
  }
}
