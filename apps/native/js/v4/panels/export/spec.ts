/** Exact copy/field contract: design/panels/export-sheet.md §§1–3,8. */
export type Kind = "video" | "images" | "project";
export type Format = "prores" | "mp4" | "webm" | "png" | "still" | "json";
export const kinds = [
  { id: "video", label: "Video" },
  { id: "images", label: "Images" },
  { id: "project", label: "Project" },
];
export const formats: { v: Format; label: string }[] = [
  { v: "mp4", label: "MP4 · H.264" },
  { v: "prores", label: "QuickTime · ProRes" },
  { v: "webm", label: "WebM · VP9" },
  { v: "png", label: "PNG Sequence" },
  { v: "still", label: "Still Frame (PNG)" },
  { v: "json", label: "Project File (.pmv)" },
];
export const kindOf = (format: Format): Kind =>
  format === "json"
    ? "project"
    : format === "png" || format === "still"
      ? "images"
      : "video";
export type Profile = "422proxy" | "422lt" | "422" | "422hq" | "4444" | "4444xq";
export type Codec = "h264" | "hevc";
export const profiles: { v: Profile; label: string }[] = [
  { v: "422proxy", label: "ProRes 422 Proxy" },
  { v: "422lt", label: "ProRes 422 LT" },
  { v: "422", label: "ProRes 422" },
  { v: "422hq", label: "ProRes 422 HQ" },
  { v: "4444", label: "ProRes 4444" },
  { v: "4444xq", label: "ProRes 4444 XQ" },
];
export const codecs: Codec[] = ["h264", "hevc"];
/** An MP4's two codecs are two choices of the Format row, which is all most
 * people need to know of them. */
export const hevc = { v: "hevc", label: "MP4 · HEVC" };
/** What everyone has before they save presets of their own. Size, rate and
 * range stay as they are. */
export const builtIns = [
  {
    id: "builtin.share",
    name: "Share (H.264)",
    set: { format: "mp4", codec: "h264", quality: "high", dynamicRange: "sdr" },
  },
  {
    id: "builtin.small",
    name: "Small File (HEVC)",
    set: { format: "mp4", codec: "hevc", quality: "social" },
  },
  {
    id: "builtin.edit",
    name: "Edit and Grade (ProRes 422 HQ)",
    set: { format: "prores", profile: "422hq" },
  },
  {
    id: "builtin.transparent",
    name: "Transparent (ProRes 4444)",
    set: { format: "prores", profile: "4444", alpha: true },
  },
] as const;
export const depths = [
  { v: 8, label: "8-bit" },
  { v: 16, label: "16-bit" },
];
export type ColorTag = "rec709QuickTime" | "rec709";
export type AudioCoding = "pcm24" | "pcm16" | "pcmFloat";
/** The label an SDR video carries; the picture is the same codes either way. */
export const colorTags: { v: ColorTag; label: string }[] = [
  { v: "rec709QuickTime", label: "Rec.709 (QuickTime and Safari)" },
  { v: "rec709", label: "Rec.709" },
];
export const audioCodings: { v: AudioCoding; label: string }[] = [
  { v: "pcm24", label: "24-bit PCM" },
  { v: "pcm16", label: "16-bit PCM" },
  { v: "pcmFloat", label: "32-bit float PCM" },
];
/** Settings saved before these fields existed mean today's output. */
export const fieldDefaults = {
  profile: "4444",
  codec: "h264",
  depth: 8,
  colorTag: "rec709QuickTime",
  timecode: "",
  audioCoding: "pcm24",
} as const;
export type Field =
  | "profile"
  | "codec"
  | "depth"
  | "scale"
  | "fps"
  | "range"
  | "quality"
  | "mblur"
  | "audio"
  | "alpha"
  | "useProxies"
  | "colorTag"
  | "timecode"
  | "audioCoding";
export const fields: Record<Format, readonly Field[]> = {
  prores: [
    "profile",
    "scale",
    "fps",
    "range",
    "colorTag",
    "timecode",
    "mblur",
    "audio",
    "audioCoding",
    "alpha",
    "useProxies",
  ],
  mp4: [
    "codec",
    "scale",
    "fps",
    "range",
    "quality",
    "colorTag",
    "mblur",
    "audio",
    "useProxies",
  ],
  webm: ["scale", "fps", "range", "quality", "mblur", "audio", "useProxies"],
  png: ["depth", "scale", "fps", "range", "mblur", "alpha", "useProxies"],
  still: ["depth", "scale", "mblur", "alpha"],
  json: [],
};
/** Whether the sheet shows `field`: ProRes 422 has no alpha channel. */
export const shows = (
  o: { format: Format; profile?: string },
  field: Field,
) =>
  fields[o.format].includes(field) &&
  !(field === "alpha" && o.format === "prores" && !o.profile?.startsWith("4444"));
export const actions: Record<Format, string> = {
  prores: "Export Video",
  mp4: "Export Video",
  webm: "Export Video",
  png: "Export Frames",
  still: "Export Frame",
  json: "Save Project File",
};
export const extensions: Record<Format, string> = {
  prores: "mov",
  mp4: "mp4",
  webm: "webm",
  png: "png",
  still: "png",
  json: "pmv",
};
export const rates = [
  { v: 24000 / 1001, label: "23.976 fps" },
  { v: 24, label: "24 fps" },
  { v: 25, label: "25 fps" },
  { v: 30000 / 1001, label: "29.97 fps" },
  { v: 30, label: "30 fps" },
  { v: 50, label: "50 fps" },
  { v: 60000 / 1001, label: "59.94 fps" },
  { v: 60, label: "60 fps" },
];
/** The listed rate a stored rate is: a project keeps 29.97 as that float,
 * and the engine exports any rate within 0.02 % of a listed one as it. */
