import type { Change, Cut } from "./aero";

export type Layer = { id: string; name: string; type: string };
export type Project = {
  project: string;
  composition: { id: string; fps: number; name: string; duration: number };
  layers: Layer[];
  time: number;
};
export type Note = {
  branchId?: string;
  id: string;
  author: string;
  source: "Web review" | "In app";
  text: string;
  frame: number;
  layer?: string;
  image?: string;
  files?: { id: string; name: string }[];
  /** Closed. `denied` says it was turned down rather than settled. */
  resolved?: boolean;
  denied?: boolean;
  /** A revision is a comment that carries a proposed change. */
  change?: Change;
  /** What Main held before this change was applied, to put it back. */
  applied?: Partial<Cut>;
  replies?: string[];
};
export type Reference = { kind: "layer" | "comment"; id: string };

export function timecode(frame: number, fps: number) {
  const seconds = Math.floor(frame / fps),
    sub = frame - Math.round(seconds * fps);
  return [
    Math.floor(seconds / 60),
    String(seconds % 60).padStart(2, "0"),
    ...(sub ? [String(sub).padStart(2, "0")] : []),
  ].join(":");
}
export function initialNotes(p: Project): Note[] {
  // The native preview project imports the same two sample threads shown in Paper.
  if (p.project !== "Pbgbvovy" || p.composition.id !== "Camhnuvy") return [];
  return [
    {
      id: "snare",
      author: "Dana",
      source: "Web review",
      frame: 120,
      text: "Love it. Can the orb land on the snare instead?",
    },
    {
      id: "title",
      author: "Rui",
      source: "Web review",
      frame: 270,
      text: "Could we move the title up to give the runner more room?",
      layer: "headline",
      change: { from: { position: 948 }, to: { position: 820 } },
    },
    {
      id: "kicker",
      author: "You",
      source: "In app",
      frame: 60,
      text: "Keep the small text on screen 6 frames longer before the title fades in.",
      layer: "kicker",
    },
  ];
}
export function mentionQuery(text: string) {
  return text.match(/(?:^|\s)@([^@\s]*)$/)?.[1];
}
export function matches(ref: Reference, other: Reference) {
  return ref.kind === other.kind && ref.id === other.id;
}
export function referenceLabel(ref: Reference, p: Project, notes: Note[]) {
  if (ref.kind === "layer") return p.layers.find((l) => l.id === ref.id)?.name;
  const n = notes.find((n) => n.id === ref.id);
  return n && n.author + " · " + timecode(n.frame, p.composition.fps);
}
export function agentReference(
  ref: Reference,
  p: Project,
  notes: Note[],
): Record<string, string | number> {
  const n = notes.find((n) => n.id === ref.id);
  const layer = p.layers.find((l) => l.id === ref.id);
  if (ref.kind === "layer" && layer)
    return {
      kind: "layer",
      id: layer.id,
      text: layer.name,
      detail: layer.type,
      composition: p.composition.id,
    } as const;
  if (ref.kind === "comment" && n)
    return {
      kind: "comment",
      id: n.id,
      text: n.text,
      author: n.author,
      frame: n.frame,
      time: timecode(n.frame, p.composition.fps),
      ...(n.layer ? { layerId: n.layer } : {}),
      ...(n.branchId ? { branchId: n.branchId } : {}),
      composition: p.composition.id,
    } as const;
  throw Error("A tagged item is unavailable. Remove it and try again.");
}

export const attachmentLimit = 6 * 1024 * 1024;
export type FileUpload = { name: string; data: string };
export function checkAttachments(items: { size: number }[]) {
  if (
    items.length > 6 ||
    items.reduce((n, file) => n + file.size, 0) > attachmentLimit
  )
    throw Error("Choose up to 6 files, 6 MB total.");
}
