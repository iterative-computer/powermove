import type { ComponentChildren } from "preact";
import { useState } from "preact/hooks";
import * as UI from "../../src/components";
import { Group, More, Row } from "./group";
import type { ExportModel, Options } from "./model";
import {
  audioCodings,
  builtIns,
  colorNote,
  colorNoteRec709,
  colorTags,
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
  studioRenders,
} from "./spec";
type Watch = (job: Promise<unknown>) => void;
type Name = keyof typeof rows;
/** What its name does not say by itself: on ⓘ beside it, as in Settings. */
const explained: readonly Name[] = [
  "dynamicRange",
  "dolbyVision",
  "colorTag",
  "timecode",
  "captionsSidecar",
  "studioReducedSize",
  "useProxies",
  "presetSave",
];

/** One setting. `note` says what changes with the choice. */
function Field(props: {
  key?: string;
  name: Name;
  note?: string;
  error?: string | null;
  children: ComponentChildren;
}) {
  const [label, help] = rows[props.name];
  return (
    <Row
      id={`export.row.${props.name}`}
      label={label}
      detail={props.note}
      help={explained.includes(props.name) ? help : undefined}
      error={props.error}
    >
      {props.children}
    </Row>
  );
}
/** What Range offers: the work area by its span, and the whole composition.
 * A work area that was never narrowed is the whole composition, and is not
 * offered beside it. */
export function rangeChoices(
  p: { hasWorkArea: boolean; workArea?: [number, number] | null; duration?: number },
  range: string,
): UI.Option[] {
  const whole = "Whole Composition";
  const [a, b] = p.workArea ?? [];
  const known = a !== undefined && b !== undefined && p.duration !== undefined;
  if (!p.hasWorkArea || (known && a! <= 1e-6 && b! >= p.duration! - 1e-6))
    return [{ v: range, label: whole }];
  const s = (t: number) => `${Number(t.toFixed(2))}`;
  return [
    { v: "work", label: known ? `Work Area · ${s(a!)}–${s(b!)} s` : "Work Area" },
    { v: "all", label: whole },
  ];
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
    const { available, reason } = s.capabilities[options.format!];
    return { v, label, ...(available ? {} : { disabled: true, detail: reason }) };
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
        error={
          model.presetError ? "Couldn’t save the preset. Try again." : null
        }
      >
          <UI.TextField
            id="export.presetName"
            label={rows.presetSave[0]}
            title={rows.presetSave[1]}
            binding={s.bindings.presetName}
            value={model.presetName}
            disabled={busy}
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
      </Field>
    ) : null,
  ];
}
/** The sheet's settings: what to start from and where it goes, then the
 * video, then what few people change. */