export function listedRate(fps: number): number {
  return rates.find((r) => Math.abs(fps - r.v) <= 0.0002 * r.v)?.v ?? fps;
}
/** The Frame Rate choices for an export at `fps`: the list, led by the
 * export's own rate when it is none of them (a 12 fps composition). */
export function rateOptions(fps: number) {
  const own = listedRate(fps);
  return rates.some((r) => r.v === own)
    ? rates
    : [{ v: own, label: `${+own.toFixed(3)} fps` }, ...rates];
}
export const dynamicRanges = [
  { v: "sdr", label: "SDR" },
  { v: "pq", label: "HDR · PQ" },
  { v: "hlg", label: "HDR · HLG" },
];
export const qualities = [
  { v: "draft", label: "Draft · 4 Mbps" },
  { v: "social", label: "Social · 8 Mbps" },
  { v: "high", label: "High · 16 Mbps" },
  { v: "max", label: "Max · 40 Mbps" },
];
/** Per-export 3D quality; the first row is the composition's own preset. */
export const studioQualities = (saved: string) => [
  { v: "composition", label: `Composition · ${saved}` },
  { v: "draft", label: "Draft", detail: "Check motion and timing" },
  { v: "preview", label: "Preview", detail: "A quicker look for review" },
  { v: "final", label: "Final", detail: "Clean frames for delivery" },
];
/** Export settings saved while Production existed mean Final now. */
export const currentStudioQuality = (saved: string) =>
  saved === "production" ? "final" : saved;
/** What each 3D quality promises (owner decision 2026-11-11): the row's
 * second line names the chosen one's speed and look in plain words. */
export const studioPromises: Record<string, string> = {
  draft:
    "A quick check of motion and timing, about 1 s a frame. It can look soft.",
  preview: "A quicker, cleaner look for review. Not for delivery.",
  final: "The finished picture, for delivery.",
  custom: "The composition's own sampling settings.",
};
/** Added to the Quality row when this build has no Open Image Denoise. */
export const guidedDenoiseNote =
  "This build has no Open Image Denoise, so the built-in filter cleans the frames.";
/** The Render Time row's second line, by where the estimate comes from. */
export const estimateNotes = {
  measured: "Measured on this Mac for this scene and size.",
  measuring: "Measuring on this Mac…",
  guess: "A rough guess until this scene is measured.",
} as const;
export const sidecars = [
  { v: "none", label: "None" },
  { v: "srt", label: "SubRip (.srt)" },
  { v: "vtt", label: "WebVTT (.vtt)" },
];
/** The name the sheet gives the HLG HEVC metadata macOS adds: factual
 * wording only, no mark or logo, in one place so it can change. */
export const dolbyVisionLabel = "Dolby Vision 8.4";
export const rows = {
  dolbyVision: [
    dolbyVisionLabel,
    "Metadata macOS adds to HLG HEVC for displays that use it. Players without it show the HLG picture.",
  ],
  dynamicRange: [
    "Dynamic Range",
    "HDR keeps the project's light. SDR tone maps it to SDR white.",
  ],
  format: ["Format", "HEVC is 10-bit and smaller than H.264 at the same quality."],
  profile: [
    "Profile",
    "422 HQ for editing and delivery, 4444 to keep transparency.",
  ],
  depth: ["Depth", "16-bit keeps smooth gradients for grading and compositing."],
  scale: [
    "Resolution",
    "Rendered size relative to the composition, or any pixel size.",
  ],
  size: ["Size", "Exact pixel size to render; keeps the composition aspect."],
  fps: ["Frame Rate", "Frames written per second of exported video."],
  range: ["Range", "Export the work area or the whole composition."],
  quality: ["Quality", "Video bitrate used for video exports."],
  mblur: ["Motion Blur", "Render motion blur for moving layers."],
  studioQuality: [
    "3D Quality",
    "Cleaner 3D takes longer per frame.",
  ],
  studioTime: ["Render Time", "Measured on this Mac for this scene and size."],
  studioReducedSize: [
    "Render at 75% Size",
    "Faster, slightly softer. Full size is always the default.",
  ],
  useProxies: [
    "Use Proxies (Draft)",
    "Read proxy media where it exists, for a quick draft. Otherwise exports always read originals.",
  ],
  colorTag: [
    "Color Tag",
    "How the file labels its color. The picture is the same either way.",
  ],
  timecode: [
    "Start Timecode",
    "Timecode of the first frame, as HH:MM:SS:FF, or ;FF for drop-frame. Leave empty to use the composition's time.",
  ],
  audio: ["Include Audio", "Mix composition audio into the video."],
  audioCoding: ["Audio Format", "Sample format of the audio track."],
  alpha: [
    "Transparent Background",
    "Keep the background see-through, with straight alpha.",
  ],
  captionsBurn: ["Burn In Captions", "Draw captions into the picture."],
  captionsSidecar: [
    "Caption File",
    "Also write a subtitle file beside the video.",
  ],
  preset: ["Preset", "Settings to start from."],
  presetSave: [
    "Preset Name",
    "Name these settings to use them in any project.",
  ],
} as const;
export const sizeError = "Enter a size from 16 to 8192 px.";
/** With the Rec.709 label chosen for an SDR ProRes or MP4. */
export const colorNoteRec709 =
  "Color: Rec.709. The file is tagged BT.709 primaries and BT.709 transfer. Transparent output uses straight alpha.";
export const colorNote =
  "Color: sRGB. ProRes uses tagged BT.709 primaries and sRGB transfer. Transparent output uses straight alpha.";
