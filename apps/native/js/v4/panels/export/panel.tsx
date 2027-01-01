import type { ComponentChildren } from "preact";
import { useLayoutEffect, useReducer, useState } from "preact/hooks";
import type { SurfaceEvent } from "../../src";
import * as UI from "../../src/components";
import { RenderQueue } from "./queue";
import { ExportModel, progress, type Options } from "./model";
import {
  audioCodings,
  codecs,
  colorNote,
  colorNoteRec709,
  colorTags,
  depths,
  descriptions,
  fieldDefaults,
  formats,
  kinds,
  kindOf,
  profiles,
  dynamicRanges,
  qualities,
  studioRenders,
  listedRate,
  rateOptions,
  rows,
  shows,
  sidecars,
  guidedDenoiseNote,
  estimateNotes,
  extensions,
} from "./spec";
const { token } = UI;
const text = {
  color: token("colors.text"),
  fontSize: token("typography.export_label"),
};
/** Leading content and trailing controls on one line (design review 2026-11-01). */
const line = {
  display: "flex",
  flexDirection: "row",
  alignItems: "center",
  justifyContent: "space-between",
} as const;
const cluster = {
  display: "flex",
  flexDirection: "row",
  alignItems: "center",
  gap: token("metrics.gap"),
} as const;
const stack = { display: "flex", flexDirection: "column" } as const;

// The rows' own inset completes the alignment with the disclosure label.
const extensionDetails = {
  marginLeft: token("metrics.hit"),
  paddingLeft: token("metrics.gap"),
} as const;
function SymbolIcon({ name }: { name: string }) {
  return (
    <div
      attr={{ symbol: name }}
      style={{
        color: token("colors.secondary"),
        width: token("metrics.symbol_panel"),
        height: token("metrics.symbol_panel"),
        symbolSize: token("metrics.symbol_panel"),
      }}
    />
  );
}
const actions = { ...cluster, flexShrink: 0 } as const;
const detail = {
  color: token("colors.muted"),
  fontSize: token("typography.title"),
};

/** Use the approved kit's sheet form controls without changing the v4 API. */
function FormRow(props: {
  name: keyof typeof rows;
  help?: string;
  children: ComponentChildren;
}) {
  const [label, help] = rows[props.name];
  return (
    <UI.FormRow
      label={props.name === "preset" ? "Preset" : label}
      title={props.help ?? help}
      id={`export.row.${props.name}`}
      control={props.children}
      style={{
        minHeight: token("metrics.export_row"),
        paddingLeft: null,
        paddingRight: null,
        paddingTop: null,
        paddingBottom: null,
      }}
    />
  );
}
function Group(props: { label: string; children: ComponentChildren }) {
  return (
    <div
      role="group"
      label={props.label}
      style={{ ...stack, gap: token("space.md") }}
    >
      {props.children}
    </div>
  );
}
function Hairline() {
  return (
    <div
      style={{
        height: token("metrics.border"),
        flexShrink: 0,
        background: token("colors.separator"),
      }}
    />
  );
}
/** Native NSButton role metadata is owned by the approved kit. */
function Action(props: {
  label: string;
  id: string;
  disabled?: boolean;
  primary?: boolean;
  onClick: () => void;
}) {
  const { primary, ...rest } = props;

  if (primary)
    return (
      <button
        {...rest}
        metadata={{ pmKit: { buttonRole: "default" } }}
        style={{
          ...cluster,
          justifyContent: "center",
          height: token("metrics.export_action"),
          paddingLeft: token("metrics.sheet_inset"),
          paddingRight: token("metrics.sheet_inset"),
          borderRadius: token("metrics.export_radius"),
          background: token(
            props.disabled
              ? "colors.muted"
              : props.id === "export.done"
                ? "colors.export_success"
                : "colors.export_action",
          ),
          minWidth: token("metrics.hit"),
          minHeight: token("metrics.hit"),
        }}
      >
        <text
          style={{
            fontSize: token("typography.export_label"),
            fontWeight: token("typography.display_weight"),
            color: token("colors.export_ink"),
          }}
        >
          {props.label}
        </text>
      </button>
    );
  return (
    <UI.PushButton
      {...rest}
      role="normal"
      style={{ height: token("metrics.export_action") }}
    />
  );
}
export interface ExportSheetProps {
  model: ExportModel;
  anchor: number;
}
/** "Work area" names what it exports: the whole composition when the work
 * area was never narrowed (it starts as the whole length), else its span. */
export function workAreaLabel(p: {
  hasWorkArea: boolean;
  workArea?: [number, number] | null;
  duration?: number;
}) {
  if (!p.hasWorkArea) return "Work area · not set";
  const [a, b] = p.workArea ?? [];
  if (a === undefined || b === undefined || p.duration === undefined)
    return "Work area";
  if (a <= 1e-6 && b >= p.duration - 1e-6)
    return "Work area · whole composition";
  const s = (t: number) => `${Number(t.toFixed(2))}`;
  return `Work area · ${s(a)}–${s(b)} s`;
}

