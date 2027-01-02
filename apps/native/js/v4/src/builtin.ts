/**
 * The contract between a panel's `mount` / extension's `activate` and the
 * window that hosts it. Built-in panels mount through `BuiltinEnv`, and user
 * extensions receive the same environment plus all 6 capability layers
 * (`powermove/builtin`).
 */
import type { HostClient } from "./host-api";
import type { Json, Transport } from "./protocol";
import type { SurfaceRoot } from "./renderer";

export type Capability =
  | "commands"
  | "themes"
  | "menus"
  | "overlays"
  | "timeline"
  | "effects"
  | "transitions"
  | "layers"
  | "toolbar"
  | "toolbar.declare"
  | "toolbar.modify"
  | "toolbar.contributeAddItem"
  | "panelHeader"
  | "panelHeader.modify"
  | "menuBar"
  | "statusBar"
  | "statusBar.contribute"
  | "statusBar.modify"
  | "ui"
  | "ui.surfaces"
  | "tools"
  | "slots"
  | "events"
  | "workspace"
  | "workspace.setLayout"
  | "dialogs"
  | "fs"
  | "storage"
  | "net"
  | "clipboard"
  | "media"
  | "shell";

export interface ApiInfo {
  readonly version: number;
  readonly capabilities: readonly Capability[];
  has(capability: string): boolean;
}

export interface BuiltinEnv {
  /** The panel id this mount draws (the built-in's id for a fork). */
  panel: string;
  /** Synchronous host operations of this panel's realm. */
  native(operation: string, input?: unknown): any;
  /** An AppKit / native host request answered asynchronously. */
  platform(operation: string, input?: unknown): Promise<any>;
  host: HostClient;
  transport: Transport;
  rootOptions: { generation: number };
  /** A new surface root on this panel's transport. */
  root(): SurfaceRoot;
  /** A kernel command through the host client; resolves with its value. */
  command<T = Json | undefined>(name: string, args?: unknown): Promise<T>;
  /** Rust-owned field bindings by name. */
  fields(names: string[]): any;
  activatePanel(id: string): void;
  report(error: unknown): void;
  /** Extensions: runtime API version and feature detection. */
  api?: ApiInfo;
  /** Extensions: state handed across a reload (see `Hot`). */
  hot?: Hot;
  /** Extensions: commands in the palette and keymap (see `Commands`). */
  commands?: Commands;
  /** Extensions: themes for the whole window (see `Themes`). */
  themes?: Themes;
  /** Register GLSL effects in the native catalog. */
  effects?: import("./effect-definition").Effects;
  /** Layer 4: register GLSL transitions in the native catalog. */
  transitions?: Transitions;
  /** Layer 4: register custom procedural / shader layer types. */
  layers?: Layers;
  /** Extensions: context-menu items (see `Menus`). */
  menus?: Menus;
  /** Extensions: drawing over the viewer (see `Overlays`). */
  overlays?: Overlays;
  /** Extensions: the timeline's columns, metrics, and clip painters. */
  timeline?: Timeline;
  /** Layer 1: contribute items to the native window toolbar. */
  toolbar?: Toolbar;
  statusBar?: StatusBar;
  ui?: Ui;
  /** Layer 1: contribute action buttons/pills to any panel header. */
  panelHeader?: PanelHeader;
  /** Layer 1: contribute items to the macOS menu bar. */
  menuBar?: MenuBar;
  /** Layer 2: register interactive viewer tools & custom gizmos. */
  tools?: Tools;
  /** Layer 3: contribute live UI slots inside built-in panels without forking. */
  slots?: Slots;
  /** Layer 5: subscribe to editor lifecycle events. */
  events?: Events;
  /** Layer 5: inspect and control panels, tools, commands, and notifications. */
  workspace?: Workspace;
  /** Layer 5: native macOS open/save/confirm/alert dialogs. */
  dialogs?: Dialogs;
  /** Layer 6: native filesystem access (including hidden files). */
  fs?: Fs;
  /** Layer 6: persistent per-extension JSON key-value storage across restarts. */
  storage?: Storage;
  /** Layer 6: native HTTP/HTTPS fetch without browser CORS limits. */
  net?: Net;
  /** Layer 6: native system clipboard text access. */
  clipboard?: Clipboard;
  /** Layer 6: native project media import helpers. */
  media?: Media;
  exports?: Exports;
  /** Layer 6: Finder reveal, open files/URLs, and command execution. */
  shell?: Shell;
  /** The viewer: skim it to a time, as a timeline's skimmer does. */
  viewer?: Viewer;
  /** Messages between extensions (a browser telling a timeline what to edit). */
  messages?: Messages;
}

