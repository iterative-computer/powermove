import type { Json } from "../../src/protocol";
import type { Option } from "../../src/components";

export const sections = [
  "account",
  "workspaces",
  "general",
  "playback",
  "project",
  "media",
  "shortcuts",
  "storage",
  "providers",
  "agents",
  "transcription",
  "interface",
  "extensions",
  "privacy",
  "about",
] as const;
export type Section = (typeof sections)[number];
export const sectionCopy: Record<
  Section,
  { title: string; description: string; symbol: string }
> = {
  project: { title: "Project", description: "", symbol: "doc.richtext" },
  general: {
    title: "General",
    description: "How Powermove looks and works on this Mac.",
    symbol: "gearshape",
  },
  playback: { title: "Playback", description: "", symbol: "play" },
  shortcuts: {
    title: "Shortcuts",
    description: "Customize keyboard shortcuts and check for conflicts.",
    symbol: "keyboard",
  },
  media: {
    title: "Media",
    description:
      "Proxies, optimized media, and where Powermove keeps them on this Mac.",
    symbol: "film.stack",
  },
  storage: {
    title: "Storage",
    description:
      "What Powermove and the app you used before keep on this Mac, and what you can remove.",
    symbol: "internaldrive",
  },
  account: {
    title: "Account",
    description: "",
    symbol: "person.crop.circle",
  },
  workspaces: {
    title: "Workspaces",
    description: "Who shares your projects, and what they can do.",
    symbol: "person.2",
  },
  providers: {
    title: "Providers",
    description:
      "Accounts and API keys for Powermove’s built-in Agent. Keys stay in your Keychain.",
    symbol: "key",
  },
  agents: {
    title: "MCP",
    description:
      "Permissions for Powermove’s Agent, and MCP connections for external agent apps.",
    symbol: "sparkles",
  },
  privacy: {
    title: "Privacy",
    description: "What Powermove shares to get better.",
    symbol: "hand.raised",
  },
  about: { title: "About", description: "", symbol: "info.circle" },
  transcription: {
    title: "Transcription",
    description:
      "Turn speech into text for captions and your agent, on this Mac.",
    symbol: "waveform.and.mic",
  },
  interface: {
    title: "Interface",
    description: "Manage interface tweaks, themes, and built-in replacements.",
    symbol: "macwindow",
  },
  extensions: {
    title: "Panels & Effects",
    description: "Manage installed panels, effects, and other extensions.",
    symbol: "puzzlepiece.extension",
  },
};
export type Control =
  | "text"
  | "number"
  | "choice"
  | "switch"
  | "secure"
  | "colour"
  | "action"
  | "status";
export interface Row {
  id: string;
  section: Section;
  group: string;
  label: string;
  detail?: string;
  /** The detail is the row's state (a session that ended), always in view. */
  reading?: boolean;
  /** The label is a name somebody gave: a long one wraps to a second line. */
  wraps?: boolean;
  control: Control;
  value?: Json;
  options?: Option[];
  unit?: string;
  min?: number;
  max?: number;
  /** Decimal places a number shows (a duration: two, as every field shows one). */
  precision?: number;
  disabled?: boolean;
  busy?: boolean;
  error?: string;
  action?: string;
  actionLabel?: string;
  /** A second button before the action (Open Sign-In Page beside Cancel). */
  secondaryAction?: string;
  secondaryActionLabel?: string;
  /** Somebody's picture before the label, as the host draws it. */
  avatar?: string;
  /** A third, before those (Enter Code…, for a page that shows a code). */
  codeAction?: string;
  codeActionLabel?: string;
  /** A download under way beside its action (a runtime's first download):
   *  0–1, or null while the total is unknown or it verifies and installs. */
  progress?: number | null;
  profileKey?: string;
  // Native Bindings leases are supplied by the host, never invented by a panel.
  binding?: string;
  /** This month's credits as a meter (Settings › Workspaces). */
  meter?: { used: number; included: number };
  /** Credits spent each day of the period so far: [day, credits]. */
  days?: [string, number][];
  /** The period's length in days (the chart's slots). */
  slots?: number;
}
const choices = (values: (string | [Json, string])[]): Option[] =>
  values.map((v) =>
    typeof v === "string" ? { v, label: v } : { v: v[0], label: v[1] },
  );
