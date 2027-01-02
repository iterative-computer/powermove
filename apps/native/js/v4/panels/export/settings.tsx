import type { ComponentChildren } from "preact";
import { useState } from "preact/hooks";
import * as UI from "../../src/components";
import { Group, More, Row } from "./group";
import { sizeOf } from "./link";
import { LinkRows } from "./link-page";
import type { ExportModel, Options } from "./model";
import {
  type Codec,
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
  localWords,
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
/** Who is asked, with what is known of their Mac. */
function Person({ model, busy }: { model: ExportModel; busy: boolean }) {
  const ask = model.state.ask!;
  const people = ask.people ?? [];
  // Nobody can: what the first of them lacks says why.
  const person = model.person ?? people[0];
  return (
    <Row
      id="export.row.person"
      label="Person"
      detail={ask.problem ?? person?.note ?? "Looking for who can…"}
    >
      {people.length ? (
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
      ) : null}
    </Row>
  );
}
/** What the settings start from. The last choice gives them a name. */
function presetRows(model: ExportModel, busy: boolean, watch: Watch) {
  const s = model.state;
  const SAVE = "save";
  const chosen = model.preset;
  const offeredCodec = (o: Partial<Options>) =>
    !(s.capabilities.mp4.noHevc && o.format === "mp4" && o.codec === "hevc");
  const saved = s.presets.filter((p) => offeredCodec(p.options)).map((p) => ({
    v: p.id,
    label: p.name,
    options: p.options as Partial<Options>,
  }));
  const own = builtIns
    .filter(
      (p) =>
        kindOf(p.set.format) === model.kind &&
        !s.capabilities[p.set.format].never &&
        offeredCodec(p.set),
    )
    .map((p) => ({
      v: p.id as string,
      label: p.name as string,
      options: p.set as Partial<Options>,
    }));
  const offered = ({ v, label, options }: (typeof saved)[number]) => {
    const why = !model.makes(options as Options)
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
  const help = (key: Name) =>
    key === "audio" && !p.hasAudio
      ? "No audio layers in this project."
      : key === "format" && kind !== "video"
        ? "One frame at the playhead, or a file for every frame."
      : key === "format" && s.capabilities.mp4.noHevc
        ? "This computer’s graphics card can’t export HEVC."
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
  /** A choice no page plays says so where it is a link's. */
  const forPage = <T extends UI.Option>(option: T, plays: boolean, why = NOT_IN_A_PAGE) =>
    linking && !plays ? { ...option, disabled: true, detail: why } : option;
  const formatRows = formats
    .filter(
      (f) =>
        kindOf(f.v) === kind &&
        (f.v === o.format || !s.capabilities[f.v].never),
    )
    .flatMap((f) => {
      const row = (option: UI.Option, codec?: Codec) =>
        model.makes({ format: f.v, codec })
          ? option
          : {
              ...option,
              disabled: true,
              detail: s.capabilities[f.v].reason ?? "",
            };
      // H.264 carries no HDR: in HDR an MP4 is HEVC.
      return f.v === "mp4"
        ? [
            ...(hdr ? [] : [row(f, "h264")]),
            ...(s.capabilities.mp4.noHevc && !hdr && o.codec !== "hevc"
              ? []
              : [forPage(row(hevc, "hevc"), false)]),
          ]
        : [forPage(row(f), false)];
    });
  const most = s.send?.most;
  const cpu = s.capabilities.mp4.needsOpenH264;
  const rates = cpu && o.format === "mp4" && o.codec === "h264" && !hdr
    ? s.capabilities.mp4.processorMbps
    : undefined;
  const sizeWarning = rates && (o.quality === "draft" || o.quality === "social")
    && sizeOf(o, p).width * sizeOf(o, p).height >= 3840 * 2160
    ? p.note
    : undefined;
  const qualityOptions = rates
    ? qualities.map((q) => {
        if (q.v === "high") return { ...q, label: `High · ${rates.high} Mbps` };
        if (q.v === "max") return { ...q, label: `Max · ${rates.max} Mbps` };
        return q;
      })
    : qualities;
  const openH264 = s.openH264 !== undefined && o.format === "mp4" && o.codec !== "hevc" && !hdr ? (
    <Row
      key="openH264"
      id="export.row.openH264"
      label="Use OpenH264"
      detail="OpenH264 Video Codec provided by Cisco Systems, Inc."
      help="Download the H.264 encoder from Cisco the first time the processor needs it."
    >
      <UI.Switch
        id="export.openH264"
        label="Use OpenH264"
        value={s.openH264}
        disabled={busy}
        onChange={(e) => watch(model.refreshPlan(Boolean(e.value)))}
      />
    </Row>
  ) : null;
  const more = [
    cpu ? null : openH264,
    shows(o, "colorTag") && !hdr ? select("colorTag", colorTags) : null,
    // HLG HEVC carries the metadata, which only a Mac writes.
    !s.system && hdr && o.format === "mp4" && o.dynamicRange === "hlg"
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
  const where = (
    <>
      {s.send && kind === "video" ? (
        <Row id="export.row.goes" label="Send To">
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
        </Row>
      ) : null}
      {linking ? <LinkRows model={model} busy={busy} /> : null}
      {s.ask && kind === "video" && !linking ? (
        <Row
          id="export.row.by"
          label="Rendered By"
          detail={
            asking
              ? localWords(
                  "They see your version and these settings, and say yes with Touch ID. The video comes back here.",
                  s.system,
                )
              : undefined
          }
        >
          <UI.SegmentedControl
            id="export.by"
            label="Rendered By"
            value={model.by}
            disabled={busy}
            options={[
              { id: "here", label: localWords("This Mac", s.system) },
              { id: "someone", label: "Ask Someone" },
            ]}
            onChange={(by) => model.renderBy(by as "here" | "someone")}
          />
        </Row>
      ) : null}
      {asking ? <Person model={model} busy={busy} /> : null}
      {asking || linking ? null : (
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
      )}
    </>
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
          {cpu ? openH264 : null}
          {shows(o, "profile") ? select("profile", profiles) : null}
          {p.hdr && (o.format === "prores" || o.format === "mp4")
            ? select(
                "dynamicRange",
                dynamicRanges.map((d) =>
                  forPage(d, d.v === "sdr", "Links are in standard color."),
                ),
              )
            : null}
          {shows(o, "quality") ? select("quality", qualityOptions, { note: sizeWarning }) : null}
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
            ? select(
                "fps",
                rateOptions(o.fps).map((rate) =>
                  forPage(rate, rate.v <= (most?.fps ?? Infinity) + 1e-3, "Faster than a page plays."),
                ),
              )
            : null}
          {shows(o, "range")
            ? select("range", rangeChoices(p, o.range))
            : null}
          {p.studio?.estimate && !asking ? (
            <Field
              key="studioTime"
              name="studioTime"
              note={
                localWords(estimateNotes[p.studio.state ?? "guess"], s.system) +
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
          {/* Someone else renders with the composition’s own 3D quality. */}
          {p.studio && !asking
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