export function ExportSheet({ model, anchor }: ExportSheetProps) {
  const [, update] = useReducer((n) => n + 1, 0);
  const [advanced, setAdvanced] = useState(false);
  const [saving, setSaving] = useState(false);
  const [extensionsExpanded, setExtensionsExpanded] = useState(false);
  useLayoutEffect(() => model.subscribe(() => update(null)), [model]);
  useLayoutEffect(() => {
    if (!model.open) {
      setAdvanced(false);
      setSaving(false);
      setExtensionsExpanded(false);
    }
  }, [model.open]);
  const s = model.state;
  const p = s.project;
  if (!p || !model.open || s.run.phase === "cancelled") return null;
  const o = model.options;
  const busy = model.locked;
  const projectExtensions = s.extensions ?? [];
  const included = projectExtensions.filter(
    (entry) => entry.status === "included",
  );
  const omitted = projectExtensions.filter(
    (entry) => entry.status !== "included",
  );
  const checked = o.includeExtensions !== false;
  const extensionSummary = `${checked ? "Includes" : "Can include"} ${included.length} ${included.length === 1 ? "extension" : "extensions"} needed to render`;
  const sizeLabel = (bytes: number) =>
    bytes >= 1024 * 1024
      ? `${(bytes / (1024 * 1024)).toFixed(1)} MB`
      : `${Math.max(1, Math.ceil(bytes / 1024))} KB`;
  const watch = (job: Promise<unknown>) => {
    void job.catch((error) => {
      // A command that failed is said (an ambiguous host acknowledgement
      // fences every later one, Cancel included).
      console.error(
        `export: ${error instanceof Error ? error.message : String(error)}`,
      );
      update(null);
    });
  };
  const edit = <K extends keyof Options>(key: K, value: Options[K]) => {
    model.set(key, value);
    watch(model.refreshPlan());
  };
  const help = (key: keyof typeof rows) =>
    key === "audio" && !p.hasAudio
      ? "No audio layers in this project."
      : key === "captionsSidecar" && p.captionLayers > 1
        ? "Also write one subtitle file per captions layer beside the video."
        : key === "studioTime"
          ? estimateNotes[p.studio?.state ?? "guess"] +
            (p.studio?.denoiser === "guided" ? ` ${guidedDenoiseNote}` : "")
          : rows[key][1];
  const select = (
    key: keyof Options,
    options: UI.Option[],
    row: keyof typeof rows = key as keyof typeof rows,
  ) => (
    <FormRow name={row} help={help(row)}>
      <UI.PopUpButton
        id={`export.${key}`}
        label={rows[row][0]}
        title={help(row)}
        metadata={
          key === "format"
            ? {
                export: {
                  optionSubtitles: Object.fromEntries(
                    formats
                      .filter((f) => !s.capabilities[f.v].available)
                      .map((f) => [f.v, s.capabilities[f.v].reason ?? ""]),
                  ),
                },
              }
            : undefined
        }
        binding={s.bindings[key]}
        value={
          key === "dynamicRange"
            ? (o[key] ?? "sdr")
            : key === "studioRender"
              ? (o[key] ?? "fast")
              : key === "colorTag" || key === "audioCoding"
                ? (o[key] ?? fieldDefaults[key])
                : key === "fps"
                  ? listedRate(o.fps)
                  : (o[key] ?? null)
        }
        options={options}
        disabled={busy}
        onChange={(e) => edit(key, e.value as Options[typeof key])}
      />
    </FormRow>
  );
  const toggle = (
    key:
      | "mblur"
      | "audio"
      | "alpha"
      | "captionsBurn"
      | "useProxies"
      | "studioReducedSize"
      | "dolbyVision",
  ) => (
    <FormRow name={key} help={help(key)}>
      <UI.Switch
        id={`export.${key}`}
        label={rows[key][0]}
        title={help(key)}
        binding={s.bindings[key]}
        value={o[key] ?? key === "dolbyVision"}
        disabled={busy || (key === "audio" && !p.hasAudio)}
        onChange={(e) => edit(key, e.value as boolean)}
      />
    </FormRow>
  );
  const keyboard = (e: SurfaceEvent) => {
    if (model.queueOpen && e.key !== "Escape" && !(e.metaKey && e.key === "."))
      return;
    if (
      e.key === "Escape" ||
      e.key === "Enter" ||
      (e.metaKey && e.key === ".")
    ) {
      e.stopPropagation();
      watch(model.key(e.key!, !!e.metaKey, !!e.shiftKey));
    }
  };
  // Why the chosen format can't export (offline originals, no encoder): said
  // beside the output summary instead of a silently disabled button.
  const blocked =
    s.capabilities[o.format]?.available === false
      ? (s.capabilities[o.format].reason ?? undefined)
      : undefined;
  const summary = model.planningError
    ? `Can’t export with these settings: ${model.planningError}`
    : (blocked ?? p.summary);
  const active = [
    "choosingDestination",
    "preparing",
    "rendering",
    "checking",
    "finishing",
    "cancelling",
  ].includes(s.run.phase);
  const jobs = model.activeQueueJobs;
  // The queue is global across windows. Only a local run owns this sheet.
  const run = s.run;
  const complete = run.phase === "done";
  const failed = run.phase === "failed";
  const currentProgress = active && run.phase !== "choosingDestination";
  const result = currentProgress || complete || failed;
  const status = progress(run);
  const fraction = complete ? 1 : status.value;
  const path = run.path ?? model.destination?.path;
  const parts = path?.split(/[\\/]/);
  const filename = parts?.at(-1) || `${p.name}.${extensions[o.format]}`;
  const folder = parts?.at(-2);
  const preview = run.preview;
  const heading = complete
    ? "Export complete"
    : failed
      ? "Export failed"
      : run.phase === "checking"
        ? "Checking file"
        : run.phase === "cancelling"
          ? "Cancelling…"
          : run.phase === "finishing"
            ? "Finishing…"
            : "Exporting";
  const title = result
    ? heading +
      (run.phase === "rendering" && fraction !== undefined
        ? `  ${Math.round(fraction * 100)}%`
        : "")
    : model.queueOpen
      ? "Queue"
      : "Export";
  const output = run.output;
  const specs =
    run.format === "json"
      ? "Project file"
      : output
        ? `${output.width} × ${output.height}${run.format === "still" ? "" : `  ·  ${Number(output.fps.toFixed(3))} fps`}`
        : run.format?.toUpperCase();
  const message = complete
    ? [
        folder ? `Saved to ${folder}` : "Saved",
        run.bytes ? sizeLabel(run.bytes) : null,
        ...(run.notes ?? []),
      ]
        .filter(Boolean)
        .join("  ·  ")
    : failed
      ? run.message
      : run.phase === "rendering"
        ? [`Frame ${run.frame} of ${run.total}`, run.extra, status.eta]
            .filter(Boolean)
            .join("  ·  ")
        : status.leading;
  const [from, to] =
    o.range === "work" && p.hasWorkArea && p.workArea
      ? p.workArea
      : [0, p.duration ?? 0];
  const duration = p.duration ?? 0;
  // Range is selected in the popup. The ruler represents that selection,
  // not handles for editing the project's work area.
  const hasInterval = shows(o, "range") && duration > 0;
  const summaryLine =
    hasInterval && !model.planningError && !blocked && p.frames != null
      ? summary.replace(/^\d+ frames · [\d.]+ s · /, "")
      : summary;
  const clock = (v: number) => {
    const centiseconds = Math.round(v * 100);
    const seconds = Math.floor(centiseconds / 100);
    const decimal = (centiseconds % 100)
      .toString()
      .padStart(2, "0")
      .replace(/0+$/, "");
    return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}${decimal ? "." + decimal : ""}`;
  };
  const focus = result
    ? complete
      ? "export.done"
      : failed
        ? "export.retry"
        : "export.hide"
    : model.queueOpen
      ? "export.queue.back"
      : advanced
        ? "export.rendering"
        : "export.kind";
  const queueIndicator = active ? (
    <UI.ProgressRow
      id="export.queue.indicator"
      label="Export in progress"
      value={fraction}
      children={[]}
      metadata={
        fraction === undefined ? {} : { pmKit: { queueProgress: "ring" } }
      }
      style={{
        width: token("metrics.symbol_panel"),
        height: token("metrics.symbol_panel"),
      }}
    />
  ) : null;
  return (
    <UI.SheetAnchor
      id="export.sheet"
      label={model.queueOpen && !result ? "Queue" : "Export"}
      anchor={anchor}
      open
      style={{
        ...stack,
        paddingLeft: token("space.xxl"),
        paddingRight: token("space.xxl"),
        background: token("colors.panel"),
        width: token(
          result ? "metrics.export_progress_width" : "metrics.export_width",
        ),
        maxHeight: token(
          result && model.queueOpen
            ? "metrics.export_expanded"
            : "metrics.export_height",
        ),
        overflow: "hidden",
      }}
      metadata={{
        export: {
          width: result
            ? "metrics.export_progress_width"
            : "metrics.export_width",
          inset: "space.xxl",
          dismissOutside: false,
          dismissEscape: true,
          initialFocus: focus,
        },
      }}
      focusRequest={focus}
      onKeyDown={keyboard}
      preventDefault={{
        keydown: model.queueOpen ? ["Escape"] : ["Enter", "Escape"],
      }}
    >
      <div
        id="export.header"
        style={{
          ...line,
          flexShrink: 0,
          height: token(
            result ? "metrics.export_title" : "metrics.export_header",
          ),
        }}
      >
        {result ? <div style={{ width: token("metrics.control") }} /> : null}
        <div style={cluster}>
          {model.queueOpen && !result ? (
            <UI.ToolbarItem
              id="export.queue.back"
              label="Back to export settings"
              title="Back"
              attr={{ symbol: "chevron.left" }}
              onClick={() => model.backToSettings()}
            />
          ) : null}
          <text
            role="heading"
            style={{
              ...text,
              fontSize: token(
                result ? "typography.export_name" : "typography.export_title",
              ),
              fontWeight: token("typography.display_weight"),
            }}
          >
            {title}
          </text>
        </div>
        <UI.ToolbarItem
          id="export.dismiss"
          label="Close export"
          title="Close"
          attr={{ symbol: "xmark" }}
          style={{ width: token("metrics.control") }}
          disabled={
            !!s.destinationChoosing || run.phase === "choosingDestination"
          }
          onClick={() => watch(failed ? model.closeFailure() : model.dismiss())}
        />
      </div>
      {result ? (
        <>
          <div
            id={
              complete
                ? "export.completed"
                : failed
                  ? "export.failure"
                  : "export.current"
            }
            role={currentProgress ? "group" : "status"}
            label={currentProgress ? "Current export" : heading}
            style={{
              ...stack,
              gap: token("space.lg"),
              flexShrink: 1,
              minHeight: 0,
              paddingBottom: token("space.xl"),
            }}
          >
            {preview ||
            (currentProgress && (run.format ?? o.format) !== "json") ? (
              <div
                id="export.preview"
                role="img"
                label="Frame last exported"
                style={{
                  position: "relative",
                  overflow: "hidden",
                  height: token("metrics.export_preview"),
                  minHeight: token("metrics.label_column"),
                  flexShrink: 1,
                  background: token("colors.viewer"),
                  borderRadius: token("metrics.export_radius"),
                  ...stack,
                  alignItems: "center",
                  justifyContent: "center",
                }}
              >
                {preview ? (
                  <img
                    resource={preview}
                    alt=""
                    metadata={{ fit: "contain" }}
                    style={{ position: "absolute", inset: "fill" }}
                  />
                ) : (
                  <div
                    attr={{ symbol: "film" }}
                    style={{
                      color: token("colors.muted"),
                      symbolSize: token("metrics.symbol_action"),
                      width: token("metrics.hit"),
                      height: token("metrics.hit"),
                    }}
                  />
                )}
              </div>
            ) : null}
            <div
              style={{
                ...stack,
                alignItems: "center",
                gap: token("space.sm"),
                paddingTop: token("space.sm"),
              }}
            >
              <text
                id="export.output"
                title={path}
                style={{
                  ...text,
                  fontSize: token("typography.export_name"),
                  fontWeight: token("typography.display_weight"),
                  overflow: "hidden",
                  whiteSpace: "nowrap",
                  textOverflow: "ellipsis",
                }}
              >
                {filename}
              </text>
              <div style={cluster}>
                {folder ? <SymbolIcon name="folder" /> : null}
                <text style={detail}>
                  {[folder, specs].filter(Boolean).join("  ·  ")}
                </text>
              </div>
            </div>
            {!failed ? (
              <UI.ProgressRow
                id="export.progress"
                label="Export progress"
                value={fraction}
                children={[]}
                style={{ height: token("space.md") }}
                metadata={{
                  export: {
                    complete,
                    valueDescription: complete
                      ? "Export complete"
                      : (status.ax ?? status.leading),
                  },
                }}
              />
            ) : null}
            <div style={{ ...stack, alignItems: "center" }}>
              <text
                style={{
                  ...text,
                  color: token(failed ? "colors.warning" : "colors.secondary"),
                }}
              >
                {message}
              </text>
            </div>
          </div>
          {model.queueOpen ? (
            <scroll
              id="export.queue.rows"
              label="Render queue and history"
              style={{
                ...stack,
                minHeight: token("metrics.export_header"),
                maxHeight: token("metrics.export_queue"),
                overflow: "hidden",
              }}
            >
              <RenderQueue model={model} watch={watch} />
            </scroll>
          ) : null}
        </>
      ) : model.queueOpen ? (
        <scroll
          id="export.queue.rows"
          label="Render queue and history"
          style={{
            ...stack,
            flexShrink: 1,
            minHeight: token("metrics.row"),
            maxHeight: token("metrics.sheet_body_max"),
            overflow: "hidden",
          }}
        >
          <RenderQueue model={model} watch={watch} />
        </scroll>
      ) : (
        <div
          style={{
            ...cluster,
            alignItems: "start",
            gap: token("space.section"),
            height: token("metrics.export_body"),
          }}
        >
          <scroll
            id="export.delivery"
            label="Output file and range"
            style={{
              ...stack,
              width: token("metrics.export_delivery"),
              gap: token("space.xl"),
              maxHeight: token("metrics.export_body"),
              overflow: "hidden",
            }}
          >
            <div
              id="export.row.destination"
              role="group"
              label="Destination"
              style={{
                ...cluster,
                height: token("metrics.export_title"),
                gap: token("space.lg"),
              }}
            >
              <div
                style={{
                  ...cluster,
                  justifyContent: "center",
                  width: token("metrics.form_row"),
                  height: token("metrics.export_job_row"),
                  borderRadius: token("metrics.export_radius"),
                  background: token("colors.timeline_selected"),
                }}
              >
                <div
                  attr={{
                    symbol:
                      model.kind === "project"
                        ? "shippingbox"
                        : model.kind === "images"
                          ? "photo.stack"
                          : "document.badge.play",
                  }}
                  style={{
                    color: token("colors.export_action"),
                    symbolSize: token("metrics.symbol_action"),
                    width: token("metrics.hit"),
                    height: token("metrics.hit"),
                  }}
                />
              </div>
              <div
                style={{
                  ...stack,
                  flexGrow: 1,
                  minWidth: 0,
                  gap: token("space.sm"),
                }}
              >
                <text
                  id="export.destination"
                  title={path}
                  style={{
                    ...text,
                    fontSize: token("typography.export_name"),
                    fontWeight: token("typography.display_weight"),
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                  }}
                >
                  {filename}
                </text>
                <div style={cluster}>
                  <SymbolIcon name="folder" />
                  <text
                    style={{
                      ...detail,
                      flexShrink: 1,
                      overflow: "hidden",
                      whiteSpace: "nowrap",
                      textOverflow: "ellipsis",
                    }}
                  >
                    {folder || "Choose a destination"}
                  </text>
                </div>
              </div>
              <Action
                id="export.destination.choose"
                label={s.destinationChoosing ? "Choosing…" : "Choose…"}
                disabled={busy}
                onClick={() => watch(model.chooseDestination())}
              />
            </div>
            <Hairline />
            {shows(o, "range")
              ? select("range", [
                  {
                    v: "work",
                    label: workAreaLabel(p),
                  },
                  { v: "all", label: "Full composition" },
                ])
              : null}

            {hasInterval ? (
              <>
                <div style={{ ...stack, gap: token("space.sm") }}>
                  <div style={line}>
                    {[0, duration / 2, duration].map((v, i) => (
                      <text key={i} style={detail}>
                        {clock(v)}
                      </text>
                    ))}
                  </div>
                  <div style={line}>
                    {Array.from({ length: 61 }, (_, i) => (
                      <div
                        key={i}
                        style={{
                          width: token("metrics.border"),
                          height: token(i % 10 === 0 ? "space.lg" : "space.xs"),
                          background: token("colors.muted"),
                        }}
                      />
                    ))}
                  </div>
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "row",
                      height: token("metrics.export_range"),
                      background: token("colors.fill"),
                      borderRadius: token("space.xs"),
                      overflow: "hidden",
                    }}
                  >
                    <div style={{ flexGrow: from / duration }} />
                    <div
                      style={{
                        flexGrow: (to - from) / duration,
                        height: token("metrics.export_range"),
                        background: token("colors.timeline_selected"),
                        borderColor: token("colors.export_action"),
                        borderWidth: token("metrics.border"),
                        borderRadius: token("space.xs"),
                      }}
                    />
                    <div style={{ flexGrow: (duration - to) / duration }} />
                  </div>
                </div>
                <Hairline />
                <div style={{ ...stack, gap: token("space.lg") }}>
                  <div style={line}>
                    <text style={detail}>Duration</text>
                    <text style={text}>{Number((to - from).toFixed(3))} s</text>
                  </div>
                  {p.frames != null ? (
                    <div style={line}>
                      <text style={detail}>Frames</text>
                      <text style={text}>{p.frames}</text>
                    </div>
                  ) : null}
                  {p.note?.startsWith("≈") ? (
                    <div style={line}>
                      <text style={detail}>Estimated size</text>
                      <text style={text}>{p.note.split(" · ")[0]}</text>
                    </div>
                  ) : null}
                </div>
              </>
            ) : null}
            <text
              id="export.summary"
              role="status"
              label={summary}
              title={blocked ? s.capabilities[o.format].detail : p.note}
              metadata={{ export: { announce: "polite" } }}
              style={{
                ...detail,
                color: token(
                  model.planningError || blocked
                    ? "colors.warning"
                    : "colors.secondary",
                ),
                flexShrink: 0,
              }}
            >
              {summaryLine}
            </text>
          </scroll>
          <div
            style={{
              ...stack,
              width: token("metrics.export_options"),
              gap: token("space.lg"),
            }}
          >
            <UI.SegmentedControl
              id="export.kind"
              label="Export type"
              title={descriptions[model.kind]}
              style={{ height: token("metrics.export_action"), flexShrink: 0 }}
              value={model.kind}
              options={kinds}
              disabled={busy}
              data-pm-variant="glass"
              onChange={(kind) => {
                setAdvanced(false);
                setSaving(false);
                model.chooseKind(kind as "video" | "images" | "project");
                setTimeout(() => watch(model.refreshPlan()), 0);
              }}
            />

            <scroll
              key={advanced ? "rendering" : "output"}
              id="export.options"
              role="group"
              label="Export options"
              style={{
                ...stack,
                gap: token("space.md"),
                maxHeight: token("metrics.export_options_height"),
                overflow: "hidden",
              }}
            >
              {!advanced ? (
                <>
                  {model.kind !== "project" ? (
                    <>
                      <FormRow name="preset">
                        <UI.PopUpButton
                          id="export.preset"
                          label="Saved Preset"
                          title={rows.preset[1]}
                          binding={s.bindings.preset}
                          value={model.chosenPreset}
                          disabled={busy}
                          options={[
                            { v: "", label: "Custom" },
                            ...s.presets.map((p) => ({
                              v: p.id,
                              label: p.name,
                            })),
                          ]}
                          onChange={(e) =>
                            watch(model.choosePreset(String(e.value)))
                          }
                        />

                        <UI.ToolbarItem
                          id="export.preset.toggle"
                          disabled={busy}
                          title="Save as Preset"
                          label="Save as Preset"
                          attr={{ symbol: "bookmark" }}
                          onClick={() => setSaving(!saving)}
                        />
                      </FormRow>
                      {saving ? (
                        <FormRow name="presetSave">
                          <UI.TextField
                            id="export.presetName"
                            label="Save as Preset"
                            title={rows.presetSave[1]}
                            binding={s.bindings.presetName}
                            value={model.presetName}
                            disabled={busy}
                            style={{ width: token("metrics.value_column") }}
                            metadata={{
                              export: { placeholder: "Preset name" },
                            }}
                            onInput={(e) =>
                              model.namePreset(String(e.value ?? ""))
                            }
                            onKeyDown={(e) => {
                              if (e.key === "Enter") {
                                e.stopPropagation();
                                watch(model.savePreset());
                              }
                            }}
                            preventDefault={{ keydown: ["Enter"] }}
                          />
                          <Action
                            id="export.savePreset"
                            label="Save"
                            disabled={
                              busy || !model.presetName.trim() || !!model.error
                            }
                            onClick={() => watch(model.savePreset())}
                          />
                        </FormRow>
                      ) : null}
                    </>
                  ) : null}
                  {/* Notes stand under their card, on the text column. */}
                  {model.presetError ? (
                    <text
                      role="status"
                      style={{
                        color: token("colors.danger"),
                        fontSize: token("typography.minimum"),
                      }}
                    >
                      Couldn’t save the preset. Try again.
                    </text>
                  ) : null}
                  <Group label="Output">
                    {select(
                      "format",
                      formats
                        .filter((f) => kindOf(f.v) === model.kind)
                        .map((f) => ({
                          ...f,
                          disabled: !s.capabilities[f.v].available,
                        })),
                    )}
                    {model.kind === "project" ? (
                      <div
                        id="export.project.editable"
                        style={{ ...stack, padding: token("metrics.inset") }}
                      >
                        <text style={text}>Keep every layer editable</text>
                        <text style={detail}>
                          Save a portable Powermove project with its media,
                          effects, keyframes and composition settings.
                        </text>
                      </div>
                    ) : null}
                    {model.kind === "project" &&
                    projectExtensions.length > 0 ? (
                      <div id="export.projectOptions" style={stack}>
                        {included.length > 0 && (
                          <UI.DisclosureGroup
                            id="export.projectExtensions"
                            label={extensionSummary}
                            open={extensionsExpanded}
                            onChange={setExtensionsExpanded}
                            alwaysShowChevron
                            leading={
                              <UI.Checkbox
                                id="export.includeExtensions"
                                label="Include render-required extensions"
                                binding={s.bindings.includeExtensions}
                                value={checked}
                                disabled={busy}
                                style={{
                                  ...line,
                                  width: token("metrics.hit"),
                                  height: token("metrics.row"),
                                  justifyContent: "end",
                                }}
                                onChange={(event) =>
                                  edit(
                                    "includeExtensions",
                                    event.value as boolean,
                                  )
                                }
                              />
                            }
                          >
                            <div style={extensionDetails}>
                              {included.map((entry) => (
                                <div key={entry.id}>
                                  <UI.FormRow
                                    label={`${entry.name} ${entry.version}`}
                                    control={
                                      <text style={detail}>
                                        {sizeLabel(entry.bytes)}
                                      </text>
                                    }
                                  />
                                </div>
                              ))}
                            </div>
                          </UI.DisclosureGroup>
                        )}
                        {!extensionsExpanded && included.length > 0 && (
                          <div style={extensionDetails}>
                            <text
                              style={{
                                ...detail,

                                paddingBottom: token("metrics.gap"),
                              }}
                            >
                              {included
                                .map(
                                  (entry) => `${entry.name} ${entry.version}`,
                                )
                                .join(", ")}
                            </text>
                          </div>
                        )}
                        {omitted.map((entry) => (
                          <div
                            key={entry.id}
                            style={{
                              ...stack,

                              paddingTop: token("metrics.gap"),
                            }}
                          >
                            <text style={detail}>
                              {entry.status === "storeOnly"
                                ? `${entry.name} is needed to render, not included — recipients install it from the Store (${entry.storeId ?? entry.id}).`
                                : `This project uses ${entry.name}, which isn't installed. Its effects won't render for the recipient.`}
                            </text>
                          </div>
                        ))}
                      </div>
                    ) : null}
                    {shows(o, "quality") ? select("quality", qualities) : null}
                    {shows(o, "profile") ? select("profile", profiles) : null}
                    {shows(o, "depth") ? select("depth", depths) : null}
                    {shows(o, "scale")
                      ? select("scale", [
                          ...([0.5, 1, 2] as const).map((scale, i) => ({
                            v: scale,
                            label: `${["Half", "Full", "2×"][i]} · ${Math.round(p.width * scale)}×${Math.round(p.height * scale)}`,
                          })),
                          { v: "custom", label: "Custom size…" },
                        ])
                      : null}
                    {shows(o, "scale") && o.scale === "custom" ? (
                      <FormRow name="size">
                        <div style={cluster}>
                          {(["width", "height"] as const).map((axis) => (
                            <div key={axis}>
                              <UI.NumberField
                                id={`export.${axis}`}
                                label={axis === "width" ? "Width" : "Height"}
                                prefix={UI.MARKS[axis]}
                                quietUnit
                                title={rows.size[1]}
                                value={model.size[axis]}
                                binding={s.bindings[axis]}
                                min={16}
                                max={8192}
                                step={1}
                                unit="px"
                                disabled={busy}
                                metadata={{ export: { axis } }}
                                onChange={(e) => {
                                  model.customSize(axis, Number(e.value));
                                  if (!model.error) watch(model.refreshPlan());
                                }}
                              />
                            </div>
                          ))}
                          <text metadata={{ export: { symbol: "link" } }} />
                        </div>
                      </FormRow>
                    ) : null}
                    {model.error ? (
                      <text
                        role="status"
                        style={{
                          ...detail,
                          color: token("colors.danger"),
                        }}
                      >
                        {model.error}
                      </text>
                    ) : null}
                    {shows(o, "fps") ? select("fps", rateOptions(o.fps)) : null}
                    {shows(o, "audio") ? toggle("audio") : null}

                    {model.kind === "images" ? (
                      <>
                        {shows(o, "alpha") ? toggle("alpha") : null}
                        {shows(o, "mblur") ? toggle("mblur") : null}
                        {shows(o, "useProxies") ? toggle("useProxies") : null}
                      </>
                    ) : null}
                  </Group>
                </>
              ) : null}
              {model.kind !== "project" ? (
                <>
                  <Hairline />
                  <UI.ToolbarItem
                    id="export.rendering"
                    disabled={busy}
                    label={advanced ? "Back to output" : "Rendering"}
                    title={advanced ? "Back to output" : "Rendering options"}
                    onClick={() => setAdvanced(!advanced)}
                    style={{ height: token("metrics.export_row") }}
                  >
                    <div style={{ ...line, flexGrow: 1 }}>
                      <div style={cluster}>
                        <SymbolIcon
                          name={
                            advanced ? "chevron.left" : "slider.horizontal.3"
                          }
                        />
                        <text style={text}>
                          {advanced ? "Back to output" : "Rendering"}
                        </text>
                      </div>
                      {!advanced ? (
                        <text style={detail}>
                          {o.dynamicRange && o.dynamicRange !== "sdr"
                            ? o.dynamicRange.toUpperCase()
                            : shows(o, "colorTag")
                              ? "Rec.709"
                              : "Options"}{" "}
                          ›
                        </text>
                      ) : null}
                    </div>
                  </UI.ToolbarItem>
                </>
              ) : null}
              {advanced ? (
                <>
                  {model.kind !== "project" ? (
                    <Group label="Rendering">
                      {/* HDR MP4 is always HEVC 10-bit: H.264 carries no HDR. */}
                      {shows(o, "codec") &&
                      !(p.hdr && (o.dynamicRange ?? "sdr") !== "sdr")
                        ? select("codec", codecs)
                        : null}
                      {p.hdr && (o.format === "prores" || o.format === "mp4")
                        ? select("dynamicRange", dynamicRanges)
                        : null}
                      {/* An MP4 in HDR is HEVC; HLG HEVC carries the metadata. */}
                      {p.hdr &&
                      o.format === "mp4" &&
                      (o.dynamicRange ?? "sdr") === "hlg"
                        ? toggle("dolbyVision")
                        : null}
                      {/* HDR delivery carries its own label. */}
                      {shows(o, "colorTag") &&
                      !(p.hdr && (o.dynamicRange ?? "sdr") !== "sdr")
                        ? select("colorTag", colorTags)
                        : null}
                      {shows(o, "timecode") ? (
                        <FormRow name="timecode" help={help("timecode")}>
                          <UI.TextField
                            id="export.timecode"
                            label={rows.timecode[0]}
                            title={help("timecode")}
                            binding={s.bindings.timecode}
                            value={o.timecode ?? ""}
                            disabled={busy}
                            // A field has no width of its own while it is empty.
                            style={{ width: token("metrics.value_column") }}
                            metadata={{
                              export: { placeholder: "00:00:00:00" },
                            }}
                            onInput={(e) =>
                              edit("timecode", String(e.value ?? "").trim())
                            }
                          />
                        </FormRow>
                      ) : null}

                      {p.studio?.estimate && o.format !== "json" ? (
                        // The estimate is the decision this group exists for: its
                        // own row, in the text colour.
                        <FormRow name="studioTime" help={help("studioTime")}>
                          <text
                            id="export.studioTime"
                            role="status"
                            label={`Render time ${p.studio.estimate}`}
                            style={{
                              ...text,
                              fontWeight: token("typography.display_weight"),
                              fontVariantNumeric: "tabular-nums",
                              color: token(
                                p.studio.state === "measuring"
                                  ? "colors.secondary"
                                  : "colors.text",
                              ),
                            }}
                          >
                            {p.studio.estimate}
                          </text>
                        </FormRow>
                      ) : null}
                      {p.studio && o.format !== "json"
                        ? select("studioRender", [...studioRenders])
                        : null}
                      {p.studio && o.format !== "json"
                        ? toggle("studioReducedSize")
                        : null}
                      {model.kind === "video" && shows(o, "mblur")
                        ? toggle("mblur")
                        : null}
                      {shows(o, "audioCoding") && p.hasAudio && o.audio
                        ? select("audioCoding", audioCodings)
                        : null}
                      {model.kind === "video" && shows(o, "alpha")
                        ? toggle("alpha")
                        : null}
                      {model.kind === "video" && shows(o, "useProxies")
                        ? toggle("useProxies")
                        : null}
                    </Group>
                  ) : null}
                  {p.captionLayers && model.kind !== "project" ? (
                    <Group label="Captions">
                      {toggle("captionsBurn")}
                      {model.kind === "video"
                        ? select("captionsSidecar", sidecars)
                        : null}
                    </Group>
                  ) : null}
                  {model.kind !== "project" ? (
                    <text style={detail}>
                      {shows(o, "colorTag") &&
                      o.colorTag === "rec709" &&
                      !(p.hdr && (o.dynamicRange ?? "sdr") !== "sdr")
                        ? colorNoteRec709
                        : colorNote}
                    </text>
                  ) : null}
                </>
              ) : null}
            </scroll>
          </div>
        </div>
      )}
      <div
        id="export.footer"
        role="group"
        label="Export actions"
        style={{
          ...line,
          gap: token("space.md"),
          flexShrink: 0,
          height: token(
            result ? "metrics.export_progress_footer" : "metrics.export_footer",
          ),
          justifyContent: result ? "center" : "space-between",
          borderTopWidth: token("metrics.border"),
          borderColor: token("colors.separator"),
        }}
      >
        {failed && run.offline ? null : (
          <UI.ToolbarItem
            id="export.queue.open"
            label={`Queue${jobs.length ? `, ${jobs.length} exports` : ""}`}
            title={
              model.queueOpen
                ? result
                  ? "Hide queue and history"
                  : "Return to export settings"
                : "Show queue and history"
            }
            active={model.queueOpen}
            onClick={() =>
              model.queueOpen ? model.backToSettings() : model.showQueue()
            }
          >
            <div style={cluster}>
              {queueIndicator ?? <SymbolIcon name="list.bullet" />}
              <text style={text}>Queue</text>
              {jobs.length ? (
                <text
                  id="export.queue.badge"
                  label={`${jobs.length} exports`}
                  style={{
                    ...detail,
                    paddingLeft: token("space.xs"),
                    paddingRight: token("space.xs"),
                    borderRadius: token("radius.xs"),
                    background: token("colors.fill"),
                    fontVariantNumeric: "tabular-nums",
                  }}
                >
                  {jobs.length}
                </text>
              ) : null}
              {result ? (
                <SymbolIcon
                  name={model.queueOpen ? "chevron.up" : "chevron.down"}
                />
              ) : null}
            </div>
          </UI.ToolbarItem>
        )}
        {complete ? (
          <div style={cluster}>
            <Action
              id="export.showInFinder"
              label="Show in Finder"
              onClick={() => watch(model.showInFinder())}
            />
            <Action
              id="export.done"
              label="Done"
              primary
              onClick={() => watch(model.dismissCompleted())}
            />
          </div>
        ) : failed ? (
          <div style={actions}>
            <Action
              id="export.close"
              label="Close"
              disabled={model.pending}
              onClick={() => watch(model.closeFailure())}
            />
            {run.offline ? (
              <Action
                id="export.without"
                label="Export Without Them"
                disabled={model.pending}
                onClick={() => watch(model.exportWithout())}
              />
            ) : null}
            <Action
              id="export.retry"
              label="Try Again"
              disabled={model.pending}
              primary
              onClick={() => watch(model.retry())}
            />
          </div>
        ) : currentProgress ? (
          <div style={actions}>
            <Action
              id="export.cancel"
              label={
                s.run.phase === "cancelling" ? "Cancelling…" : "Cancel Export"
              }
              disabled={s.run.phase === "cancelling"}
              onClick={() => watch(model.cancel())}
            />
            <Action
              id="export.hide"
              primary
              label="Hide"
              onClick={() => watch(model.dismiss())}
            />
          </div>
        ) : (
          <div style={actions}>
            <Action
              id="export.queue.add"
              label="Add to Queue"
              disabled={!model.canExport}
              onClick={() => watch(model.addToQueue())}
            />
            <Action
              id="export.start"
              label={model.startWanted ? "Preparing…" : "Export"}
              primary
              disabled={!model.canExport && !model.canPress}
              onClick={() => {
                model.backToSettings();
                watch(model.start());
              }}
            />
          </div>
        )}
      </div>
    </UI.SheetAnchor>
  );
}
