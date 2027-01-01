import { HostClient } from "../../src/host-api";
import type { Json, EventDetail } from "../../src/protocol";
import {
  accountRows,
  extensionTypes,
  generalRows,
  projectRows,
  sections,
  type Row,
  type Section,
  type ExtensionType,
} from "./catalogue";

export type ExtensionCategory = Exclude<ExtensionType, "All Types">;
/** The list's groups: what an extension is, and before those the ones that
 * only a workspace has. */
export const AWAY = "Not on This Mac";
export type ExtensionGroup = ExtensionCategory | typeof AWAY;
export const ALL_PLACES = "All workspaces";
/** The host's words for one in none. */
const ON_THIS_MAC = "On This Mac Only";
export type ExtensionFilter = "all" | "enabled" | "off" | "attention";
export function extensionSection(type: ExtensionGroup) {
  return type === "Built-in Forks" || type === "Appearance" ? "interface" : "extensions";
}

export interface InterfaceModItem {
  id: string;
  name: string;
  subtitle: string;
  kind: "chrome" | "rail" | "tabs" | "timeline" | "status";
  enabled: boolean;
  /** Used in every project, not only the open one. Absent without a project. */
  everywhere?: boolean;
  /** Where it was made, for its card. */
  detail?: string;
  /** An installed extension not used yet: its row under Extensions manages it. */
  installed?: boolean;
  /** Its window's picture: a file. */
  picture?: string | null;
  /** The states it was in before, latest first, each by its time. */
  versions?: readonly { id: string; name: string }[];
}

export interface Tweak {
  id: string;
  name: string;
  subtitle: string;
  enabled: boolean;
  fields?: { toggle: string; menu: string; name: string };
}

export interface InterfaceModsSnapshot {
  tweaks?: readonly Tweak[];
  keepPanels?: boolean;
  keepBinding?: string;
  revision: number;
  activeName: string;
  activeSubtitle: string;
  hasMods: boolean;
  accent: string;
  windowBg: string;
  panelBg: string;
  flatChrome: boolean;
  /** Powermove's own interface's picture: a file. */
  standardPicture?: string | null;
  /** Who else uses the one that is on, or keeps another. */
  used?: string;
  mods: readonly InterfaceModItem[];
}

const capabilities: Record<ExtensionCategory, string[]> = {
  "Built-in Forks": [],
  Effects: ["effects", "transitions"],
  Panels: ["panels"],
  Appearance: ["themes", "window"],
  "Layer Types": ["layers"],
  Media: ["media"],
  "Editor Tools": ["commands", "inspector", "keybindings", "palette", "menus", "status", "hooks"],
  Other: [],
};
export const extensionFilterLabels: Record<ExtensionFilter, string> = {
  all: "All",
  enabled: "Enabled",
  off: "Off",
  attention: "Needs Attention",
};
function provides(extension: Extension, category: ExtensionCategory) {
  return extension.type === category ||
    capabilities[category].some((kind) => (extension.contributes ?? extension.includes).includes(kind));
}
function extensionSearchText(extension: Extension) {
  return [
    extension.id, extension.name, extension.author, extension.type,
    extension.source, extension.about,
    extension.attention ? "Needs attention" : extension.enabled ? "Enabled" : "Off",
    ...(extension.places ?? []), ...extension.includes, ...extension.shortcuts, ...extension.files,
    ...(extension.effects ?? []).flatMap((effect) => [effect.id, effect.label, effect.group]),
    ...extension.variables.map(searchable),
  ].join(" ").toLocaleLowerCase();
}

interface InstalledEffect {
  id: string;
  label: string;
  group: string;
  order: number;
  recent: number | null;
}

export function effectCategories(extension: Extension) {
  const groups = new Set(extension.effects?.map((item) => item.group).filter(Boolean));
  if (!groups.size)
    groups.add((extension.contributes ?? extension.includes).includes("transitions") ? "Transitions" : "Other Effects");
  return [...groups];
}