/** Context passed to `export function activate(ctx: ActivateContext)`. */
export interface ActivateContext {
  host: HostClient;
  id: string;
  api: ApiInfo;
  hot: Hot;
  commands: Commands;
  themes: Themes;
  effects: import("./effect-definition").Effects;
  transitions: Transitions;
  layers: Layers;
  menus: Menus;
  overlays: Overlays;
  timeline: Timeline;
  toolbar: Toolbar;
  statusBar: StatusBar;
  ui: Ui;
  panelHeader: PanelHeader;
  menuBar: MenuBar;
  tools: Tools;
  slots: Slots;
  events: Events;
  workspace: Workspace;
  dialogs: Dialogs;
  fs: Fs;
  storage: Storage;
  net: Net;
  clipboard: Clipboard;
  media: Media;
  exports: Exports;
  shell: Shell;
  viewer: Viewer;
  messages: Messages;
}

export type ToolbarTarget =
  | "title"
  | "tools"
  | "add"
  | "tasks"
  | "sync"
  | "agent"
  | "export"
  | "panelLibrary";

export type ToolbarZone = "leading" | "center" | "after-add" | "trailing";

export interface ToolbarMenuItem {
  id?: string;
  label: string;
  icon?: string;
  key?: string;
  checked?: boolean;
  disabled?: boolean;
  separator?: boolean;
  submenu?: ToolbarMenuItem[];
  run?: () => unknown;
}

export interface ToolbarItem {
  id: string;
  /** Leave it out (with an `icon`) for an icon-only button; `tooltip` names it. */
  label?: string;
  /** Items sharing a group, in order, draw as one capsule of segments
   * (Final Cut's toolbar clusters) instead of separate buttons. */
  group?: string;
  /** `"panels.<id>"`: the button is lit while that panel is in the window
   * (a Browser or Inspector switch). */
  stateKey?: string;
  /** SF Symbol name (e.g. "sparkles", "folder", "wand.and.stars"). */
  icon?: string;
  tooltip?: string;
  active?: boolean;
  badge?: string;
  zone?: ToolbarZone;
  order?: number;
  variant?: "default" | "accent" | "subtle";
  disabled?: boolean;
  menu?: ToolbarMenuItem[];
  onClick?: () => unknown;
}

export type ToolSegment =
  | "toolSelect"
  | "toolAnchor"
  | "toolShape"
  | "toolPen"
  | "toolText"
  | "toolHand"
  | "toolZoom"
  | "toolRotate";

export interface ToolbarPatch {
  hidden?: boolean;
  label?: string;
  icon?: string;
  tooltip?: string;
  badge?: string;
  order?: number;
  /** "tools" only: the tools its segments show, in order (stock: the first five). */
  segments?: ToolSegment[];
}

export interface ToolbarAddItem {
  id: string;
  label: string;
  icon?: string;
  section?: string;
  tooltip?: string;
  onClick: () => unknown;
}

/** The ordered native toolbar declaration, exclusively owned by the toolbar built-in or its fork. */
export type ToolbarBuiltinId = ToolbarTarget | "settings";
export interface ToolbarDeclarationAction {
  id: string;
  label: string;
  icon?: string;
  tooltip?: string;
  command?: string;
  args?: Json[];
  enabled?: boolean;
  selected?: boolean;
  /** Follow native command availability or a checked menu command/current tool. */
  enabledWhen?: string;
  selectedWhen?: string;
}
export interface ToolbarDeclarationItem
  extends Omit<ToolbarDeclarationAction, "label"> {
  kind:
    | `builtin:${ToolbarBuiltinId}`
    | "button"
    | "toggle"
    | "segmented"
    | "menu"
    | "label"
    | "space"
    | "flexibleSpace"
    | "group";
  label?: string;
  placement?: "leading" | "center" | "trailing";
  /** Overrides the placement's centering behavior, not the array order. */
  centered?: boolean;
  visible?: boolean;
  /** Native item background. Omit for the system default. Excludes spaces and Settings. */
  material?: "auto" | "glass" | "liquidGlass" | "tintedGlass" | "flat" | "solid" | "transparent";
  items?: ToolbarDeclarationAction[];
}

export interface Toolbar {
  declare(items: ToolbarDeclarationItem[]): void;
  contribute(item: ToolbarItem): () => void;
  modify(target: ToolbarTarget, patch: ToolbarPatch): () => void;
  contributeAddItem(item: ToolbarAddItem): () => void;
}

export type StatusBarSide = "left" | "center" | "right";
export type StatusBarTarget = "state" | "offline" | "dimensions" | "workspace";

export interface StatusBarItem {
  id: string;
  side: StatusBarSide;
  order?: number;
  text: string;
  icon?: string;
  tooltip?: string;
  tone?: "default" | "accent" | "warning" | "danger";
  clickable?: boolean;
  onClick?: () => unknown;
}

export interface StatusBarPatch {
  hidden?: boolean;
  text?: string;
}

export interface StatusBar {
  contribute(item: StatusBarItem): () => void;
  modify(target: StatusBarTarget, patch: StatusBarPatch): () => void;
}

