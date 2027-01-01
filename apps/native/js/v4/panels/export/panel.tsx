import type { ComponentChildren } from "preact";
import { useLayoutEffect, useReducer, useState } from "preact/hooks";
import type { SurfaceEvent } from "../../src";
import * as UI from "../../src/components";
import { Group } from "./group";
import { LinkLine, LinkOptions } from "./link-page";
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
  offMac,
} from "./spec";
const { token } = UI;
const text = {
  color: token("colors.text"),
  fontSize: token("typography.body"),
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
const column = {
  paddingLeft: token("metrics.inset"),
  paddingRight: token("metrics.inset"),
} as const;
// The rows' own inset completes the alignment with the disclosure label.
const extensionDetails = {
  marginLeft: token("metrics.hit"),
  paddingLeft: token("metrics.gap"),
} as const;
const actions = { ...cluster, flexShrink: 0 } as const;
const detail = {
  color: token("colors.muted"),
  fontSize: token("typography.minimum"),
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
      label={label}
      detail={props.help ?? help}
      id={`export.row.${props.name}`}
      control={props.children}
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
  return <UI.PushButton {...rest} role={primary ? "default" : "normal"} />;
}
/** Who is asked, with what is known of their Mac. */
function Person({ model, busy }: { model: ExportModel; busy: boolean }) {
  const ask = model.state.ask!;
  const people = ask.people ?? [];
  // Nobody can: what the first of them lacks says why.
  const person = model.person ?? people[0];
  return (
    <UI.FormRow
      id="export.row.person"
      label="Person"
      detail={ask.problem ?? person?.note ?? "Looking for who can…"}
      control={
        people.length ? (
          <UI.PopUpButton
            id="export.person"
            label="Person"
            title={person?.note}
            value={model.person?.id ?? ""}
            options={[
              ...(model.person
                ? []
                : [{ v: "", label: "Nobody Can Now", disabled: true }]),
              ...people.map((p) => ({
                v: p.id,
                label: p.name,
                disabled: !p.can,
                ...(p.can ? {} : { detail: p.note }),
              })),
            ]}
            disabled={busy || !model.person}
            onChange={(e) => model.choosePerson(String(e.value))}
          />
        ) : null
      }
    />
  );
}
/** How the last one asked for goes. */
function AskedLine(props: {
  model: ExportModel;
  watch: (job: Promise<unknown>) => void;
}) {
  const { model, watch } = props;
  const asked = model.state.ask?.line;
  if (!asked) return null;
  const { action } = asked;
  return (
    <div
      id="export.asked"
      role="status"
      label={`${asked.title}. ${asked.note}`}
      style={{ ...stack, gap: token("space.sm"), flexShrink: 0 }}
    >
      {asked.value !== undefined ? (
        <UI.ProgressRow
          id="export.asked.progress"
          label={asked.title}
          value={asked.value}
          children={[]}
        />
      ) : null}
      <div style={{ ...line, gap: token("space.md") }}>
        <div style={{ ...stack, flexGrow: 1, overflow: "hidden" }}>
          <text
            style={
              asked.warning
                ? { ...detail, color: token("colors.warning") }
                : text
            }
          >
            {asked.title}
          </text>
          {asked.note ? <text style={detail}>{asked.note}</text> : null}
        </div>
        <div style={actions}>
          {asked.closes ? (
            <Action
              id="export.asked.close"
              label="Close"
              disabled={model.pending}
              onClick={() => watch(model.pressAsked("close"))}
            />
          ) : null}
          {action ? (
            <Action
              id={`export.asked.${action.id}`}
              label={action.label}
              disabled={model.pending}
              onClick={() => watch(model.pressAsked(action.id))}
            />
          ) : null}
        </div>
      </div>
    </div>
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
  const [extensionsExpanded, setExtensionsExpanded] = useState(false);
  useLayoutEffect(() => model.subscribe(() => update(null)), [model]);
  const s = model.state;
  const p = s.project;
  if (!p || !model.open || s.run.phase === "cancelled") return null;
  const o = model.options;
  const busy = model.locked;
  const drawn = s.system === "linux";
  const said = (words: string) => (drawn ? offMac(words) : words);
  const projectExtensions = s.extensions ?? [];
  const included = projectExtensions.filter((entry) => entry.status === "included");
  const omitted = projectExtensions.filter((entry) => entry.status !== "included");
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
    said(helped(key));
  const helped = (key: keyof typeof rows) =>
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
  // in the footer instead of a silently disabled button.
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
  const rendering = jobs.find((job) => job.status === "Rendering" && !job.client);
  // A client's video goes on by itself and leaves the sheet free.
  const sending = jobs.find((job) => job.client && (job.status === "Rendering" || job.status === "Sending"));
  const running = active || !!rendering || !!sending;
  const fraction =
    s.run.phase === "rendering" || s.run.phase === "checking"
      ? s.run.frame / s.run.total
      : (rendering ?? sending)?.progress;
  const currentName = rendering?.name ?? p.name;
  const currentProgress =
    (active && s.run.phase !== "choosingDestination") || !!rendering;
  const queueIndicator = running ? (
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
  // Off the Mac the sheet starts with the preset and the choices made at
  // nearly every export, and has its whole height: the queue is a page of its
  // own there (its button is in the footer), and rarer rows follow.
  const presetChoice = (
    <FormRow name="preset">
      <UI.PopUpButton
        id="export.preset"
        label="Saved Preset"
        title={rows.preset[1]}
        binding={s.bindings.preset}
        value={model.chosenPreset}
        disabled={busy}
        options={[
          { v: "", label: "Choose Preset" },
          ...s.presets.map((p) => ({ v: p.id, label: p.name })),
        ]}
        onChange={(e) => watch(model.choosePreset(String(e.value)))}
      />
    </FormRow>
  );
  const presetSave = (
    <FormRow name="presetSave">
      <UI.TextField
        id="export.presetName"
        label="Save as Preset"
        title={rows.presetSave[1]}
        binding={s.bindings.presetName}
        value={model.presetName}
        disabled={busy}
        style={{ width: token("metrics.value_column") }}
        metadata={{ export: { placeholder: "Preset name" } }}
        onInput={(e) => model.namePreset(String(e.value ?? ""))}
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
        disabled={busy || !model.presetName.trim() || !!model.error}
        onClick={() => watch(model.savePreset())}
      />
    </FormRow>
  );
  const blur = shows(o, "mblur") ? toggle("mblur") : null;
  const sound = [
    shows(o, "audio") ? toggle("audio") : null,
    shows(o, "audioCoding") && p.hasAudio && o.audio
      ? select("audioCoding", audioCodings)
      : null,
    shows(o, "alpha") ? toggle("alpha") : null,
  ];
  const captions =
    p.captionLayers && model.kind !== "project"
      ? [
          toggle("captionsBurn"),
          model.kind === "video" && !model.asking
            ? select("captionsSidecar", sidecars)
            : null,
        ]
      : [];
  return (
    <UI.SheetAnchor
      id="export.sheet"
      label={model.queueOpen ? "Queue" : "Export"}
      anchor={anchor}
      open
      style={{
        ...stack,
        padding: token("space.xl"),
        width: token("metrics.sheet_width_wide"),
        maxHeight: token("metrics.settings_height"),
        gap: token("space.lg"),
        overflow: "hidden",
      }}
      metadata={{
        export: {
          width: "metrics.sheet_width_wide",
          inset: "space.xl",
          dismissOutside: false,
          dismissEscape: true,
          initialFocus: model.queueOpen
            ? "export.queue.back"
            : active
              ? null
              : "export.kind",
        },
      }}
      focusRequest={
        model.queueOpen
          ? "export.queue.back"
          : active
            ? undefined
            : "export.kind"
      }
      onKeyDown={keyboard}
      preventDefault={{
        keydown: model.queueOpen ? ["Escape"] : ["Enter", "Escape"],
      }}
    >
      <div id="export.header" style={{ ...line, flexShrink: 0 }}>
        <div style={cluster}>
          {model.queueOpen ? (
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
            style={{ ...text, fontWeight: token("typography.display_weight") }}
          >
            {currentProgress
              ? `Exporting “${currentName}”`
              : model.queueOpen
                ? "Queue"
                : "Export"}
          </text>
        </div>
        <UI.ToolbarItem
          id="export.dismiss"
          label="Close export"
          title="Close"
          attr={{ symbol: "xmark" }}
          disabled={
            !!s.destinationChoosing || s.run.phase === "choosingDestination"
          }
          onClick={() => watch(model.dismiss())}
        />
      </div>
      {currentProgress ? (
        <>
          <div
            id="export.current"
            role="group"
            label="Current export"
            style={{
              ...stack,
              gap: token("space.sm"),
              flexShrink: 1,
              minHeight: 0,
            }}
          >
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
                borderRadius: token("metrics.control_radius"),
              }}
            >
              {(s.run.phase === "rendering" || s.run.phase === "checking") &&
              s.run.preview ? (
                <img
                  resource={s.run.preview}
                  alt=""
                  metadata={{ fit: "contain" }}
                  style={{ position: "absolute", inset: "fill" }}
                />
              ) : null}
            </div>
            <UI.ProgressRow
              id="export.progress"
              label="Export progress"
              value={fraction}
              children={[]}
              metadata={{
                export: {
                  valueDescription:
                    progress(s.run).ax ?? progress(s.run).leading,
                },
              }}
            />
            <div style={line}>
              <text style={text}>
                {active
                  ? progress(s.run).leading
                  : `${Math.round((fraction ?? 0) * 100)} %`}
              </text>
              {progress(s.run).eta ? (
                <text style={detail}>{progress(s.run).eta}</text>
              ) : null}
              <Action
                id="export.cancel"
                label={s.run.phase === "cancelling" ? "Cancelling…" : "Cancel"}
                disabled={s.run.phase === "cancelling"}
                onClick={() =>
                  watch(
                    !active && rendering
                      ? model.queueAction(rendering.id, "cancel")
                      : model.cancel(),
                  )
                }
              />
            </div>
          </div>
          <scroll
            id="export.queue.rows"
            label="Render queue and history"
            // Reserve room for the section header plus up to four two-line jobs while the preview flexes.
            metadata={{ rowFloor: jobs.length ? 2 + 2 * Math.min(jobs.length, 4) : 0 }}
            style={{
              ...stack,
              flexShrink: 1,
              minHeight: token("metrics.label_column"),
              maxHeight: token("metrics.sheet_body_max"),
              overflow: "hidden",
            }}
          >
            <RenderQueue model={model} watch={watch} />
          </scroll>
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
        <>
          <UI.SegmentedControl
            id="export.kind"
            label="Export type"
            value={model.kind}
            options={kinds}
            disabled={busy}
            style={{ flexShrink: 0 }}
            data-pm-variant="glass"
            onChange={(kind) => {
              model.chooseKind(kind as "video" | "images" | "project");
              setTimeout(() => watch(model.refreshPlan()), 0);
            }}
          />
          <text
            id="export.description"
            style={{
              ...detail,
              color: token("colors.secondary"),
              flexShrink: 0,
            }}
          >
            {model.linking ? "A video your client plays and comments on in any browser." : descriptions[model.kind]}
          </text>
          <scroll
            id="export.options"
            role="group"
            label="Export options"
            metadata={{ scrollEdge: "colors.panel" }}
            style={{
              ...stack,
              gap: token("space.lg"),
              flexShrink: 1,
              minHeight: token("metrics.row"),
              ...(drawn ? {} : { maxHeight: token("metrics.sheet_body_max") }),
              overflow: "hidden",
            }}
          >
            {s.send && model.kind === "video" ? (
              <Group name="Send To">
                <UI.FormRow
                  id="export.row.goes"
                  label="Send To"
                  control={
                    <UI.SegmentedControl
                      id="export.goes"
                      label="Send To"
                      value={model.goes}
                      disabled={busy}
                      options={[
                        { id: "file", label: "File" },
                        { id: "link", label: "Review Link" },
                      ]}
                      onChange={(goes) => model.goTo(goes as "file" | "link")}
                    />
                  }
                />
              </Group>
            ) : null}
            {model.linking ? <LinkOptions model={model} busy={busy} /> : (<>
            <Group label={drawn ? undefined : "Output"} name="Output">
              {drawn && model.kind !== "project" ? presetChoice : null}
              {s.ask && model.kind === "video" ? (
                <UI.FormRow
                  id="export.row.by"
                  label="Rendered By"
                  detail={
                    model.asking
                      ? said("They see your version and these settings, and say yes with Touch ID. The video comes back here.")
                      : undefined
                  }
                  control={
                    <UI.SegmentedControl
                      id="export.by"
                      label="Rendered By"
                      value={model.by}
                      disabled={busy}
                      options={[
                        { id: "here", label: said("This Mac") },
                        { id: "someone", label: "Ask Someone" },
                      ]}
                      onChange={(by) =>
                        model.renderBy(by as "here" | "someone")
                      }
                    />
                  }
                />
              ) : null}
              {model.asking ? <Person model={model} busy={busy} /> : null}
              {select(
                "format",
                formats
                  .filter((f) => kindOf(f.v) === model.kind)
                  // One this kind of computer never makes is no choice.
                  .filter((f) => !s.capabilities[f.v].never || f.v === o.format)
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
                    Save a portable Powermove project with its media, effects,
                    keyframes and composition settings.
                  </text>
                </div>
              ) : null}
              {model.kind === "project" && projectExtensions.length > 0 ? (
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
                            edit("includeExtensions", event.value as boolean)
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
                                <text style={detail}>{sizeLabel(entry.bytes)}</text>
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
                        style={{ ...detail, ...column, paddingBottom: token("metrics.gap") }}
                      >
                        {included
                          .map((entry) => `${entry.name} ${entry.version}`)
                          .join(", ")}
                      </text>
                    </div>
                  )}
                  {omitted.map((entry) => (
                    <div
                      key={entry.id}
                      style={{
                        ...stack,
                        ...column,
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
              {shows(o, "range")
                ? select("range", [
                    {
                      v: "work",
                      label: workAreaLabel(p),
                    },
                    { v: "all", label: "Full composition" },
                  ])
                : null}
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
                    {model.error ? (
                      <text style={{ ...detail, color: token("colors.danger") }}>
                        {model.error}
                      </text>
                    ) : null}
                  </div>
                </FormRow>
              ) : null}
              {shows(o, "fps") ? select("fps", rateOptions(o.fps)) : null}
              {model.asking ? null : (
                <UI.FormRow
                  id="export.row.destination"
                  label="Destination"
                  control={
                    <div style={{ ...cluster, flexGrow: 1, overflow: "hidden" }}>
                      <text
                        id="export.destination"
                        title={model.destination?.path}
                        style={{
                          ...detail,
                          flexGrow: 1,
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                        }}
                      >
                        {model.destination?.path.split(/[\\/]/).at(-1) ??
                          `${p.name}.${extensions[o.format]}`}
                      </text>
                      <Action
                        id="export.destination.choose"
                        label={s.destinationChoosing ? "Choosing…" : "Choose…"}
                        disabled={busy}
                        onClick={() => watch(model.chooseDestination())}
                      />
                    </div>
                  }
                />
              )}
            </Group>
            {model.kind !== "project" ? (
              <Group label="Rendering">
                {drawn ? [...sound, ...captions, blur] : null}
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
                      metadata={{ export: { placeholder: "00:00:00:00" } }}
                      onInput={(e) =>
                        edit("timecode", String(e.value ?? "").trim())
                      }
                    />
                  </FormRow>
                ) : null}

                {p.studio?.estimate && o.format !== "json" && !model.asking ? (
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
                {/* Someone else renders with the composition’s own 3D quality. */}
                {p.studio && o.format !== "json" && !model.asking
                  ? select("studioRender", studioRenders)
                  : null}
                {p.studio && o.format !== "json" && !model.asking
                  ? toggle("studioReducedSize")
                  : null}
                {drawn ? null : blur}
                {drawn ? null : sound}
                {shows(o, "useProxies") && !model.asking
                  ? toggle("useProxies")
                  : null}
              </Group>
            ) : null}
            {captions.length && !drawn ? (
              <Group label="Captions">{captions}</Group>
            ) : null}
            {model.kind !== "project" ? (
              <Group
                label={drawn ? undefined : "Presets"}
                name="Presets"
              >
                {drawn ? null : presetChoice}
                {presetSave}
              </Group>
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
            {model.kind !== "project" ? (
              <text style={detail}>
                {shows(o, "colorTag") &&
                o.colorTag === "rec709" &&
                !(p.hdr && (o.dynamicRange ?? "sdr") !== "sdr")
                  ? colorNoteRec709
                  : colorNote}
              </text>
            ) : null}
            {drawn ? null : <RenderQueue model={model} watch={watch} />}
            </>)}
          </scroll>
          {model.linking ? <LinkLine model={model} watch={watch} /> : <text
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
            {summary}
          </text>}
          <AskedLine model={model} watch={watch} />
          {s.run.phase === "done" && !rendering ? (
            <div
              id="export.completed"
              role="status"
              style={{ ...line, gap: token("space.md"), flexShrink: 0 }}
            >
              <text style={text}>Export complete</text>
              <div style={cluster}>
                <Action
                  id="export.showInFinder"
                  label={said("Show in Finder")}
                  onClick={() => watch(model.showInFinder())}
                />
                <Action
                  id="export.done"
                  label="Done"
                  onClick={() => watch(model.dismissCompleted())}
                />
              </div>
            </div>
          ) : s.run.phase === "failed" && !rendering ? (
            <div
              id="export.failure"
              role="status"
              style={{ ...line, gap: token("space.md"), flexShrink: 0 }}
            >
              <text
                style={{
                  ...detail,
                  color: token("colors.warning"),
                  flexGrow: 1,
                }}
              >
                {s.run.message}
              </text>
              <Action
                id="export.close"
                label="Close"
                disabled={model.pending}
                onClick={() => watch(model.closeFailure())}
              />
              {s.run.offline ? (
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
          ) : null}
        </>
      )}
      <div
        id="export.footer"
        role="group"
        label="Export actions"
        style={{
          ...line,
          gap: token("space.md"),
          flexShrink: 0,
          paddingTop: token("space.lg"),
          borderTopWidth: token("metrics.border"),
          borderColor: token("colors.separator"),
        }}
      >
        <UI.ToolbarItem
          id="export.queue.open"
          label={`Queue${jobs.length ? `, ${jobs.length} exports` : ""}`}
          title={
            model.queueOpen
              ? "Return to export settings"
              : "Show queue and history"
          }
          active={model.queueOpen}
          disabled={currentProgress}
          onClick={() =>
            model.queueOpen ? model.backToSettings() : model.showQueue()
          }
        >
          <div style={cluster}>
            {queueIndicator}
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
          </div>
        </UI.ToolbarItem>
        {!currentProgress ? (
          <div style={actions}>
            {model.linking && !model.queueOpen ? (
              <Action
                id="export.send"
                label={s.send!.waits ? "Sending…" : model.link.to ? `Send V${model.link.number}` : "Send"}
                primary
                disabled={!model.canSend}
                onClick={() => watch(model.send())}
              />
            ) : model.asking && !model.queueOpen ? (
              <Action
                id="export.ask"
                label="Ask"
                primary
                disabled={!model.canAsk}
                onClick={() => watch(model.ask())}
              />
            ) : (
              <>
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
              </>
            )}
          </div>
        ) : null}
      </div>
    </UI.SheetAnchor>
  );
}