/** Settings › General's rows. `updates`: this app updates itself (a release
 *  with Sparkle; never Powermove Preview or a development build). */
export function generalRows(multiWindow: boolean, updates = false): Row[] {
  return [
    {
      id: "appearance",
      section: "general",
      group: "Appearance",
      label: "Appearance",
      control: "choice",
      value: "system",
      profileKey: "themeMode",
      options: choices([
        ["system", "Match System"],
        ["light", "Light"],
        ["dark", "Dark"],
      ]),
      detail: "Follow your system setting, or pick a light or dark theme.",
    },
    {
      id: "preview-memory",
      section: "general",
      group: "Playback",
      label: "Preview Memory Limit",
      control: "choice",
      value: 256,
      profileKey: "previewMemoryMiB",
      options: choices([
        [0, "Off"],
        [128, "128 MB"],
        [256, "256 MB"],
        [512, "512 MB"],
        [1024, "1 GB"],
        [2048, "2 GB"],
      ]),
      detail: "Frames kept in memory so replays are instant.",
    },
    {
      id: "cloud-media",
      section: "media",
      group: "Import",
      label: "Automatically Download Cloud Media",
      control: "switch",
      value: false,
      profileKey: "autoDownloadCloudMedia",
      detail: "Download offloaded files when opening a project.",
    },
    {
      id: "share-usage-data",
      section: "privacy",
      group: "Usage Data",
      label: "Share Anonymous Usage and Crash Reports",
      control: "switch",
      value: true,
      profileKey: "shareUsageData",
      detail:
        "Which commands and panels you use, crashes, hangs and speed. Never your projects, files, names or prompts.",
    },
    {
      id: "what-we-collect",
      section: "privacy",
      group: "Usage Data",
      label: "What We Collect",
      control: "action",
      action: "privacy.what-we-collect",
      actionLabel: "Read More",
      detail: "Every event and property Powermove sends, in one list.",
    },
    {
      id: "open-projects-in",
      section: "general",
      group: "Windows",
      label: "Open Projects In",
      control: "choice",
      value: "windows",
      profileKey: "openProjectsIn",
      options: choices([
        ["tabs", "Tabs"],
        ["windows", "Separate Windows"],
      ]),
      detail:
        "Tabs keeps your projects in one window, side by side in the toolbar. Separate Windows gives each project a window of its own.",
    },
    ...(multiWindow
      ? [
          {
            id: "restore-windows",
            section: "general" as const,
            group: "Windows",
            label: "Reopen Last Project on Launch",
            control: "switch" as const,
            value: true,
            profileKey: "restoreWindows",
            detail: "Open only the project you were last working on.",
          },
        ]
      : []),
    ...(updates
      ? [
          {
            id: "auto-update",
            section: "general" as const,
            group: "Updates",
            label: "Download Updates Automatically",
            control: "switch" as const,
            value: true,
            profileKey: "autoDownloadUpdates",
            detail:
              "New versions of Powermove, Claude Code and Codex download in the background. Powermove’s own install when you quit.",
          },
        ]
      : []),
  ];
}