export interface UiSurfaces {
  toolbarTargets: ToolbarTarget[];
  toolbarZones: ToolbarZone[];
  statusBarTargets: StatusBarTarget[];
  statusBarSides: StatusBarSide[];
  slots: (SlotName | "panel:<panelId>.top" | "panel:<panelId>.bottom")[];
  inspectorSectionSlots?: (
    | InspectorSectionSlotId
    | "inspector.section:<sectionId>"
  )[];
  contextMenus: ContextMenuLocation[];
  replaceablePanels: string[];
  excluded: string[];
}

export interface Ui {
  surfaces(): UiSurfaces;
}

export interface PanelHeaderAction {
  id: string;
  label?: string;
  /** SF Symbol name (e.g. "sparkles", "plus", "slider.horizontal.3"). */
  icon?: string;
  tooltip?: string;
  active?: boolean;
  onClick: () => unknown;
}

export interface PanelHeaderPatch {
  title?: string;
  icon?: string;
  badge?: string;
  hidden?: boolean;
}

export interface PanelHeader {
  /**
   * Add a trailing action button/pill to `panelId` (e.g. "timeline",
   * "inspector", "viewer", "assets", "agent", or "*" for all eligible panels).
   */
  contribute(panelId: string, action: PanelHeaderAction): () => void;
  modify(panelId: string, patch: PanelHeaderPatch): () => void;
}

export type MenuBarItem =
  | "-"
  | {
      label: string;
      key?: string;
      checked?: boolean;
      disabled?: boolean;
      run?: () => unknown;
      submenu?: MenuBarItem[];
    };

export interface MenuBar {
  /**
   * Append items to an existing macOS menu ("File", "Edit", "Composition",
   * "Layer", "Effect", "Playback", "View", "Window") or create a custom
   * top-level menu (e.g. "Scripts", "Tools"). Automatically removed on unload.
   */
  contribute(menuName: string, items: MenuBarItem[]): () => void;
}

export interface ToolModifiers {
  shift: boolean;
  alt: boolean;
  ctrl: boolean;
  meta: boolean;
}

export interface ToolPointerEvent {
  type: "down" | "move" | "up" | "wheel";
  /** Pointer coordinates in viewer body points. */
  x: number;
  y: number;
  /** Pointer coordinates in composition pixel space. */
  compX: number;
  compY: number;
  /** Composition display scale (points per composition pixel). */
  scale: number;
  /** Composition dimensions in pixels. */
  width: number;
  height: number;
  button: number;
  clickCount: number;
  deltaX?: number;
  deltaY?: number;
  modifiers: ToolModifiers;
}

export interface ToolKeyEvent {
  type: "keyDown";
  key: string;
  modifiers: ToolModifiers;
}

export interface ToolDefinition {
  id: string;
  title: string;
  icon?: string;
  shortcut?: string;
  cursor?: string;
  showInToolbar?: boolean;
  /** Optional overlay component rendered above the viewer while this tool is active. */
  overlay?: (props: { frame: Json; active: boolean }) => unknown;
  onActivate?: () => unknown;
  onDeactivate?: () => unknown;
  onPointerDown?: (event: ToolPointerEvent) => unknown;
  onPointerMove?: (event: ToolPointerEvent) => unknown;
  onPointerUp?: (event: ToolPointerEvent) => unknown;
  onWheel?: (event: ToolPointerEvent) => unknown;
  onKeyDown?: (event: ToolKeyEvent) => unknown;
}

export type TextAlign = "left" | "center" | "right";

export interface TextToolDefaults {
  font: string;
  weight: number;
  size: number;
  color: string;
  italic: boolean;
  align: TextAlign;
  tracking: number;
  leading: number;
}

export type ShapeToolVariant =
  | "rect"
  | "rounded"
  | "ellipse"
  | "polygon"
  | "star"
  | "line";

export interface ShapeToolDefaults {
  variant: ShapeToolVariant;
  fill: string;
  stroke: string;
  strokeWidth: number;
  cornerRadius: number;
  sides: number;
}

export interface PenToolDefaults {
  stroke: string;
  strokeWidth: number;
  fill: string;
  closed: boolean;
}

export interface ToolDefaults {
  text: TextToolDefaults;
  shape: ShapeToolDefaults;
  pen: PenToolDefaults;
}

export type ToolKind = keyof ToolDefaults;

export interface ToolState {
  tool: string;
  toolShape: string;
  defaults: ToolDefaults;
}

export const DEFAULT_TOOL_STATE: ToolState = {
  tool: "select",
  toolShape: "rect",
  defaults: {
    text: {
      // The host says which (new text's font on this Mac), and gives it to
      // text added without one.
      font: "",
      weight: 600,
      size: 128,
      color: "#F2F2F2",
      italic: false,
      align: "left",
      tracking: -2,
      leading: 1.1,
    },
    shape: {
      variant: "rect",
      fill: "#4F8EF7",
      stroke: "#FFFFFF",
      strokeWidth: 0,
      cornerRadius: 12,
      sides: 5,
    },
    pen: {
      stroke: "#F2F2F2",
      strokeWidth: 4,
      fill: "none",
      closed: false,
    },
  },
};