export interface Extension {
  effects?: readonly InstalledEffect[];
  id: string;
  name: string;
  type: ExtensionCategory;
  author?: string | null;
  attention?: "error" | "missing" | null;
  /** Why it couldn't start, as the host reported it. */
  attentionError?: string | null;
  /** It waits on the person's OK for access its files ask for
   * ("Waiting for your OK to use the clipboard"): Allow… asks. */
  waiting?: string | null;
  source: "Built in" | "Installed" | "AI-created" | "Custom" | `From ${string}`;
  /** Installed from the Store: its row shows the Store's picture of it. */
  store?: boolean;
  /** Only the open project's, not in the person's Library: no switch, and no
   *  files of theirs to show. */
  outside?: boolean;
  /** Only a workspace has it: to add, under its own heading. */
  away?: boolean;
  /** The workspaces it is in, or "On This Mac Only". The host says neither
   * signed out, nor of what is from the Store. */
  places?: readonly string[];
  enabled: boolean;
  about: string;
  includes: string[];
  contributes?: string[];
  isFork?: boolean;
  replaces?: string[];
  shortcuts: string[];
  files: string[];
  variables: Row[];
  // Opaque resource, never a filesystem path or web URL.
  icon?: string;
  canArchive: boolean;
  /** The host's lease for the row's on/off switch. */
  binding?: string;
  /** Its versions, newest first, once its page has asked for them. */
  history?: readonly ExtensionVersion[];
  /** What the open shared project and the person's Library on their other
   * Macs have to say about it, and to do. */
  project?: readonly Row[];
}
/** One version in an extension's History. */
export interface ExtensionVersion {
  id: string;
  /** What the version was ("Edited on this Mac", "Installed 1.2.0 from the Store"). */
  summary: string;
  author: string;
  /** Milliseconds since 1970. */
  at: number;
  /** The release numbers that name it. */
  releases: readonly string[];
  /** The version the folder holds now. */
  current: boolean;
  /** The extension was deleted here: shown, never restored. */
  deleted?: boolean;
}
export interface SpeechModel {
  id: string;
  name: string;
  size: string;
  state: "available" | "downloading" | "installed" | "error";
  progress?: number;
  error?: string;
  /** The model transcription runs on now. */
  inUse?: boolean;
  recommended?: boolean;
  /** Another app on this Mac has it (Handy, Hex): Download clones that copy. */
  foundIn?: string;
}
/** Settings › Shortcuts, built by the app from the keymap it uses. */
export interface ShortcutRow {
  id: string;
  menu: string;
  label: string;
  /** As glyphs (⌥⇧[) and as the table writes them (alt+shift+[). */
  keys: string[];
  chords: string[];
  changed: boolean;
  /** The menu bar owns its key (Save, Undo). */
  fixed: boolean;
  /** Its next key is being taken. */
  recording: boolean;
  /** The key it asked about while recording: another command has it
   * (pressed again it moves here; `menu`: the menu bar's, never moved). */
  asked?: { keys: string; other: string; menu: boolean } | null;
}
export interface Shortcuts {
  rows: ShortcutRow[];
  /** One key, several commands, in the order the key tries them. */
  conflicts: { keys: string; chord: string; labels: string[] }[];
  changed: boolean;
}
export interface Publication {
  /** The drawn window gives General’s Playback group its own page. */
  drawn?: boolean;
  revision: number;
  accountName?: string | null;
  accountEmail?: string | null;
  accountAvatar?: string | null;
  shortcuts?: Shortcuts;
  project?: { id: string; name: string };
  /** Settings › Project's header: the project's poster (a host picture
   * key), its file and the projects open, for the picker. */
  header?: {
    poster?: string | null;
    path?: string | null;
    projects: readonly { id: string; name: string }[];
  } | null;
  multiWindow: boolean;
  /** This app updates itself: General shows Download Updates Automatically. */
  updates?: boolean;
  rows?: Row[];
  extensions: readonly Extension[];
  extensionsState: "ready" | "loading" | "error" | "unavailable";
  /** Where there are none, said when there are none. */
  extensionsEmpty?: string | null;
  interfaceMods?: InterfaceModsSnapshot | null;
  speech: readonly SpeechModel[];
  /** The Models group's quiet line (a profile on the old default model). */
  speechNote?: string | null;
  /** Local transcription is in use (Cloud | Local is Local): the Models
   *  list is enabled only then. Absent: enabled. */
  speechLocal?: boolean;
}
export type Action =
  | { type: "row"; id: string; action: string; plan?: string }
  | { type: "shortcut"; op: "record" | "reset" | "clear"; id: string }
  | { type: "write"; id: string; value: Json }
  | { type: "extension.enabled"; id: string; enabled: boolean }
  | { type: "extension.archive"; id: string }
  | { type: "extension.reload"; id: string }
  | { type: "extensions.retry" }
  | { type: "extension.finder"; id: string }
  | { type: "extension.history"; id: string }
  | { type: "extension.restore"; id: string; version: string }
  | { type: "extension.allow"; id: string }
  | { type: "store.open" }
  | { type: "tweak.toggle"; id: string; enabled: boolean }
  | { type: "tweak.rename"; id: string; name: string }
  | { type: "tweak.delete"; id: string }
  | { type: "tweak.keep"; enabled: boolean }
  | { type: "mod.use"; id: string; everywhere?: boolean }
  | { type: "mod.rename" | "mod.delete"; id: string }
  | { type: "mod.everywhere"; id: string; on: boolean }
  | {
      type: "speech";
      id: string;
      action: "download" | "cancel" | "remove" | "retry" | "use";
    };
/** Implemented by pm-services/host, not a second preferences or document store.
 * Resolves only after kernel/service acknowledgement; publishes the next snapshot.
 * Destructive actions must confirm in NSAlert (default Cancel), then archive.
 * Secrets never enter Publication/Row: secure input requires an opaque native lease.
 */
export interface SettingsServices {
  perform(action: Action, expectedRevision: number): Promise<Publication>;
}
/** Native-authorized built-in profile adapter, separate from extension settings.
 * The scope label documents the integration requirement; the native adapter must
 * enforce privilege/allowed keys and return actual kernel/persistence acks.
 */