/** Neutral disabled rows until a typed project/service adapter publishes values. */
export function projectRows(): Row[] {
  const row = (
    id: string,
    group: string,
    label: string,
    control: Control,
    detail?: string,
  ): Row => ({
    id: `project.${id}`,
    section: "project",
    group,
    label,
    control,
    detail,
    disabled: true,
  });
  return [
    row(
      "name",
      "Project",
      "Name",
      "text",
      "Shown in the title bar and used for exported file names.",
    ),
    {
      ...row(
        "size",
        "Composition",
        "Size",
        "choice",
        "Pick a common size, or set your own pixel dimensions.",
      ),
      // Shipped RESOLUTION_PRESETS order (v1.2.0 project-settings.ts), then Custom….
      options: choices([
        "4K UHD · 3840×2160",
        "HD 1080p · 1920×1080",
        "HD 720p · 1280×720",
        "Vertical HD · 1080×1920",
        "Portrait 4:5 · 1080×1350",
        "Square · 1080×1080",
        "Custom…",
      ]),
    },
    { ...row("width", "Composition", "Width", "number"), unit: "px" },
    { ...row("height", "Composition", "Height", "number"), unit: "px" },
    {
      ...row(
        "fps",
        "Composition",
        "Frame Rate",
        "number",
        "Frames rendered per second of the composition — any rate from 1 to 240.",
      ),
      min: 1,
      max: 240,
      unit: "fps",
    },
    {
      ...row("duration", "Composition", "Duration", "number"),
      unit: "s",
      precision: 2,
    },
    row(
      "background",
      "Composition",
      "Background",
      "colour",
      "Colour shown behind every layer of the composition.",
    ),
    {
      ...row(
        "colorDepth",
        "Composition",
        "Color Depth",
        "choice",
        "Precision per color channel. Applies to every composition in this project.",
      ),
      options: choices(["8-bit", "16-bit", "32-bit float"]),
    },
    row(
      "format",
      "Export defaults",
      "Format",
      "choice",
      "Container and codec of the exported file.",
    ),
    row(
      "resolution",
      "Export defaults",
      "Resolution",
      "choice",
      "Rendered size relative to the composition, or any pixel size.",
    ),
    row(
      "export-fps",
      "Export defaults",
      "Frame Rate",
      "choice",
      "Frames written per second of exported video.",
    ),
    row(
      "range",
      "Export defaults",
      "Range",
      "choice",
      "Export the work area or the whole composition.",
    ),
    row(
      "quality",
      "Export defaults",
      "Quality",
      "choice",
      "Video bitrate used for video exports.",
    ),
    row(
      "motion-blur",
      "Export defaults",
      "Motion Blur",
      "switch",
      "Render motion blur for moving layers.",
    ),
    row(
      "audio",
      "Export defaults",
      "Include Audio",
      "switch",
      "Mix composition audio into the video.",
    ),
    row(
      "alpha",
      "Export defaults",
      "Transparent Background",
      "switch",
      "Keep the background see-through, with straight alpha.",
    ),
  ];
}
export function accountRows(): Row[] {
  const row = (
    id: string,
    group: string,
    label: string,
    control: Control,
    detail?: string,
  ): Row => ({
    id: `account.${id}`,
    section: "agents",
    group,
    label,
    control,
    detail,
    disabled: true,
  });
  return [
    {
      ...row(
        "sign-in",
        "Powermove Account",
        "Powermove Account",
        "action",
        "Remember installs and publish to the Store.",
      ),
      section: "account",
      action: "account.sign-in",
      actionLabel: "Sign In…",
    },
    {
      ...row(
        "remember",
        "Powermove Account",
        "Remember Installs on This Account",
        "switch",
      ),
      section: "account",
    },
    // No status until the subscription service publishes one: a default
    // "Restart needed" would claim a state nobody observed (design review).
    ...["Aerolite", "ChatGPT", "Claude"].map((name) =>
      row(name.toLowerCase(), "Subscriptions", name, "status"),
    ),
    {
      ...row("provider", "API or Local Model", "Connection Type", "choice"),
      options: choices([
        "OpenAI API",
        "Ollama",
        "LM Studio",
        "Other compatible provider",
      ]),
    },
    row(
      "url",
      "API or Local Model",
      "API Base URL",
      "text",
      "Base URL of the API, ending in /v1.",
    ),
    row(
      "key",
      "API or Local Model",
      "API Key",
      "secure",
      "Key saved securely. Leave blank to keep it.",
    ),
    row(
      "model",
      "API or Local Model",
      "Model Name",
      "text",
      "The exact model name your provider expects.",
    ),
    row(
      "vision",
      "API or Local Model",
      "This Model Supports Images",
      "switch",
      "The model can read pictures you attach to a message.",
    ),
    {
      ...row(
        "status",
        "API or Local Model",
        "Status",
        "action",
        "Restart Powermove to enable API and local connections.",
      ),
      action: "provider.test",
      actionLabel: "Test and Connect",
    },
  ];
}
// What an extension is, in the order the list shows them (v1.3.2's groups).
export const extensionTypes = [
  "All Types",
  "Built-in Forks",
  "Panels",
  "Effects",
  "Appearance",
  "Layer Types",
  "Media",
  "Editor Tools",
  "Other",
] as const;
export type ExtensionType = (typeof extensionTypes)[number];