const VALID_SHAPE_VARIANTS = new Set<ShapeToolVariant>([
  "rect",
  "rounded",
  "ellipse",
  "polygon",
  "star",
  "line",
]);

export function normalizeToolState(raw: unknown): ToolState {
  const src =
    raw && typeof raw === "object" && !Array.isArray(raw)
      ? (raw as Record<string, unknown>)
      : {};
  const defaults =
    src.defaults &&
    typeof src.defaults === "object" &&
    !Array.isArray(src.defaults)
      ? (src.defaults as Record<string, unknown>)
      : {};
  const textRaw =
    defaults.text &&
    typeof defaults.text === "object" &&
    !Array.isArray(defaults.text)
      ? (defaults.text as Record<string, unknown>)
      : {};
  const shapeRaw =
    defaults.shape &&
    typeof defaults.shape === "object" &&
    !Array.isArray(defaults.shape)
      ? (defaults.shape as Record<string, unknown>)
      : {};
  const penRaw =
    defaults.pen &&
    typeof defaults.pen === "object" &&
    !Array.isArray(defaults.pen)
      ? (defaults.pen as Record<string, unknown>)
      : {};
  const toolShape =
    typeof src.toolShape === "string" && src.toolShape
      ? src.toolShape
      : DEFAULT_TOOL_STATE.toolShape;
  const shapeVariantRaw =
    typeof shapeRaw.variant === "string" ? shapeRaw.variant : toolShape;
  const variant = VALID_SHAPE_VARIANTS.has(shapeVariantRaw as ShapeToolVariant)
    ? (shapeVariantRaw as ShapeToolVariant)
    : DEFAULT_TOOL_STATE.defaults.shape.variant;
  const align =
    textRaw.align === "center" || textRaw.align === "right"
      ? textRaw.align
      : "left";

  return {
    tool:
      typeof src.tool === "string" && src.tool
        ? src.tool
        : DEFAULT_TOOL_STATE.tool,
    toolShape,
    defaults: {
      text: {
        font:
          typeof textRaw.font === "string" && textRaw.font
            ? textRaw.font
            : DEFAULT_TOOL_STATE.defaults.text.font,
        weight:
          typeof textRaw.weight === "number" && Number.isFinite(textRaw.weight)
            ? textRaw.weight
            : DEFAULT_TOOL_STATE.defaults.text.weight,
        size:
          typeof textRaw.size === "number" && Number.isFinite(textRaw.size)
            ? textRaw.size
            : DEFAULT_TOOL_STATE.defaults.text.size,
        color:
          typeof textRaw.color === "string" && textRaw.color
            ? textRaw.color
            : DEFAULT_TOOL_STATE.defaults.text.color,
        italic:
          typeof textRaw.italic === "boolean"
            ? textRaw.italic
            : DEFAULT_TOOL_STATE.defaults.text.italic,
        align,
        tracking:
          typeof textRaw.tracking === "number" &&
          Number.isFinite(textRaw.tracking)
            ? textRaw.tracking
            : DEFAULT_TOOL_STATE.defaults.text.tracking,
        leading:
          typeof textRaw.leading === "number" &&
          Number.isFinite(textRaw.leading)
            ? textRaw.leading
            : DEFAULT_TOOL_STATE.defaults.text.leading,
      },
      shape: {
        variant,
        fill:
          typeof shapeRaw.fill === "string" && shapeRaw.fill
            ? shapeRaw.fill
            : DEFAULT_TOOL_STATE.defaults.shape.fill,
        stroke:
          typeof shapeRaw.stroke === "string" && shapeRaw.stroke
            ? shapeRaw.stroke
            : DEFAULT_TOOL_STATE.defaults.shape.stroke,
        strokeWidth:
          typeof shapeRaw.strokeWidth === "number" &&
          Number.isFinite(shapeRaw.strokeWidth)
            ? shapeRaw.strokeWidth
            : DEFAULT_TOOL_STATE.defaults.shape.strokeWidth,
        cornerRadius:
          typeof shapeRaw.cornerRadius === "number" &&
          Number.isFinite(shapeRaw.cornerRadius)
            ? shapeRaw.cornerRadius
            : DEFAULT_TOOL_STATE.defaults.shape.cornerRadius,
        sides:
          typeof shapeRaw.sides === "number" && Number.isFinite(shapeRaw.sides)
            ? Math.round(shapeRaw.sides)
            : DEFAULT_TOOL_STATE.defaults.shape.sides,
      },
      pen: {
        stroke:
          typeof penRaw.stroke === "string" && penRaw.stroke
            ? penRaw.stroke
            : DEFAULT_TOOL_STATE.defaults.pen.stroke,
        strokeWidth:
          typeof penRaw.strokeWidth === "number" &&
          Number.isFinite(penRaw.strokeWidth)
            ? penRaw.strokeWidth
            : DEFAULT_TOOL_STATE.defaults.pen.strokeWidth,
        fill:
          typeof penRaw.fill === "string" && penRaw.fill
            ? penRaw.fill
            : DEFAULT_TOOL_STATE.defaults.pen.fill,
        closed:
          typeof penRaw.closed === "boolean"
            ? penRaw.closed
            : DEFAULT_TOOL_STATE.defaults.pen.closed,
      },
    },
  };
}