export function Settings({ model, watch }: { model: ExportModel; watch: Watch }) {
  const s = model.state;
  const p = s.project!;
  const o = model.options;
  const busy = model.locked;
  const { kind } = model;
  const hdr = !!p.hdr && (o.dynamicRange ?? "sdr") !== "sdr";
  const edit = <K extends keyof Options>(key: K, value: Options[K]) => {
    model.set(key, value);
    watch(model.refreshPlan());
  };
  const help = (key: Name) =>
    key === "audio" && !p.hasAudio
      ? "No audio layers in this project."
      : key === "format" && kind !== "video"
        ? "One frame at the playhead, or a file for every frame."
      : key === "captionsSidecar" && p.captionLayers > 1
        ? "Also write one subtitle file per captions layer beside the video."
        : rows[key][1];
  const select = (
    key: keyof Options & Name,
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
            : key === "studioRender"
              ? (o[key] ?? "fast")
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
        ? [...(hdr ? [] : [row(f)]), row(hevc)]
        : [row(f)];
    });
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
          metadata={{ placeholder: "00:00:00:00" }}
          onInput={(e) => edit("timecode", String(e.value ?? "").trim())}
        />
      </Field>
    ) : null,
    shows(o, "audioCoding") && p.hasAudio && o.audio
      ? select("audioCoding", audioCodings)
      : null,
    p.captionLayers && kind === "video"
      ? select("captionsSidecar", sidecars)
      : null,
    shows(o, "mblur") ? toggle("mblur") : null,
    p.studio ? toggle("studioReducedSize") : null,
    shows(o, "useProxies") ? toggle("useProxies") : null,
  ].filter(Boolean);
  // Folded away, what makes the video other than it looks is still said.
  const unusual = [
    shows(o, "mblur") && !o.mblur ? "No Motion Blur" : null,
    shows(o, "useProxies") && o.useProxies ? "Uses Proxies" : null,
    p.studio && o.studioReducedSize ? "3D at 75%" : null,
  ].filter(Boolean);
  const where = (
    <Row id="export.row.destination" label="Save As">
      <text
        id="export.destination"
        title={model.destination?.path}
        metadata={{ settingsLayout: "value" }}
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
    </Row>
  );
  if (kind === "project")
    return (
      <>
        <Group label="Where To">{where}</Group>
        <ProjectExtensions model={model} busy={busy} edit={edit} />
      </>
    );
  return (
    <>
      <Group label="Preset and Where To">
        {presetRows(model, busy, watch)}
        {where}
      </Group>
      <Group
        label={kind === "images" ? "Image" : "Video"}
        note={
          model.more && more.length && shows(o, "colorTag") && !hdr
            ? o.colorTag === "rec709"
              ? colorNoteRec709
              : colorNote
            : undefined
        }
      >
          {select("format", formatRows, {
            value:
              o.format === "mp4" && (hdr || o.codec === "hevc")
                ? "hevc"
                : o.format,
          })}
          {shows(o, "profile") ? select("profile", profiles) : null}
          {p.hdr && (o.format === "prores" || o.format === "mp4")
            ? select("dynamicRange", [...dynamicRanges])
            : null}
          {shows(o, "quality") ? select("quality", qualities) : null}
          {shows(o, "depth") ? select("depth", depths) : null}
          {shows(o, "scale")
            ? select("scale", [
                ...([0.5, 1, 2] as const).map((scale, i) => ({
                  v: scale,
                  label: `${["Half", "Full", "2×"][i]} · ${Math.round(p.width * scale)}×${Math.round(p.height * scale)}`,
                })),
                { v: "custom", label: "Custom Size…" },
              ])
            : null}
          {shows(o, "scale") && o.scale === "custom" ? (
            <Field key="size" name="size" error={model.error}>
              {(["width", "height"] as const).map((axis) => (
                <UI.NumberField
                  key={axis}
                  id={`export.${axis}`}
                  label={axis === "width" ? "Width" : "Height"}
                  title={rows.size[1]}
                  value={model.size[axis]}
                  binding={s.bindings[axis]}
                  min={16}
                  max={8192}
                  step={1}
                  unit="px"
                  disabled={busy}
                  onChange={(e) => {
                    model.customSize(axis, Number(e.value));
                    if (!model.error) watch(model.refreshPlan());
                  }}
                />
              ))}
            </Field>
          ) : null}
          {shows(o, "fps")
            ? select("fps", rateOptions(o.fps))
            : null}
          {shows(o, "range")
            ? select("range", rangeChoices(p, o.range))
            : null}
          {p.studio?.estimate ? (
            <Field
              key="studioTime"
              name="studioTime"
              note={
                estimateNotes[p.studio.state ?? "guess"] +
                (p.studio.denoiser === "guided" ? ` ${guidedDenoiseNote}` : "")
              }
            >
              <text
                id="export.studioTime"
                role="status"
                label={`Render time ${p.studio.estimate}`}
                metadata={{ settingsLayout: "value" }}
              >
                {p.studio.estimate}
              </text>
            </Field>
          ) : null}
          {p.studio
            ? select("studioRender", [...studioRenders], { note: rows.studioRender[1] })
            : null}
          {shows(o, "audio") ? toggle("audio") : null}
          {shows(o, "alpha") ? toggle("alpha") : null}
          {p.captionLayers ? toggle("captionsBurn") : null}
          {more.length ? (
            <More
              id="export.more"
              label="More Settings"
              value={model.more ? undefined : unusual.join(" · ")}
              open={model.more}
              onChange={(open) => model.showMore(open)}
            />
          ) : null}
          {model.more ? more : null}
      </Group>
    </>
  );
}

export const sizeLabel = (bytes: number) =>
  bytes >= 1024 * 1024
    ? `${(bytes / (1024 * 1024)).toFixed(1)} MB`
    : `${Math.max(1, Math.ceil(bytes / 1024))} KB`;
/** Which of the project's extensions go with it. */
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
  if (!all.length) return null;
  return (
    <Group label="Extensions">
      {included.length ? (
        <>
          <Row
            id="export.row.includeExtensions"
            label="Include Extensions"
            help="They go with the project, so it looks the same for whoever opens it."
          >
            <UI.Switch
              id="export.includeExtensions"
              label="Include Extensions"
              binding={s.bindings.includeExtensions}
              value={model.options.includeExtensions !== false}
              disabled={busy}
              onChange={(event) =>
                edit("includeExtensions", event.value as boolean)
              }
            />
          </Row>
          <More
            id="export.projectExtensions"
            label={`${included.length} ${included.length === 1 ? "Extension" : "Extensions"}`}
            value={
              open
                ? undefined
                : sizeLabel(included.reduce((sum, entry) => sum + entry.bytes, 0))
            }
            open={open}
            onChange={setOpen}
          />
          {open
            ? included.map((entry) => (
                <Row key={entry.id} label={`${entry.name} ${entry.version}`}>
                  <text metadata={{ settingsLayout: "value" }}>
                    {sizeLabel(entry.bytes)}
                  </text>
                </Row>
              ))
            : null}
        </>
      ) : null}
      {omitted.map((entry) => (
        <Row
          key={entry.id}
          label={entry.name}
          detail={
            entry.status === "storeOnly"
              ? "Not included. Whoever opens the project gets it from the Store."
              : "Not installed here. What it draws is missing for whoever opens the project."
          }
        />
      ))}
    </Group>
  );
}
