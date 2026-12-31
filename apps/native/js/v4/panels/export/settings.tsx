import type { ComponentChildren } from "preact";
import { useState } from "preact/hooks";
import * as UI from "../../src/components";
import { Group } from "./group";
import { sizeOf } from "./link";
import { LinkMore, linkRows } from "./link-page";
import type { ExportModel, Options } from "./model";
import {
  audioCodings,
  builtIns,
  colorNote,
  colorNoteRec709,
  colorTags,
  currentStudioQuality,
  depths,
  dynamicRanges,
  estimateNotes,
  extensions,
  fieldDefaults,
  formats,
  guidedDenoiseNote,
  hevc,
  kindOf,
  listedRate,
  profiles,
  qualities,
  rateOptions,
  rows,
  shows,
  sidecars,
  studioPromises,
  studioQualities,
} from "./spec";
const { token } = UI;
const text = {
  color: token("colors.text"),
  fontSize: token("typography.body"),
};
const detail = {
  color: token("colors.muted"),
  fontSize: token("typography.minimum"),
};
const cluster = {
  display: "flex",
  flexDirection: "row",
  alignItems: "center",
  gap: token("metrics.gap"),
} as const;
const stack = { display: "flex", flexDirection: "column" } as const;
type Watch = (job: Promise<unknown>) => void;
type Row = keyof typeof rows;

/** One setting. What it does is the control's tooltip: a line under each made
 * the sheet twice as long. `note` says what changes with the choice. */
function Field(props: { key?: string; name: Row; note?: string; children: ComponentChildren }) {
  return (
    <UI.FormRow
      label={rows[props.name][0]}
      detail={props.note}
      id={`export.row.${props.name}`}
      control={props.children}
    />
  );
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
            binding={model.state.bindings.person}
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
/** What the settings start from. The last choice gives them a name. */
function presetRows(model: ExportModel, busy: boolean, watch: Watch) {
  const s = model.state;
  const SAVE = "save";
  const chosen = model.preset;
  const saved = s.presets.map((p) => ({
    v: p.id,
    label: p.name,
    options: p.options as Partial<Options>,
  }));
  const own = builtIns
    .filter((p) => kindOf(p.set.format) === model.kind)
    .map((p) => ({
      v: p.id as string,
      label: p.name as string,
      options: p.set as Partial<Options>,
    }));
  const offered = ({ v, label, options }: (typeof saved)[number]) => {
    const why = !s.capabilities[options.format!].available
      ? s.capabilities[options.format!].reason
      : model.linking && !model.plays(options)
        ? NOT_IN_A_PAGE
        : undefined;
    return { v, label, ...(why ? { disabled: true, detail: why } : {}) };
  };
  const line = { separator: true as const };
  return [
    <Field key="preset" name="preset">
      <UI.PopUpButton
        id="export.preset"
        label={rows.preset[0]}
        title={rows.preset[1]}
        binding={s.bindings.preset}
        value={model.naming ? SAVE : chosen}
        disabled={busy}
        options={[
          ...(chosen ? [] : [{ v: "", label: "Custom" }, line]),
          ...own.map(offered),
          ...(own.length && saved.length ? [line] : []),
          ...saved.map(offered),
          ...(own.length || saved.length ? [line] : []),
          { v: SAVE, label: "Save as Preset…" },
        ]}
        onChange={(e) =>
          e.value === SAVE
            ? model.name(true)
            : e.value === ""
              ? model.name(false)
              : watch(model.choosePreset(String(e.value)))
        }
      />
    </Field>,
    model.naming ? (
      <Field
        key="presetSave"
        name="presetSave"
        note={
          model.presetError
            ? "Couldn’t save the preset. Try again."
            : undefined
        }
      >
        <div style={cluster}>
          <UI.TextField
            id="export.presetName"
            label={rows.presetSave[0]}
            title={rows.presetSave[1]}
            binding={s.bindings.presetName}
            value={model.presetName}
            disabled={busy}
            style={{ width: token("metrics.value_column") }}
            metadata={{ placeholder: "Name" }}
            onInput={(e) => model.namePreset(String(e.value ?? ""))}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.stopPropagation();
                watch(model.savePreset());
              }
            }}
            preventDefault={{ keydown: ["Enter"] }}
          />
          <UI.PushButton
            id="export.savePreset"
            label="Save"
            disabled={busy || !model.presetName.trim() || !!model.error}
            onClick={() => watch(model.savePreset())}
          />
        </div>
      </Field>
    ) : null,
  ];
}
const NOT_IN_A_PAGE = "Not every browser plays it.";