export function createToolClient(
  host: HostClient,
): Pick<Tools, "getState" | "setDefaults"> {
  return {
    async getState() {
      const ack = await host.query("project", ["tool"]);
      return normalizeToolState(ack.value);
    },
    async setDefaults(tool, patch) {
      const ack = await host.command("tool.setDefaults", {
        tool,
        patch: patch as unknown as Json,
      });
      return normalizeToolState(ack.value);
    },
  };
}

export function normalizeInspectorSectionSlot(
  sectionId: string,
): InspectorSectionSlotId {
  if (typeof sectionId !== "string" || !sectionId) {
    throw new Error("slots.inspectorSection needs a non-empty section id");
  }
  return (
    sectionId.startsWith("inspector.section:")
      ? sectionId
      : `inspector.section:${sectionId}`
  ) as InspectorSectionSlotId;
}

export interface Tools {
  register(tool: ToolDefinition): () => void;
  activate(id: string | null): void;
  getState(): Promise<ToolState>;
  setDefaults<K extends ToolKind>(
    tool: K,
    patch: Partial<ToolDefaults[K]>,
  ): Promise<ToolState>;
}

export type InspectorSectionSlotId =
  | "inspector.section:top"
  | "inspector.section:tool-defaults"
  | "inspector.section:composition"
  | "inspector.section:content"
  | "inspector.section:transform"
  | "inspector.section:effects"
  | "inspector.section:masks"
  | "inspector.section:bottom"
  | `inspector.section:${string}`;

export type SlotName =
  | "inspector.top"
  | "inspector.bottom"
  | InspectorSectionSlotId
  | "timeline.toolbar"
  | "timeline.footer"
  | "viewer.hud"
  | "agent.toolbar"
  | "assets.toolbar"
  | "toolbar.leading"
  | "toolbar.center"
  | "toolbar.trailing"
  | "statusBar.left"
  | "statusBar.center"
  | "statusBar.right"
  | "viewer.top"
  | "viewer.bottom"
  | "viewer.controls.left"
  | "viewer.controls.right"
  | "timeline.header"
  | "timeline.top"
  | "timeline.bottom"
  | "inspector.header"
  | "assets.top"
  | "assets.bottom"
  | "effects.top"
  | "effects.bottom"
  | "layerEffects.top"
  | "layerEffects.bottom"
  | "agent.top"
  | "agent.bottom"
  | "easing.top"
  | "easing.bottom"
  | "outliner.top"
  | "outliner.bottom"
  | "color.top"
  | "color.bottom"
  | "export.top"
  | "export.bottom"
  | "home.header"
  | "home.top"
  | "home.bottom"
  | "panelLibrary.top"
  | "panelLibrary.bottom"
  | "welcome.top"
  | "welcome.bottom"
  | "store.top"
  | "store.bottom"
  | `panel:${string}.top`
  | `panel:${string}.bottom`;

export type SlotId = SlotName;

export interface Slots {
  /** Render a live native UI component into a built-in panel slot without forking. */
  contribute(slot: SlotId, component: () => unknown): () => void;
  inspector(component: () => unknown, position?: "top" | "bottom"): () => void;
  /** Contribute a non-destructive inline section inside Properties (`inspector.section:<sectionId>`). */
  inspectorSection(sectionId: string, component: () => unknown): () => void;
  timelineToolbar(component: () => unknown): () => void;
  timelineFooter(component: () => unknown): () => void;
  viewerHud(component: () => unknown): () => void;
  agentToolbar(component: () => unknown): () => void;
  assetsToolbar(component: () => unknown): () => void;
}

export interface TransitionDefinition {
  id: string;
  label: string;
  group?: string;
  params?: import("./effect-definition").EffectParameter[];
  frag: string;
  rawShader?: boolean;
  [key: string]: unknown;
}

export interface Transitions {
  register(definition: TransitionDefinition): () => void;
  list(): TransitionDefinition[];
  get(id: string): TransitionDefinition | undefined;
}

export interface LayerDefinition {
  id: string;
  label: string;
  icon?: string;
  version?: number;
  defaults?: Record<string, Json>;
  params?: import("./effect-definition").EffectParameter[];
  renderer: {
    kind: "fragment";
    fragment: string;
    [key: string]: unknown;
  };
  [key: string]: unknown;
}

export interface Layers {
  register(definition: LayerDefinition): () => void;
  list(): LayerDefinition[];
  get(id: string): LayerDefinition | undefined;
}

export type EditorEventName =
  | "playback"
  | "time"
  | "selection"
  | "document"
  | "layout"
  | "tool"
  | "skimming"
  | "command"
  | "export"
  | "exportStart"
  | "exportComplete";

