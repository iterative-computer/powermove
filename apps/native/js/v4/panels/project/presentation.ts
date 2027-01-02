/** Copy and semantic values only; geometry and materials belong to the kit. */
import type { Asset, Availability, Command, Row, SmallCopy } from "./contract";
import { here } from "../../src/ui";
export function clock(seconds: number) {
  const s = Math.max(0, Math.round(seconds));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}
/** Authored tagged formatter (AssetsPanel.svelte:116–130); no browser quirk. */
export function mediaSize(bytes: number) {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(bytes < 10 * 1024 * 1024 ? 1 : 0)} MB`;
}
const dimensions = (a: { width: number | null; height: number | null }) =>
  a.width !== null && a.height !== null ? `${a.width}×${a.height}` : null;
export function status(
  availability: Availability,
  a: Asset,
): {
  overlay: string;
  detail: string;
  tone: "danger" | "muted" | "warning";
} | null {
  if (typeof availability === "object" && "Changed" in availability)
    return {
      overlay: "",
      detail: `Changed · ${availability.Changed.source}`,
      tone: "warning",
    };
  // Models aren't probed as media, so they never leave Loading: say what
  // they are instead (the 3D layer itself reports any load failure).
  if (availability === "Loading" && a.kind === "model")
    return { overlay: "3D Model", detail: "", tone: "muted" };
  if (availability === "Loading")
    return { overlay: "Loading…", detail: "", tone: "muted" };
  if (availability === "Offline")
    return {
      overlay: "Missing",
      detail: a.source_path
        ? `Missing · ${a.source_path}`
        : "Missing · locate the file to relink it",
      tone: "danger",
    };
  if (typeof availability === "object" && "Failed" in availability)
    return {
      overlay: "Media unavailable",
      detail: `Couldn’t load · ${availability.Failed}`,
      tone: "danger",
    };
  if (typeof availability === "object" && "Cloud" in availability) {
    const { provider, download } = availability.Cloud;
    return {
      overlay: download === "Downloading" ? "Downloading…" : "In cloud",
      detail:
        download === "Downloading"
          ? `Downloading from ${provider}…`
          : typeof download === "object"
            ? `Download failed · ${download.Failed}`
            : `Stored in ${provider}${a.source_path ? ` · ${a.source_path}` : ""}`,
      tone: "muted",
    };
  }
  return null;
}
/** A rendition's state in the row's quiet meta text. */
function rendition(state: unknown, label: string): string | null {
  if (state === "Queued") return label === "Proxy" ? "Preparing preview" : `${label} Waiting`;
  if (typeof state !== "object" || state === null) return null;
  if ("Generating" in state) {
    const { percent } = (state as { Generating: { percent: number } }).Generating;
    return label === "Proxy" ? `Preparing preview ${percent}%` : `Creating ${label} ${percent}%`;
  }
  if ("Ready" in state) return label;
  if ("Failed" in state) return `${label} Failed`;
  return null;
}
/** Transcribe Speech on Import, while it works on the clip. */
function transcript(state: unknown): string | null {
  if (state === "Waiting") return "Transcript Waiting";
  if (typeof state === "object" && state !== null && "Transcribing" in state)
    return `Transcribing ${(state as { Transcribing: { percent: number } }).Transcribing.percent}%`;
  return null;
}
/** Footage that plays from its small copy, and where its original is. */
function smallCopy(small: SmallCopy | undefined): string | null {
  if (small === undefined) return null;
  if (small === "Here") return "Small Copy";
  if ("Getting" in small) return `Getting Original ${small.Getting.percent}%`;
  return `Small Copy · ${small.Only}`;
}
/** Proxy, optimized media, Always Play Original and a transcript in the
 *  works, as meta text. */
export function renditions(runtime: {
  proxy: unknown;
  optimized?: unknown;
  play_original?: boolean;
  transcript?: unknown;
}): string {
  return [
    rendition(runtime.proxy, "Proxy"),
    rendition(runtime.optimized, "Optimized"),
    runtime.play_original ? "Plays Original" : null,
    transcript(runtime.transcript),
  ]
    .filter(Boolean)
    .join(" · ");
}
export function meta(row: Row, durationOnTile = false): string {
  if ("Folder" in row.data) {
    const n = row.data.Folder.items;
    return `${n} ${n === 1 ? "item" : "items"}`;
  }
  if ("Composition" in row.data) {
    const c = row.data.Composition;
    return [
      dimensions(c),
      c.fps === null ? null : `${c.fps} fps`,
      durationOnTile || c.duration === null ? null : clock(c.duration),
    ]
      .filter(Boolean)
      .join(" · ");
  }
  const [a, runtime] = row.data.Asset;
  const extra = renditions(runtime);
  const small = smallCopy(runtime.small);
  const detail = status(runtime.availability, a)?.detail;
  if (detail) return [detail, extra].filter(Boolean).join(" · ");
  return (
    [
      small,
      a.format?.toLowerCase() === "svg" || /\.svg$/i.test(a.name)
        ? "SVG"
        : a.kind === "model"
          ? null
          : a.format?.toUpperCase(),
      runtime.hdr ?? null,
      a.kind === "audio" ? null : dimensions(a),
      // A still has no running time (as its tile's badge).
      a.duration === null || a.kind === "image" ? null : clock(a.duration),
      a.kind === "model" && a.triangles !== null ? `${a.triangles} tris` : null,
      a.bytes === null || small ? null : mediaSize(a.bytes),
      extra,
    ]
      .filter(Boolean)
      .join(" · ") || (runtime.availability === "Ready" ? "Ready to use" : "")
  );
}
/** Spoken forms of the visible meta values (design review 2026-11-01). */
function spokenSeconds(seconds: number) {
  const s = Math.max(0, Math.round(seconds));
  return `${s} ${s === 1 ? "second" : "seconds"}`;
}
function spokenSize(bytes: number) {
  return mediaSize(bytes)
    .replace(" KB", " kilobytes")
    .replace(" MB", " megabytes");
}
export function accessibleName(row: Row): string {
  const selected = row.selected ? ["selected"] : [];
  if ("Folder" in row.data)
    return [row.data.Folder.name, "folder", meta(row), ...selected].join(", ");
  const a =
    "Composition" in row.data ? row.data.Composition : row.data.Asset[0];
  const parts = [
    a.name,
    "Composition" in row.data ? "composition" : row.data.Asset[0].kind,
  ];
  if (a.width !== null && a.height !== null)
    parts.push(`${a.width} by ${a.height}`);
  const still = "Asset" in row.data && row.data.Asset[0].kind === "image";
  if (a.duration !== null && !still) parts.push(spokenSeconds(a.duration));
  if ("Composition" in row.data) {
    if (row.data.Composition.open) parts.push("open in the timeline");
  } else {
    if (row.data.Asset[0].bytes !== null)
      parts.push(spokenSize(row.data.Asset[0].bytes));
    const availability = row.data.Asset[1].availability;
    if (availability === "Offline") parts.push("offline");
    if (availability === "Loading") parts.push("loading");
    if (typeof availability === "object" && "Changed" in availability)
      parts.push("changed");
    if (typeof availability === "object" && "Cloud" in availability)
      parts.push("in cloud");
    const small = smallCopy(row.data.Asset[1].small);
    if (small) parts.push(small.replaceAll(" · ", ", "));
    const extra = renditions(row.data.Asset[1]);
    if (extra) parts.push(extra.toLowerCase().replaceAll(" · ", ", "));
  }
  return [...parts, ...selected].join(", ");
}
export function commandLabel(command: Command, row?: Row, count = 0): string {
  if (typeof command === "string")
    return {
      DeleteAssets: count > 1 ? "Delete Selected Media…" : "Delete Media…",
      SelectUnusedMedia: "Select Unused Media",
      RemoveUnusedMedia: "Remove Unused Media…",
      NewComposition: "New Composition…",
      ImportFiles: "Import Media…",
      StopOriginals: "Stop Getting Originals",
    }[command];
  if ("AddAsset" in command) return "Add Layer from Asset";
  if ("NestComposition" in command) return "Add Composition to Timeline";
  if ("NewCompFromAsset" in command) return "New Comp from Selection";
  if ("Replace" in command)
    return row &&
      "Asset" in row.data &&
      row.data.Asset[1].availability === "Offline"
      ? "Locate File…"
      : "Replace File…";
  if ("Reveal" in command) return here("Show in Finder");
  if ("InterpretFootage" in command) return "Interpret Footage…";
  if ("Download" in command) return "Download from Cloud";
  if ("ImportFolder" in command)
    return row && "Folder" in row.data
      ? "Import Folder Into…"
      : "Import Folder…";
  if ("NewFolder" in command)
    return row && "Folder" in row.data ? "New Folder Inside" : "New Folder";
  if ("OpenFolder" in command) return "Open";
  if ("RenameFolder" in command) return "Rename";
  if ("DeleteFolder" in command)
    return row && "Folder" in row.data && row.data.Folder.link
      ? "Remove Linked Folder"
      : "Delete Folder";
  if ("MoveOut" in command) return "Move Out of Folder";
  if ("OpenComposition" in command) return "Open in Timeline";
  if ("CompositionSettings" in command) return "Composition Settings…";
  if ("DuplicateComposition" in command) return "Duplicate";
  if ("GetOriginals" in command)
    return command.GetOriginals.all || count > 1 ? "Get Originals" : "Get Original";
  if ("Rendition" in command) {
    const r = command.Rendition;
    if (typeof r === "object") return "Always Play Original";
    return {
      CreateProxy: "Create Proxy Media",
      RebuildProxy: "Rebuild Proxy Media",
      DeleteProxy: "Delete Proxy Media",
      AttachProxy: "Attach Proxy Media…",
      CreateOptimized: "Create Optimized Media",
      DeleteOptimized: "Delete Optimized Media",
    }[r];
  }
  return "Delete Composition…";
}
export interface CardAction {
  label: string;
  /** SF Symbol for the over-image button (media-browser §2 Hover actions). */
  symbol: string;
  input: import("./contract").Input;
  disabled?: boolean;
}
export function cardActions(row: Row, compositions: number): CardAction[] {
  if ("Folder" in row.data)
    return [
      {
        label: row.data.Folder.link ? "Remove Linked Folder" : "Delete Folder",
        symbol: "trash",
        input: { Invoke: { DeleteFolder: row.data.Folder.id } },
      },
    ];
  if ("Composition" in row.data) {
    const c = row.data.Composition;
    return [
      {
        label: "Add Composition to Timeline",
        symbol: "plus",
        input: { Invoke: { NestComposition: c.id } },
        disabled: !c.can_nest,
      },
      {
        label: "Delete Composition…",
        symbol: "trash",
        input: { Invoke: { DeleteComposition: c.id } },
        disabled: compositions <= 1,
      },
    ];
  }
  const [a, r] = row.data.Asset;
  const result: CardAction[] = [];
  if (r.availability === "Ready") {
    if (a.source_path)
      result.push({
        label: here("Show in Finder"),
        symbol: "folder",
        input: { Invoke: { Reveal: a.id } },
      });
    result.push({
      label: "Add Layer from Asset",
      symbol: "plus",
      input: { Invoke: { AddAsset: a.id } },
    });
  } else if (
    r.availability === "Offline" ||
    (typeof r.availability === "object" &&
      ("Failed" in r.availability || "Changed" in r.availability))
  )
    result.push({
      label: "Locate File…",
      symbol: "link",
      input: { Invoke: { Replace: a.id } },
    });
  else if (typeof r.availability === "object" && "Cloud" in r.availability)
    result.push({
      label:
        typeof r.availability.Cloud.download === "object"
          ? "Retry Download"
          : "Download from Cloud",
      symbol: "icloud.and.arrow.down",
      input: { Invoke: { Download: a.id } },
      disabled: r.availability.Cloud.download === "Downloading",
    });
  result.push({
    label: "Delete Media",
    symbol: "trash",
    input: { DeleteAsset: a.id },
  });
  return result;
}

export type NativeMenuEntry = import("./contract").MenuEntry & {
  label: string;
  separatorBefore: boolean;
  shortcut?: "⌘N" | "⌘I";
};
/** Exact §4 group boundaries; no native host needs to guess copy or grouping. */
export function menuEntries(
  entries: import("./contract").MenuEntry[],
  row?: Row,
  count = 0,
): NativeMenuEntry[] {
  const gets = (entry?: import("./contract").MenuEntry) =>
    entry?.command === "StopOriginals" ||
    (typeof entry?.command === "object" && "GetOriginals" in entry.command);
  return entries.map((entry, index) => {
    const c = entry.command;
    const boundary =
      c === "ImportFiles" ||
      c === "DeleteAssets" ||
      c === "SelectUnusedMedia" ||
      (typeof c === "object" &&
        (("Rendition" in c &&
          (c.Rendition === "CreateProxy" ||
            c.Rendition === "CreateOptimized")) ||
          ("GetOriginals" in c && !c.GetOriginals.all) ||
          ("Replace" in c && !gets(entries[index - 1])) ||
          "DeleteFolder" in c ||
          "CompositionSettings" in c ||
          "DeleteComposition" in c));
    return {
      ...entry,
      label: commandLabel(c, row, count),
      separatorBefore: index > 0 && boundary,
      ...(c === "NewComposition"
        ? { shortcut: "⌘N" as const }
        : c === "ImportFiles"
          ? { shortcut: "⌘I" as const }
          : {}),
    };
  });
}

/** The panel's two layouts: source-list rows, or a grid of thumbnails. */
export type ViewMode = "list" | "grid";
/** A menu row that chooses the panel's layout: no project command. */
export interface ViewEntry {
  view: ViewMode;
  label: string;
  checked: boolean;
  enabled: true;
  separatorBefore: boolean;
}
export type ProjectMenuEntry = NativeMenuEntry | ViewEntry;
/** Every menu of the panel ends with its layout, the shown one checked. */
export function viewEntries(shown: ViewMode): ViewEntry[] {
  return (["list", "grid"] as const).map((view) => ({
    view,
    label: view === "list" ? "View as List" : "View as Grid",
    checked: view === shown,
    enabled: true,
    separatorBefore: view === "list",
  }));
}

export function projectMenuOptions(
  entries: ProjectMenuEntry[],
): (ProjectMenuEntry | null)[] {
  return entries.flatMap((entry) =>
    ("view" in entry || entry.command === "SelectUnusedMedia") &&
    entry.separatorBefore
      ? [null, entry]
      : [entry],
  );
}