/** The sheet's settings: what to start from and where it goes, then the
 * video, then what few people change. A review link is a place to send it to:
 * the video's settings are the same ones. */
export function Settings({ model, watch }: { model: ExportModel; watch: Watch }) {
  const s = model.state;
  const p = s.project!;
  const o = model.options;
  const busy = model.locked;
  const { linking, asking, kind } = model;
  const hdr = !!p.hdr && (o.dynamicRange ?? "sdr") !== "sdr";
  const edit = <K extends keyof Options>(key: K, value: Options[K]) => {
    model.set(key, value);
    watch(model.refreshPlan());
  };
  // The 3D preset this export renders with: the sheet's choice, or the
  // composition's own.
  const studioPreset =
    o.studioQuality && o.studioQuality !== "composition"
      ? currentStudioQuality(o.studioQuality)
      : (p.studio?.preset ?? p.studio?.saved.toLowerCase() ?? "final");
  const help = (key: Row) =>
    key === "audio" && !p.hasAudio
      ? "No audio layers in this project."
      : key === "format" && kind !== "video"
        ? "One frame at the playhead, or a file for every frame."
      : key === "captionsSidecar" && p.captionLayers > 1
        ? "Also write one subtitle file per captions layer beside the video."
        : rows[key][1];
  const select = (
    key: keyof Options & Row,
    options: UI.Option[],
    more: { note?: string; value?: string } = {},
  ) => (
    <Field key={key} name={key} note={more.note}>
      <UI.PopUpButton
        id={`export.${key}`}
        label={rows[key][0]}
        title={help(key)}
        binding={s.bindings[key]}
        value={
          more.value ??
          (key === "dynamicRange"
            ? (o[key] ?? "sdr")
            : key === "studioQuality"
              ? currentStudioQuality(o[key] ?? "composition")
              : key === "colorTag" || key === "audioCoding"
                ? (o[key] ?? fieldDefaults[key])
                : key === "fps"
                  ? listedRate(o.fps)
                  : (o[key] ?? null))
        }
        options={options}
        disabled={busy}
        onChange={(e) => {
          if (key === "format") {
            model.setFormat(String(e.value));
            watch(model.refreshPlan());
          } else edit(key, e.value as Options[typeof key]);
        }}
      />
    </Field>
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
    <Field key={key} name={key}>
      <UI.Switch
        id={`export.${key}`}
        label={rows[key][0]}
        title={help(key)}
        binding={s.bindings[key]}
        value={o[key] ?? key === "dolbyVision"}
        disabled={busy || (key === "audio" && !p.hasAudio)}
        onChange={(e) => edit(key, e.value as boolean)}
      />
    </Field>
  );
  /** A choice no page plays says so where it is a link's. */
  const forPage = <T extends UI.Option>(option: T, plays: boolean, why = NOT_IN_A_PAGE) =>
    linking && !plays ? { ...option, disabled: true, detail: why } : option;
  const formatRows = formats
    .filter((f) => kindOf(f.v) === kind)
    .flatMap((f) => {
      const { available, reason } = s.capabilities[f.v];
      const row = (option: UI.Option) =>
        available
          ? option
          : { ...option, disabled: true, detail: reason ?? "" };
      // H.264 carries no HDR: in HDR an MP4 is HEVC.
      return f.v === "mp4"
        ? [
            ...(hdr ? [] : [row(f)]),
            forPage(row(hevc), false),
          ]
        : [forPage(row(f), false)];
    });
  const most = s.send?.most;
  const more = [
    shows(o, "colorTag") && !hdr ? select("colorTag", colorTags) : null,
    // HLG HEVC carries the metadata.
    hdr && o.format === "mp4" && o.dynamicRange === "hlg"
      ? toggle("dolbyVision")
      : null,
    shows(o, "timecode") ? (
      <Field key="timecode" name="timecode">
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
          onInput={(e) => edit("timecode", String(e.value ?? "").trim())}
        />
      </Field>
    ) : null,
    shows(o, "audioCoding") && p.hasAudio && o.audio
      ? select("audioCoding", audioCodings)
      : null,
    // A page has no file beside its video.
    p.captionLayers && kind === "video" && !asking && !linking
      ? select("captionsSidecar", sidecars)
      : null,
    shows(o, "mblur") ? toggle("mblur") : null,
    p.studio && !asking ? toggle("studioReducedSize") : null,
    shows(o, "useProxies") && !asking ? toggle("useProxies") : null,
  ].filter(Boolean);
  // Folded away, what makes the video other than it looks is still said.
  const unusual = [
    shows(o, "mblur") && !o.mblur ? "No Motion Blur" : null,
    shows(o, "useProxies") && !asking && o.useProxies ? "Uses Proxies" : null,
    p.studio && !asking && o.studioReducedSize ? "3D at 75%" : null,
  ].filter(Boolean);
  return (
    <>
      <Group name="Preset and Where To">
        {kind === "project" ? null : presetRows(model, busy, watch)}
        {s.send && kind === "video" ? (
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
                onChange={(goes) => {
                  model.goTo(goes as "file" | "link");
                  watch(model.refreshPlan());
                }}
              />
            }
          />
        ) : null}
        {linking ? linkRows(model, busy) : null}
        {s.ask && kind === "video" && !linking ? (
          <UI.FormRow
            id="export.row.by"
            label="Rendered By"
            detail={
              asking
                ? "They see your version and these settings, and say yes with Touch ID. The video comes back here."
                : undefined
            }
            control={
              <UI.SegmentedControl
                id="export.by"
                label="Rendered By"
                value={model.by}
                disabled={busy}
                options={[
                  { id: "here", label: "This Mac" },
                  { id: "someone", label: "Ask Someone" },
                ]}
                onChange={(by) => model.renderBy(by as "here" | "someone")}
              />
            }
          />
        ) : null}
        {asking ? <Person model={model} busy={busy} /> : null}
        {asking || linking ? null : (
          <UI.FormRow
            id="export.row.destination"
            label="Save As"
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
                <UI.PushButton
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
      {linking ? <LinkMore model={model} busy={busy} /> : null}
      {kind === "project" ? (
        <ProjectExtensions model={model} busy={busy} edit={edit} />
      ) : (
        <Group name={kind === "images" ? "Image" : "Video"}>
          {select("format", formatRows, {
            value:
              o.format === "mp4" && (hdr || o.codec === "hevc")
                ? "hevc"
                : o.format,
          })}
          {shows(o, "profile") ? select("profile", profiles) : null}
          {p.hdr && (o.format === "prores" || o.format === "mp4")
            ? select(
                "dynamicRange",
                dynamicRanges.map((d) =>
                  forPage(d, d.v === "sdr", "Links are in standard color."),
                ),
              )
            : null}
          {shows(o, "quality") ? select("quality", qualities) : null}
          {shows(o, "depth") ? select("depth", depths) : null}
          {shows(o, "scale")
            ? select("scale", [
                ...([0.5, 1, 2] as const).map((scale, i) => {
                  const { width, height } = sizeOf({ ...o, scale }, p);
                  return forPage(
                    {
                      v: scale,
                      label: `${["Half", "Full", "2×"][i]} · ${width}×${height}`,
                    },
                    Math.max(width, height) <= (most?.side ?? Infinity),
                    "Larger than a page plays.",
                  );
                }),
                { v: "custom", label: "Custom size…" },
              ])
            : null}
          {shows(o, "scale") && o.scale === "custom" ? (
            <Field key="size" name="size">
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
            </Field>
          ) : null}
          {shows(o, "fps")
            ? select(
                "fps",
                rateOptions(o.fps).map((rate) =>
                  forPage(rate, rate.v <= (most?.fps ?? Infinity) + 1e-3, "Faster than a page plays."),
                ),
              )
            : null}
          {shows(o, "range")
            ? select("range", [
                { v: "work", label: workAreaLabel(p) },
                { v: "all", label: "Full composition" },
              ])
            : null}
          {/* Someone else renders with the composition’s own 3D quality. */}
          {p.studio && !asking
            ? select("studioQuality", studioQualities(p.studio.saved), {
                note:
                  (studioPromises[studioPreset] ?? rows.studioQuality[1]) +
                  (p.studio.denoiser === "guided" && studioPreset !== "draft"
                    ? ` ${guidedDenoiseNote}`
                    : ""),
              })
            : null}
          {p.studio?.estimate && !asking ? (
            <Field
              key="studioTime"
              name="studioTime"
              note={estimateNotes[p.studio.state ?? "guess"]}
            >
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
            </Field>
          ) : null}
          {shows(o, "audio") ? toggle("audio") : null}
          {shows(o, "alpha") ? toggle("alpha") : null}
          {p.captionLayers ? toggle("captionsBurn") : null}
        </Group>
      )}
      {kind !== "project" && more.length ? (
        <UI.DisclosureGroup
          id="export.more"
          label={["More Settings", ...(model.more ? [] : unusual)].join(" · ")}
          open={model.more}
          onChange={(open) => model.showMore(open)}
          alwaysShowChevron
        >
          <div style={{ ...stack, gap: token("space.sm") }}>
            <Group name="More Settings">{more}</Group>
            <text style={detail}>
              {shows(o, "colorTag") && o.colorTag === "rec709" && !hdr
                ? colorNoteRec709
                : colorNote}
            </text>
          </div>
        </UI.DisclosureGroup>
      ) : null}
    </>
  );
}

const sizeLabel = (bytes: number) =>
  bytes >= 1024 * 1024
    ? `${(bytes / (1024 * 1024)).toFixed(1)} MB`
    : `${Math.max(1, Math.ceil(bytes / 1024))} KB`;
const column = {
  paddingLeft: token("metrics.inset"),
  paddingRight: token("metrics.inset"),
} as const;
// The rows' own inset completes the alignment with the disclosure label.
const extensionDetails = {
  marginLeft: token("metrics.hit"),
  paddingLeft: token("metrics.gap"),
} as const;
/** What a project file holds, and which of its extensions go with it. */
function ProjectExtensions(props: {
  model: ExportModel;
  busy: boolean;
  edit: (key: "includeExtensions", value: boolean) => void;
}) {
  const { model, busy, edit } = props;
  const [open, setOpen] = useState(false);
  const s = model.state;
  const all = s.extensions ?? [];
  const included = all.filter((entry) => entry.status === "included");
  const omitted = all.filter((entry) => entry.status !== "included");
  const checked = model.options.includeExtensions !== false;
  const summary = `${checked ? "Includes" : "Can include"} ${included.length} ${included.length === 1 ? "extension" : "extensions"} needed to render`;
  return (
    <Group name="Project">
      <div
        id="export.project.editable"
        style={{ ...stack, padding: token("metrics.inset") }}
      >
        <text style={text}>Keep every layer editable</text>
        <text style={detail}>
          Save a portable Powermove project with its media, effects, keyframes
          and composition settings.
        </text>
      </div>
      {all.length > 0 ? (
        <div id="export.projectOptions" style={stack}>
          {included.length > 0 && (
            <UI.DisclosureGroup
              id="export.projectExtensions"
              label={summary}
              open={open}
              onChange={setOpen}
              alwaysShowChevron
              leading={
                <UI.Checkbox
                  id="export.includeExtensions"
                  label="Include render-required extensions"
                  binding={s.bindings.includeExtensions}
                  value={checked}
                  disabled={busy}
                  style={{
                    display: "flex",
                    flexDirection: "row",
                    alignItems: "center",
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
          {!open && included.length > 0 && (
            <div style={extensionDetails}>
              <text
                style={{
                  ...detail,
                  ...column,
                  paddingBottom: token("metrics.gap"),
                }}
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
              style={{ ...stack, ...column, paddingTop: token("metrics.gap") }}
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
    </Group>
  );
}