export interface Events {
  on(event: EditorEventName, handler: (payload: Json) => unknown): () => void;
}

export interface WorkspaceLayout {
  openPanels: string[];
  shownPanels: string[];
  contributedPanels: { id: string; title: string }[];
  tool: string;
}

export interface Workspace {
  openPanel(id: string): Promise<void>;
  closePanel(id: string): Promise<void>;
  focusPanel(id: string): Promise<void>;
  togglePanel(id: string): Promise<void>;
  getLayout(): Promise<WorkspaceLayout>;
  setLayout(layout: WorkspaceLayout | Json): Promise<void>;
  runCommand(name: string, args?: Json[]): Promise<void>;
  notify(message: string): Promise<void>;
  setTool(toolId: string): Promise<void>;
}

export interface OpenDialogOptions {
  title?: string;
  message?: string;
  defaultPath?: string;
  multiple?: boolean;
  showHidden?: boolean;
  extensions?: string[];
  canChooseDirectories?: boolean;
}

export interface SaveDialogOptions {
  title?: string;
  message?: string;
  defaultPath?: string;
  defaultName?: string;
  extensions?: string[];
}

export interface ConfirmDialogOptions {
  title: string;
  message?: string;
  confirmLabel?: string;
  cancelLabel?: string;
  destructive?: boolean;
}

export interface AlertDialogOptions {
  title: string;
  message?: string;
  okLabel?: string;
}

export interface Dialogs {
  openFolder(opts?: OpenDialogOptions): Promise<string[] | null>;
  openFiles(opts?: OpenDialogOptions): Promise<string[] | null>;
  saveFile(opts?: SaveDialogOptions): Promise<string | null>;
  confirm(opts: ConfirmDialogOptions): Promise<boolean>;
  alert(opts: AlertDialogOptions): Promise<void>;
}

export interface DirEntry {
  name: string;
  path: string;
  isDir: boolean;
  isFile: boolean;
  isSymlink: boolean;
  isHidden: boolean;
  size: number;
  modifiedMs: number | null;
  extension: string | null;
}

export type FileStat = DirEntry;

export interface ListDirResult {
  path: string;
  parent: string | null;
  entries: DirEntry[];
}

export interface Fs {
  homeDir(): Promise<string>;
  listDir(
    path?: string,
    opts?: { includeHidden?: boolean },
  ): Promise<ListDirResult>;
  stat(path: string): Promise<FileStat | null>;
  exists(path: string): Promise<boolean>;
  readText(path: string, opts?: { maxBytes?: number }): Promise<string>;
  readBytes(path: string, opts?: { maxBytes?: number }): Promise<string>;
  writeText(path: string, content: string): Promise<void>;
  writeBytes(path: string, base64: string): Promise<void>;
  mkdir(path: string): Promise<void>;
  rename(from: string, to: string): Promise<void>;
  trash(path: string): Promise<void>;
}

export interface Storage {
  get<T = Json>(key: string): Promise<T | null>;
  set(key: string, value: Json): Promise<void>;
  delete(key: string): Promise<void>;
  keys(): Promise<string[]>;
  getAll(): Promise<Record<string, Json>>;
  clear(): Promise<void>;
}

export interface FetchInit {
  method?: string;
  headers?: Record<string, string>;
  body?: string;
  bodyBase64?: string;
  timeoutMs?: number;
}

export interface FetchResponse {
  ok: boolean;
  status: number;
  statusText: string;
  headers: Record<string, string>;
  text: string;
  bodyBase64: string;
  json<T = Json>(): T;
}

export interface Net {
  fetch(url: string, init?: FetchInit): Promise<FetchResponse>;
}

export interface Clipboard {
  readText(): Promise<string>;
  writeText(text: string): Promise<void>;
}

/** A file `media.importFiles` brought into the project. */
export interface ImportedAsset {
  /** Its id in the project: what `addAsset`, `useProject().media` and the
   * edit commands name it by. */
  id: string;
  name: string | null;
  kind: string | null;
  duration: number | null;
  width: number | null;
  height: number | null;
}
export interface Media {
  /** Brings files (or folders) into the project's media, and with
   * `addToTimeline` onto the timeline at the playhead. Answers once they are
   * in: the new assets, and the files that could not be read with the reason
   * for each. Rejects with the reason when nothing came in. A file already in
   * the project answers with the asset it is. */
  importFiles(
    paths: string[],
    opts?: { folder?: string; addToTimeline?: boolean },
  ): Promise<{
    assets: ImportedAsset[];
    failed: { name: string | null; error: string }[];
  }>;
}

export interface ExecOptions {
  cwd?: string;
  env?: Record<string, string>;
  stdin?: string;
  timeoutMs?: number;
}

export interface ExecResult {
  code: number;
  stdout: string;
  stderr: string;
  timedOut: boolean;
}