export interface ProfileSettings
  extends Pick<HostClient, "getSetting" | "setSetting"> {
  readonly scope: "kernel-profile";
}
export interface SettingsWindow {
  present(section: Section): void;
  closeAndRestoreFocus(): void;
  title(section: Section): void;
  scrollTo(section: Section | `settings.row.${string}` | `settings.shortcut.${string}`, options: { reduceMotion: boolean }): void;
  focusSearch(): void;
  announce(message: string): void;
}
/** Import and Export share one visible row. */
export const shareShortcuts = ["shortcuts.import", "shortcuts.export"];
export interface Matches {
  rows: Set<string>;
  extensions: Set<string>;
  sections: Set<Section>;
  count: number;
}
const searchable = (row: Row) =>
  [row.label, row.detail, row.group, ...(row.options ?? []).map((o) => o.label)]
    .join(" ")
    .toLocaleLowerCase();
const emptyMatches = (): Matches => ({
  rows: new Set(),
  extensions: new Set(),
  sections: new Set(),
  count: 0,
});

/** This controller lives only on the V8 worker; all native effects are enqueued. */
export class SettingsModel {
  publication: Publication;
  active: Section;
  /** A direct jump to a command must clear any local Search Commands filter. */
  commandVisit?: number;
  query = "";
  extensionQuery = "";
  extensionType: ExtensionType = "All Types";
  /** One of `extensionPlaceOptions`. */
  extensionPlace = ALL_PLACES;
  extensionPlaceOptions: readonly string[] = [ALL_PLACES];
  detailId?: string;
  open = false;
  reduceMotion = false;
  searching = false;
  matches = emptyMatches();
  extensionFilter: ExtensionFilter = "all";
  extensionTypeOptions: readonly ExtensionType[] = extensionTypes;
  extensionCounts: Record<ExtensionFilter, number> = { all: 0, enabled: 0, off: 0, attention: 0 };
  effectScope = "all";
  effectScopes: { v: string; label: string }[] = [];
  effectSections: { key: string; title: string }[] = [];
  private readonly collapsedEffects = new Set<string>();
  private readonly openExtensionGroups = new Set<string>();
  private readonly closedSearchGroups = new Set<string>();
  readonly pending = new Set<string>();
  /** A row's latest choice while it is saving, shown in its place. */
  private readonly chosen = new Map<string, Json>();
  /** The choice to save once a row's save in progress returns. */
  private readonly queued = new Map<string, Json>();
  private readonly failedReads = new Set<string>();
  readonly failures = new Map<string, unknown>(); // inspection only; never rendered as product copy
  private profile = new Map<string, Json>();
  private listeners = new Set<() => void>();
  private epoch = 0;
  private searchEpoch = 0;
  private alive = true;
  private filtered: readonly Extension[] = [];
  private extensionGroups = new Map<string, Extension[]>();
  /** A requested page may become available after the project opens. */
  private awaited?: Section;
  /** An extension whose page was asked for before the host listed it (the
   * Store's Show History, as Settings opens): its page opens when it is. */
  private awaitedExtension?: string;
  private readonly viewports = new Map<
    string,
    { count: number; anchorId?: string }
  >();
  constructor(
    readonly host: HostClient,
    publication: Publication,
    readonly window: SettingsWindow,
    readonly services?: SettingsServices,
    readonly profileSettings?: ProfileSettings,
  ) {
    this.publication = publication;
    this.active = "general";
    this.reindex();
  }
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };
  private changed() {
    if (this.alive) for (const listener of this.listeners) listener();
  }
  get rows(): Row[] {
    const base = [
      ...(this.publication.project ? projectRows() : []),
      ...generalRows(this.publication.multiWindow, this.publication.updates),
      ...accountRows(),
    ];
    const overrides = new Map(
      (this.publication.rows ?? []).map((r) => [r.id, r]),
    );
    const rows = base.map((row) => overrides.get(row.id) ?? row);
    for (const row of this.publication.rows ?? [])
      if (!base.some((r) => r.id === row.id)) rows.push(row);
    const available = this.publication.drawn ? this.availableSections : undefined;
    return rows
      .map((row): Row =>
        this.publication.drawn && row.section === "general" && row.group === "Playback"
          ? { ...row, section: "playback" }
          : row,
      )
      .filter((row) =>
        available
          ? available.includes(row.section) && row.id !== "modelPartOrganizer" &&
            (row.section !== "transcription" ||
              ["speech.onImport", "speech.language", "speech.storage"].includes(row.id))
          : row.section !== "project" || !!this.publication.project,
      )
      .map((r) => ({
        ...r,
        ...(this.failures.has(r.id) && r.profileKey
          ? {
              error: this.failedReads.has(r.id)
                ? "Couldn’t load this setting."
                : "Couldn’t save this setting. Try again.",
              ...(this.failedReads.has(r.id) ? { disabled: true } : {}),
            }
          : {}),
        ...(r.profileKey && !this.profileSettings ? { disabled: true } : {}),
        ...(r.profileKey && this.profile.has(r.profileKey)
          ? { value: this.profile.get(r.profileKey) }
          : {}),
        ...(this.chosen.has(r.id) ? { value: this.chosen.get(r.id)! } : {}),
      }));
  }
  get availableSections() {
    if (this.publication.drawn)
      return sections.filter((s) =>
        s === "account" || s === "general" || s === "playback" || s === "agents" || s === "extensions" ||
        ((s === "providers" || s === "workspaces") &&
          (this.publication.rows ?? []).some((r) => r.section === s)) ||
        (s === "shortcuts" && !!this.publication.shortcuts) ||
        (s === "transcription" && this.publication.speech.length > 0),
      );
    return sections.filter(
      (s) =>
        s !== "playback" &&
        (s !== "project" || !!this.publication.project) &&
        // Providers is published by the development switch's Powermove harness.
        (s !== "providers" ||
          (this.publication.rows ?? []).some((r) => r.section === "providers")) &&
        // Signed out there is no workspace.
        (s !== "workspaces" ||
          (this.publication.rows ?? []).some((r) => r.section === "workspaces")),
    );
  }
  get visibleSections() {
    return this.availableSections.filter(
      (s) => !this.query.trim() || this.matches.sections.has(s),
    );
  }
  get extensions() {
    return this.filtered;
  }
  get detail() {
    return this.publication.extensions.find((e) => e.id === this.detailId);
  }
  extensionCategory(extension: Extension): ExtensionGroup {
    if (extension.away) return AWAY;
    return this.sectionOf(extension.type) === "interface" || this.extensionType === "All Types"
      ? extension.type : this.extensionType;
  }
  get searchingExtensions() {
    return !!(this.query.trim() || this.extensionQuery.trim());
  }
  get autoExpandExtensionGroups() {
    return this.searchingExtensions || this.extensionType !== "All Types" || this.extensionPlace !== ALL_PLACES;
  }
  extensionGroupOpen(category: ExtensionGroup) {
    return this.openExtensionGroups.has(category) ||
      ((category === AWAY || this.autoExpandExtensionGroups) && !this.closedSearchGroups.has(category));
  }
  setExtensionGroupOpen(category: ExtensionGroup, open: boolean) {
    if (open) {
      this.openExtensionGroups.add(category);
      this.closedSearchGroups.delete(category);
    } else {
      this.openExtensionGroups.delete(category);
      this.closedSearchGroups.add(category);
    }
    this.changed();
  }
  effectGroupOpen(key: string) {
    return !this.collapsedEffects.has(key);
  }
  toggleEffectGroup(key: string) {
    if (!this.collapsedEffects.delete(key)) this.collapsedEffects.add(key);
    this.changed();
  }
  pickEffectScope(value: string) {
    if (!this.effectScopes.some((scope) => scope.v === value)) return;
    this.effectScope = value;
    this.indexEffects();
    this.changed();
  }
  private indexEffects() {
    for (const section of this.effectSections) this.extensionGroups.delete(section.key);
    this.effectSections = [];
    this.effectScopes = [];
    const rows = this.extensionGroups.get("Effects");
    if (!rows?.some((row) => row.effects?.length || (row.contributes ?? row.includes).includes("transitions"))) {
      if (!this.searchingExtensions) this.effectScope = "all";
      return;
    }
    // The registry supplies the category order. Use an extension's first
    // category for browsing, but find a pack in every category it supports.
    const order = new Map<string, number>();
    const groups = new Map<string, Extension[]>();
    const recent = new Map<Extension, number>();
    for (const row of rows) {
      const names = effectCategories(row);
      for (const effect of row.effects ?? []) {
        if (effect.group) order.set(effect.group, effect.order);
        if (effect.recent != null)
          recent.set(row, Math.min(recent.get(row) ?? Infinity, effect.recent));
      }
      for (const name of names) {
        if (!order.has(name)) order.set(name, Infinity);
      }
      const name = names[0]!;
      const group = groups.get(name) ?? [];
      group.push(row);
      groups.set(name, group);
    }
    const names = [...order.keys()].sort((a, b) => order.get(a)! - order.get(b)!);
    this.effectScopes = [
      { v: "all", label: "All Categories" },
      ...(recent.size ? [{ v: "recent", label: "Recent" }] : []),
      ...names.map((name) => ({ v: "group:" + name, label: name })),
    ];
    if (!this.searchingExtensions && !this.effectScopes.some((scope) => scope.v === this.effectScope))
      this.effectScope = "all";
    const section = (title: string, entries: Extension[]) => {
      const key = "fx:" + encodeURIComponent(title);
      this.extensionGroups.set(key, entries);
      this.effectSections.push({ key, title });
    };
    if (this.searchingExtensions) section("Results", rows);
    else if (this.effectScope === "recent")
      section("Recent", [...recent.keys()].sort((a, b) => recent.get(a)! - recent.get(b)!));
    else if (this.effectScope !== "all") {
      const name = this.effectScope.slice(6);
      section(name, rows.filter((row) => effectCategories(row).includes(name)));
    } else {
      for (const name of names) {
        const group = groups.get(name);
        if (group) section(name, group);
      }
    }
  }
  setExtensionFilter(filter: ExtensionFilter) {
    if (filter === this.extensionFilter) return;
    this.extensionFilter = filter;
    this.reindex();
    this.changed();
  }
  get categories(): ExtensionGroup[] {
    return [AWAY, ...extensionTypes].filter(
      (type): type is ExtensionGroup => type !== "All Types" && this.extensionGroups.has(type),
    );
  }
  /** The drawn window has no Interface page yet: all of them are on one. */
  private sectionOf(type: ExtensionGroup) {
    return this.publication.drawn ? "extensions" : extensionSection(type);
  }
  /** The page an extension is on. One workspace's list on Panels & Effects
   * has all of them. */
  pageOf(type: ExtensionGroup) {
    return this.active === "extensions" && this.extensionPlace !== ALL_PLACES && !this.query.trim()
      ? "extensions"
      : this.sectionOf(type);
  }
  extensionList(category: string) {
    const rows = this.extensionGroups.get(category) ?? [];
    const viewport = this.viewports.get(category);
    const anchor = viewport?.anchorId && rows.findIndex((row) => row.id === viewport.anchorId);
    const first = typeof anchor === "number" && anchor >= 0 ? anchor : 0;
    const count = viewport?.count ?? 40;
    const range: [number, number] = [
      Math.max(0, first - count),
      Math.min(rows.length, first + count * 2),
    ];
    return { rows, range, anchorId: viewport?.anchorId };
  }
  async hydrate() {
    if (!this.alive || !this.profileSettings) return;
    const epoch = this.epoch;
    await Promise.all(
      generalRows(this.publication.multiWindow, this.publication.updates)
        .filter((r) => r.profileKey)
        .map(async (row) => {
          const key = row.profileKey!;
          // Per-key pending guard prevents a late initial read overwriting a user edit.
          const initial = this.profile.get(key);
          try {
            const ack = await this.profileSettings!.getSetting(key);
            if (!ack.accepted) throw new Error("Profile setting read rejected");
            if (
              !this.alive ||
              epoch !== this.epoch ||
              this.pending.has(row.id) ||
              this.profile.get(key) !== initial
            )
              return;
            if (ack.value !== undefined) this.profile.set(key, ack.value);
          } catch (error) {
            if (this.alive && epoch === this.epoch) {
              this.failedReads.add(row.id);
              this.failures.set(row.id, error);
            }
          }
        }),
    );
    this.changed();
  }
  /** Resolve a row through the catalogue, including Playback rows moved
   * out of General. A long command list may publish the target later. */
  showRow(target: string): boolean {
    if (!this.publication.drawn) return false;
    const row = this.rows.find((r) =>
      `settings.row.${r.id}` === target ||
      (target === "settings.row.shortcuts.share" && shareShortcuts.includes(r.id)),
    );
    if (row) {
      this.show(row.section);
      const id = shareShortcuts.includes(row.id) ? "shortcuts.share" : row.id;
      this.window.scrollTo(`settings.row.${id}`, { reduceMotion: true });
      return true;
    }
    const command = this.publication.shortcuts?.rows.find(
      (r) => `settings.shortcut.${r.id}` === target,
    );
    if (!command) return false;
    this.commandVisit = (this.commandVisit ?? 0) + 1;
    this.show("shortcuts");
    this.window.scrollTo(`settings.shortcut.${command.id}`, { reduceMotion: true });
    return true;
  }
  show(target?: Section) {
    if (!this.alive) return;
    this.open = true;
    this.query = "";
    this.reindex();
    this.active =
      target && this.availableSections.includes(target)
        ? target
        : "general";
    this.awaited =
      target && target !== this.active ? target : undefined;
    this.window.present(this.active);
    this.window.scrollTo(this.active, { reduceMotion: true });
    this.changed();
  }
  close() {
    if (!this.alive || !this.open) return;
    this.open = false;
    this.awaited = undefined;
    this.awaitedExtension = undefined;
    this.window.closeAndRestoreFocus();
    this.changed();
  }
  select(section: Section) {
    if (!this.alive) return;
    if (section === "account" && this.query) {
      this.query = "";
      this.searching = false;
      this.searchEpoch++;
      this.reindex();
    }
    if (!this.visibleSections.includes(section)) return;
    this.awaited = undefined;
    this.awaitedExtension = undefined;
    this.active = section;
    this.window.title(section);
    this.window.scrollTo(section, { reduceMotion: this.reduceMotion });
    this.changed();
  }
  trackSection(section: Section) {
    if (!this.alive) return;
    if (!this.visibleSections.includes(section) || this.active === section)
      return;
    this.active = section;
    this.window.title(section);
    this.changed();
  }
  /** Called only by the source-list handler; typing arrows in fields remains native. */
  navigate(key: string) {
    const visible = this.visibleSections;
    const index = Math.max(0, visible.indexOf(this.active));
    const next =
      key === "Home"
        ? 0
        : key === "End"
          ? visible.length - 1
          : key === "ArrowUp"
            ? Math.max(0, index - 1)
            : key === "ArrowDown"
              ? Math.min(visible.length - 1, index + 1)
              : -1;
    if (next >= 0 && visible[next]) this.select(visible[next]);
  }
  key(event: EventDetail): boolean {
    if (!this.alive) return false;
    const command = event.metaKey || event.ctrlKey;
    const exact = command && !event.altKey && !event.shiftKey;
    if (exact && event.key === ",") {
      if (!event.repeat) this.open ? this.close() : this.show();
      return true;
    }
    if (exact && event.key?.toLowerCase() === "w") {
      this.close();
      return true;
    }
    if (exact && event.key?.toLowerCase() === "f") {
      this.window.focusSearch();
      return true;
    }
    if (event.key !== "Escape") return false;
    if (this.query) void this.search("");
    else if (this.detailId) {
      this.detailId = undefined;
      this.changed();
    } else this.close();
    return true;
  }
  async search(query: string) {
    if (query.trim() !== this.query.trim()) this.closedSearchGroups.clear();
    this.query = query;
    this.searching = true;
    const epoch = ++this.searchEpoch;
    this.changed(); // keep previous results while the worker computes
    await Promise.resolve();
    if (!this.alive || epoch !== this.searchEpoch) return;
    this.reindex();
    this.searching = false;
    this.window.announce(
      this.matches.count
        ? `${this.matches.count} settings found`
        : "No Results. Try a different search.",
    );
    this.changed();
  }
  filterExtensions(query: string, type: ExtensionType = this.extensionType) {
    if (query === this.extensionQuery && type === this.extensionType) return;
    if (query.trim() !== this.extensionQuery.trim() || type !== this.extensionType)
      this.closedSearchGroups.clear();
    this.extensionQuery = query;
    this.extensionType = type;
    this.reindex();
    this.changed();
  }
  /** The list with what is in one workspace alone, or in none. */
  setExtensionPlace(place: string) {
    if (place === this.extensionPlace) return;
    this.closedSearchGroups.clear();
    this.extensionPlace = place;
    this.reindex();
    this.changed();
  }
  /** The list comes forward with all that is in `place`, whatever hid some. */
  openExtensions(place: string) {
    this.show("extensions");
    this.detailId = undefined;
    this.extensionFilter = "all";
    this.extensionQuery = "";
    this.extensionType = "All Types";
    this.setExtensionPlace(place);
    this.reindex();
    this.changed();
  }
  private reindex() {
    const query = this.query.trim().toLocaleLowerCase();
    const matches = emptyMatches();
    for (const row of this.rows)
      if (!query || searchable(row).includes(query)) {
        matches.rows.add(row.id);
        matches.sections.add(row.section);
        matches.count++;
      }
    for (const model of this.publication.speech)
      if (
        !query ||
        `${model.name} ${model.size}`.toLocaleLowerCase().includes(query)
      ) {
        matches.rows.add(`speech.${model.id}`);
        matches.sections.add("transcription");
        matches.count++;
      }
    // Only pages the window can show are indexed: a hidden result would
    // suppress the empty state.
    const drawn = this.publication.drawn;
    const mods = drawn ? undefined : this.publication.interfaceMods;
    for (const mod of mods?.mods ?? []) {
      const text = `${mod.name} ${mod.subtitle} ${mod.id} ${mod.kind}`.toLocaleLowerCase();
      if (!query || text.includes(query)) {
        matches.sections.add("interface");
        matches.count++;
      }
    }
    const tweaks = mods?.tweaks ?? [];
    if (!drawn && query && ("interface powermove tweaks keep open extension panels".includes(query) ||
      tweaks.some(t => (t.name + " " + t.subtitle).toLocaleLowerCase().includes(query)))) {
      matches.sections.add("interface");
      matches.count++;
    }
    const installed = this.publication.extensions.filter((item) => item.source !== "Built in");
    const packages = installed.filter((item) => this.sectionOf(item.type) === "extensions");
    this.extensionTypeOptions = extensionTypes.filter((type) =>
      type === "All Types" || (this.sectionOf(type) === "extensions" &&
        packages.some((extension) => provides(extension, type))),
    );
    if (!this.extensionTypeOptions.includes(this.extensionType)) this.extensionType = "All Types";
    const places = new Set(installed.flatMap((item) => item.places ?? []));
    // The workspaces by name, and what is in none after them.
    const ordered = [...places].sort((a, b) => Number(a === ON_THIS_MAC) - Number(b === ON_THIS_MAC) || a.localeCompare(b));
    this.extensionPlaceOptions = [ALL_PLACES, ...ordered];
    if (!this.extensionPlaceOptions.includes(this.extensionPlace)) this.extensionPlace = ALL_PLACES;
    const extensionQuery = this.extensionQuery.trim().toLocaleLowerCase();
    const filtered: Extension[] = [];
    const counts = { all: packages.length, enabled: 0, off: 0, attention: 0 };
    for (const extension of installed) {
      const section = this.sectionOf(extension.type);
      if (section === "extensions") {
        if (!extension.away) counts[extension.enabled ? "enabled" : "off"]++;
        if (extension.attention) counts.attention++;
      }
      const text = query || extensionQuery ? extensionSearchText(extension) : "";
      if (query && !text.includes(query)) continue;
      matches.extensions.add(extension.id);
      matches.sections.add(section);
      matches.count++;
      // The local filters on Panels & Effects never hide Interface rows. One
      // workspace's list has those of its own too.
      if (section === "interface" && (query || this.extensionPlace === ALL_PLACES)) {
        filtered.push(extension);
        continue;
      }
      if (extensionQuery && !text.includes(extensionQuery)) continue;
      if (this.extensionType !== "All Types" && !provides(extension, this.extensionType)) continue;
      if (this.extensionPlace !== ALL_PLACES && !extension.places?.includes(this.extensionPlace)) continue;
      const filter = this.extensionFilter;
      if (
        filter === "all" ||
        (filter === "enabled" && extension.enabled) ||
        (filter === "off" && !extension.enabled && !extension.away) ||
        (filter === "attention" && extension.attention)
      ) filtered.push(extension);
    }
    this.filtered = filtered;
    this.extensionGroups.clear();
    for (const extension of filtered) {
      const category = this.extensionCategory(extension);
      let group = this.extensionGroups.get(category);
      if (!group) {
        group = [];
        this.extensionGroups.set(category, group);
      }
      group.push(extension);
    }
    this.indexEffects();
    this.extensionCounts = counts;
    this.indexShortcuts(query, matches);
    if (!query)
      for (const section of this.availableSections)
        matches.sections.add(section);
    this.matches = matches;
  }
  private indexShortcuts(query: string, matches: Matches) {
    // A shortcut is found by its command, its menu, or its key written as
    // glyphs (⌥⇧S) or words (option shift s, opt-shift-s, alt+shift+s).
    const shortcutRows = this.publication.shortcuts?.rows ?? [];
    if (!query) {
      if (shortcutRows.length) {
        matches.sections.add("shortcuts");
        for (const row of shortcutRows) {
          matches.rows.add(`shortcut.${row.id}`);
          matches.count++;
        }
      }
    } else {
      const queryWords = query.replace(/[+-]/g, " ").split(/\s+/).filter(Boolean);
      for (const row of shortcutRows) {
        const text = [
          row.label,
          row.menu,
          ...row.keys,
          ...row.chords.map((c) =>
            c
              .replace(/\bcmd\b/, "cmd command")
              .replace(/\bctrl\b/, "ctrl control")
              .replace(/\balt\b/, "alt opt option")
              .replace(/\+/g, " "),
          ),
        ]
          .join(" ")
          .toLocaleLowerCase();
        if (
          text.includes(query) ||
          (queryWords.length > 0 &&
            (() => {
              const own = text.split(/\s+/);
              return queryWords.every((word) => own.includes(word));
            })())
        ) {
          matches.rows.add(`shortcut.${row.id}`);
          matches.sections.add("shortcuts");
          matches.count++;
        }
      }
    }
  }
  /** Each native category list reports its own logical row indices. */
  viewport(category: string, first: number, count: number) {
    if (![first, count].every(Number.isSafeInteger) || first < 0 || count < 0)
      throw new RangeError("Invalid viewport");
    const rows = this.extensionGroups.get(category) ?? [];
    const anchorId = rows[Math.min(first, rows.length)]?.id;
    this.viewports.set(category, { count, anchorId });
    this.changed();
  }
  inspect() {
    return {
      revision: this.publication.revision,
      activeSection: this.active,
      query: this.query,
      detailId: this.detailId,
      open: this.open,
      extensionCount: this.filtered.length,
      pending: [...this.pending],
      failedIds: [...this.failures.keys()],
    };
  }
  closeDetail() {
    this.detailId = undefined;
    this.changed();
  }
  /** Settings comes forward on extension `id`'s page, whatever the list's
   * filter hides. */
  openExtension(id: string) {
    const extension = this.publication.extensions.find((item) => item.id === id);
    this.show(extension ? this.sectionOf(extension.type) : "extensions");
    this.awaitedExtension = undefined;
    if (!extension) {
      this.awaitedExtension = id;
      return;
    }
    this.extensionFilter = "all";
    this.extensionQuery = "";
    this.extensionType = "All Types";
    this.extensionPlace = ALL_PLACES;
    this.reindex();
    this.viewExtension(id);
  }
  viewExtension(id: string) {
    if (!this.filtered.some((e) => e.id === id)) return;
    this.detailId = id;
    this.changed();
    // Its History, read by the host for the page now open. The Library
    // keeps none of one it hasn't got.
    if (!this.detail?.outside) void this.perform({ type: "extension.history", id });
  }
  publish(publication: Publication) {
    if (!this.alive || publication.revision <= this.publication.revision)
      return false;
    if (publication.project?.id !== this.publication.project?.id) {
      this.epoch++;
      this.pending.clear();
      this.chosen.clear();
      this.queued.clear();
      this.failures.clear();
    }
    this.publication = publication;
    if (!this.availableSections.includes(this.active)) this.active = "general";
    if (this.open && this.awaited && this.availableSections.includes(this.awaited)) {
      this.active = this.awaited;
      this.awaited = undefined;
      this.window.scrollTo(this.active, { reduceMotion: true });
    }
    if (!this.publication.extensions.some((e) => e.id === this.detailId))
      this.detailId = undefined;
    this.reindex();
    const extension = this.awaitedExtension;
    if (this.open && extension && publication.extensions.some((e) => e.id === extension))
      this.openExtension(extension);
    this.window.title(this.active);
    this.changed();
    return true;
  }
  /** A row's choice. A choice made while an earlier one of the same row is
   * still saving is never dropped: it shows at once and is saved when the
   * earlier save returns, the last choice winning. */
  async write(id: string, value: Json): Promise<boolean> {
    if (!this.alive) return false;
    const row = this.rows.find((r) => r.id === id);
    if (
      !row ||
      row.disabled ||
      row.busy ||
      row.control === "secure" ||
      !validValue(row, value)
    )
      return false;
    this.chosen.set(id, value);
    if (this.pending.has(id)) {
      this.queued.set(id, value);
      this.changed();
      return true;
    }
    const epoch = this.epoch;
    const saved = row.profileKey
      ? await this.saveProfile(id, row.profileKey, value)
      : await this.perform({ type: "write", id, value });
    if (!this.alive || epoch !== this.epoch) return false;
    const next = this.queued.get(id);
    this.queued.delete(id);
    if (next !== undefined) return this.write(id, next);
    this.chosen.delete(id);
    this.changed();
    return saved;
  }
  private async saveProfile(id: string, key: string, value: Json) {
    if (!this.profileSettings) return false;
    const epoch = this.epoch;
    this.pending.add(id);
    this.failures.delete(id);
    this.failedReads.delete(id);
    this.changed();
    try {
      const ack = await this.profileSettings.setSetting(key, value);
      if (!ack.accepted) throw new Error("Profile setting write rejected");
      if (!this.alive || epoch !== this.epoch) return false;
      this.profile.set(key, value);
      this.reindex();
      return true;
    } catch (error) {
      if (this.alive && epoch === this.epoch) this.failures.set(id, error);
      return false;
    } finally {
      if (this.alive && epoch === this.epoch) {
        this.pending.delete(id);
        this.changed();
      }
    }
  }
  async perform(action: Action) {
    if (!this.services || !this.alive) return false;
    const id = "id" in action ? action.id : action.type;
    if (this.pending.has(id)) return false;
    if (action.type === "write") {
      const row = this.rows.find((r) => r.id === id);
      if (
        !row ||
        row.disabled ||
        row.busy ||
        row.control === "secure" ||
        row.profileKey ||
        !validValue(row, action.value)
      )
        return false;
    }
    if (action.type === "speech") {
      const item = this.publication.speech.find((item) => item.id === id);
      const states = {
        download: "available",
        cancel: "downloading",
        remove: "installed",
        retry: "error",
        use: "installed",
      };
      if (!item || item.state !== states[action.action]) return false;
      if (action.action === "use" && item.inUse) return false;
    }
    if (action.type === "shortcut") {
      const row = this.publication.shortcuts?.rows.find(
        (r) => r.id === action.id,
      );
      if (!row || row.fixed) return false;
    }
    if (action.type === "row") {
      const row =
        this.rows.find((r) => r.id === id) ??
        this.publication.extensions.flatMap((e) => e.project ?? []).find((r) => r.id === id);
      // A row offers its action and, while a sign-in waits on the browser,
      // two more (Enter Code… and Open Sign-In Page beside Cancel).
      const offered =
        row?.action === action.action ||
        row?.secondaryAction === action.action ||
        row?.codeAction === action.action;
      if (!row || row.disabled || row.busy || !offered) return false;
    }
    if (action.type.startsWith("extension.")) {
      const extension = this.publication.extensions.find((e) => e.id === id);
      if (
        !extension ||
        (action.type === "extension.archive" && !extension.canArchive) ||
        (action.type === "extension.allow" && !extension.waiting) ||
        (action.type === "extension.restore" &&
          !extension.history?.some((v) => v.id === action.version && !v.current && !v.deleted))
      )
        return false;
    }
    const epoch = this.epoch;
    this.pending.add(id);
    this.failures.delete(id);
    this.changed();
    try {
      const next = await this.services.perform(
        action,
        this.publication.revision,
      );
      if (!this.alive || epoch !== this.epoch) return false;
      return this.publish(next);
    } catch (error) {
      if (this.alive && epoch === this.epoch) this.failures.set(id, error);
      return false;
    } finally {
      if (this.alive && epoch === this.epoch) {
        this.pending.delete(id);
        this.changed();
      }
    }
  }
  dispose() {
    this.alive = false;
    this.epoch++;
    this.searchEpoch++;
    this.listeners.clear();
    this.pending.clear();
    this.chosen.clear();
    this.queued.clear();
    this.profile.clear();
  }
}
function validValue(row: Row, value: Json) {
  if (row.control === "choice")
    return (
      row.options?.some(
        (option) =>
          !option.disabled &&
          JSON.stringify(option.v) === JSON.stringify(value),
      ) ?? false
    );
  if (row.control === "number")
    return (
      typeof value === "number" &&
      Number.isFinite(value) &&
      (row.min === undefined || value >= row.min) &&
      (row.max === undefined || value <= row.max)
    );
  if (row.control === "switch") return typeof value === "boolean";
  if (row.control === "text" || row.control === "colour")
    return typeof value === "string";
  return false;
}