export interface Shell {
  revealInFinder(path: string): Promise<void>;
  openPath(path: string): Promise<boolean>;
  openUrl(url: string): Promise<boolean>;
  exec(
    program: string,
    args?: string[],
    opts?: ExecOptions,
  ): Promise<ExecResult>;
}

export interface Timeline {
  chrome(patch: {
    rowHeight?: number;
    gutterWidth?: number;
    rulerHeight?: number;
    clipRadius?: number;
    keyframeSize?: number;
    showLayerNumbers?: boolean;
    showTypeBadges?: boolean;
    toolbarDensity?: "compact" | "normal" | "comfortable";
    surfaceOrder?: "normal" | "reversed";
    /**
     * Beat and bar lines through the tracks, in seconds (at most 4000 of
     * each). `null` withdraws this extension's grid.
     */
    beatGrid?: { beats?: number[]; downbeats?: number[] } | null;
  }): void;
  paint(painter: (clips: Json[]) => Record<string, unknown[]>): () => void;
}

export interface Overlays {
  viewer(
    component: (props: { frame: Json }) => unknown,
    options?: { interactive?: boolean },
  ): () => void;
}

export type ContextMenuLocation =
  | "panel:context"
  | "layer:context"
  | "timeline:context"
  | "viewer:context"
  | "assets:context"
  | "inspector:context"
  | "effects:context"
  | "home:context"
  | "toolbar:context"
  | "statusBar:context";

export interface Menus {
  contribute(
    location: ContextMenuLocation | "titlebar:right",
    items: (
      ctx: Record<string, Json>,
    ) => MenuContribution[] | Promise<MenuContribution[]>,
  ): () => void;
}
export type MenuContribution =
  | "-"
  | { header: string }
  | {
      label: string;
      kb?: string | null;
      on?: boolean;
      disabled?: boolean;
      run?: () => unknown;
      submenu?: MenuContribution[];
    };

/** A colour in a control recipe: `"#rrggbb"` or a colour token (`"colors.accent"`). */
export type LookPaint = `#${string}` | `colors.${string}`;
/** Control recipes a theme restyles, one family per control both the GPUI
 * kit and V4's drawn kit draw. An AppKit checkbox keeps the system's mark. */
export interface LookControls {
  /** The checked box and the unchecked box's outline. */
  checkbox?: { ink?: LookPaint; on?: { ink?: LookPaint } };
  /** A determinate bar: its track and its travelled part. */
  progress?: { track?: LookPaint; fill?: LookPaint };
  /** A disclosure chevron. */
  disclosure?: { ink?: LookPaint };
  /** A selected row's fill (the text on it keeps 4.5:1). */
  row?: { selected?: { fill?: LookPaint } };
  /** The AppKit slider's public knobs (`fill`: its track fill). */
  slider?: { native?: { fill?: LookPaint } };
}
/** Drawn materials a theme sets (unset fields keep stock). `playhead` and
 * `strip` draw on the timeline (paused and playing alike; the playhead's pin
 * is also its hit target), `guides` on the picture in both viewers. */
export interface LookMaterials {
  playhead?: { color?: LookPaint; width?: number; head?: number };
  strip?: { radius?: number };
  guides?: { color?: LookPaint; safe?: LookPaint };
}
export interface Themes {
  /** Registers a theme. `controls` restyle controls window-wide and
   * `scopes["panel:<id>"].controls` inside one panel; a scope's field beats
   * the window's in that panel, state by state. An invalid recipe throws and
   * nothing registers. */
  register(theme: {
    id: string;
    title: string;
    tokens?: Record<string, string | number>;
    controls?: LookControls;
    materials?: LookMaterials;
    scopes?: Record<
      | `panel:${string}`
      | "timeline"
      | "viewer"
      | "inspector"
      | "agentPanel"
      | "panel",
      { controls?: LookControls; materials?: LookMaterials }
    >;
  }): () => void;
  /** Asks to show this extension's theme, unless the person has chosen a
   * look; acts once per published source. `null` withdraws your request. */
  activate(id: string | null): void;
}

/** What to export and how. Everything is optional: the default is the open
 * composition as an H.264 .mp4 with sound, in the project's export folder. */
export interface ExportOptions {
  /** `mp4`, `prores`, `webm`: video. `gif`: a looping animation (15 fps
   * unless `fps` says). `png-sequence`: a folder of every frame. `png`,
   * `jpeg`: one frame (`at`). `wav`, `m4a`: sound. `srt`, `vtt`: captions.
   * `pmv`: the project with its media. Read from `path`'s ending without it. */
  format?:
    | "mp4"
    | "prores"
    | "webm"
    | "gif"
    | "png-sequence"
    | "png"
    | "jpeg"
    | "wav"
    | "m4a"
    | "srt"
    | "vtt"
    | "pmv";
  /** Where it goes: a file (`~/Movies/Teaser.mov`) or a folder. */
  path?: string;
  /** The file's name, without its ending. */
  name?: string;
  /** Write over a file of that name (it is kept in the export archive).
   * Without it a taken name gets a number. Never a .pmv or a folder. */
  replace?: boolean;
  /** A composition's id; the open one without it. */
  composition?: string;
  /** `"work"`: the work area. */
  range?: "all" | "work";
  /** Only these seconds. */
  start?: number;
  end?: number;
  /** The second a still shows; the playhead without it. */
  at?: number;
  /** Only these layers' ids, a group with all it holds. */
  layers?: string[];
  /** No background: `prores`, `png`, `png-sequence`, `gif`. */
  alpha?: boolean;
  /** 1, 0.5…, or "custom" with `width` and `height`. */
  scale?: number | "custom";
  width?: number;
  height?: number;
  fps?: number;
  quality?: "draft" | "social" | "high" | "max";
  bitrateKbps?: number;
  /** Keep the file under this size. */
  targetMegabytes?: number;
  audio?: boolean;
  /** With `wav` or `m4a`: a file per track too. */
  stems?: boolean;
  motionBlur?: boolean;
  captionsBurn?: boolean;
  captionsSidecar?: "none" | "srt" | "vtt";
  /** The rest of the Export sheet's (`codec`, `profile`, `dynamicRange`, …). */
  [option: string]: Json | undefined;
}
/** One export: an extension's, an agent's or the person's own. */
export interface ExportJob {
  id: string;
  /** `queued`: in line behind the ones before it. */
  status: "queued" | "running" | "cancelling" | "done" | "failed" | "cancelled";
  name?: string;
  format?: string;
  /** The extension's name, "Agent" or "Person". */
  by?: string;
  progress?: {
    frames: number;
    totalFrames: number;
    /** 0 to 1. */
    fraction: number;
    secondsRemaining?: number;
  };
  /** The file (or an image sequence's folder), once done. */
  path?: string;
  /** Why it failed. */
  error?: string;
  /** What the person should know about the file. */
  notes?: string[];
  bytes?: number;
  seconds?: number;
  [fact: string]: Json | undefined;
}
/** Render anything the project holds to files, with the engine that draws the
 * viewer. The ones extensions and agents start run one after another. */
export interface Exports {
  /** Starts one (or lines it up) and answers at once. The project is taken as
   * it is now: later edits don't change the file. */
  start(options?: ExportOptions): Promise<ExportJob>;
  /** Starts one and answers with the finished file; throws when it fails or
   * is cancelled. */
  run(
    options?: ExportOptions,
    onProgress?: (job: ExportJob) => unknown,
  ): Promise<ExportJob>;
  /** Every export of this project since Powermove opened, oldest first. */
  list(): Promise<ExportJob[]>;
  status(id: string): Promise<ExportJob>;
  /** Answers when it has ended, however it ended. */
  wait(id: string): Promise<ExportJob>;
  cancel(id: string): Promise<ExportJob>;
  /** Hears every export start, move on and end. Returns a disposer. */
  on(handler: (job: ExportJob) => unknown): () => void;
}

/** Messages between extensions, by channel: what one sends, every
 * extension listening on that channel gets, at once. */
export interface Messages {
  send(channel: string, data?: Json): Promise<unknown>;
  /** `from` is the sending panel's id. Returns a disposer. */
  on(
    channel: string,
    handler: (data: Json, from: string) => unknown,
  ): () => void;
}

/** The editor's viewer. */
export interface Viewer {
  /** Show the frame at `time` (composition seconds) without moving the
   * playhead, as a timeline's skimmer does; `null` lets go (the viewer shows
   * the playhead's frame again). Space plays from the skimmer while it is on. */
  skim(time: number | null): Promise<unknown>;
  /** The person's View ▸ Skimming and Audio Skimming choices, the ones the
   * menu checks and the skimmer follows (`events.on("skimming")` hears them
   * change). */
  skimming(): Promise<{ skimming: boolean; audioSkimming: boolean }>;
  /** Turns them on or off, as the menu does: one saved choice, the menu's
   * checkmarks follow. A skim while skimming is off shows nothing. */
  setSkimming(state: {
    skimming?: boolean;
    audioSkimming?: boolean;
  }): Promise<unknown>;
}

export interface Commands {
  register(
    command: { id: string; title: string; key?: string },
    run: (args: Json[]) => unknown,
  ): () => void;
}

export interface Hot {
  data: Record<string, Json>;
  dispose(callback: (data: Record<string, Json>) => void): void;
}

export interface Mounted {
  root: SurfaceRoot;
  dispose(): Promise<void> | void;
  settle?(): Promise<unknown>;
  /** What one host publication brings shows in one commit, once `settle` is
   * done. Only for a panel whose `settle` never waits on a person. */
  whole?: boolean;
  show?(target?: string): Promise<unknown>;
  publish?(): void;
  refresh?(): Promise<unknown>;
  act?(intent: Json): Promise<unknown>;
}

export type Mount = (env: BuiltinEnv) => Promise<Mounted>;
