import { useLayoutEffect, useState } from "preact/hooks";
import type { ComponentChildren } from "preact";
import * as UI from "../../src/components";
import { clockDate, clockTime, daysAgo, hostOffset, type Offset } from "../../src/clock";
import type { Json, SurfaceEvent } from "../../src/protocol";
import {
  type ExtensionType,
  sectionCopy,
  type Row,
  type Section,
} from "./catalogue";
import {
  extensionFilterLabels,
  shareShortcuts,
  SettingsModel,
  type Extension,
  ALL_PLACES,
  AWAY,
  type ExtensionGroup,
  type ExtensionVersion,
  type ExtensionFilter,
  type InterfaceModItem,
  type Tweak,
  effectCategories,
  type SpeechModel,
} from "./model";
export { SettingsModel } from "./model";
export type {
  SettingsServices,
  ProfileSettings,
  SettingsWindow,
  Publication,
  Action,
  Extension,
  SpeechModel,
} from "./model";

export interface SettingsPanelProps {
  key?: string;
  model: SettingsModel;
  /** Host-owned local native text/select leases; not kernel channel names. */
  bindings: {
    search: string;
    extensionSearch: string;
    extensionType: string;
    extensionPlace: string;
    effectScope?: string;
    project?: string;
    commandSearch?: string;
  };
  /** The header's picker chose project `id`; Show in Finder. */
  window?: { project(id: string): void; reveal(): void };
}

function Copy({
  children,
  secondary = false,
  nowrap,
}: {
  children: ComponentChildren;
  secondary?: boolean;
  nowrap?: boolean;
  key?: string | number;
}) {
  return (
    <text
      metadata={{ settingsLayout: secondary ? "secondary" : "label" }}
      style={nowrap ? { whiteSpace: "nowrap" } : undefined}
    >
      {children}
    </text>
  );
}
function Button({
  label,
  accessibilityLabel,
  disabled,
  onClick,
  destructive = false,
}: {
  label: string;
  accessibilityLabel?: string;
  destructive?: boolean;
  disabled?: boolean;
  onClick: () => void;
  key?: string;
}) {
  return (
    <UI.PushButton
      label={accessibilityLabel ?? label}
      role={destructive ? "destructive" : "normal"}
      disabled={disabled}
      onClick={onClick}
    >
      {label}
    </UI.PushButton>
  );
}
/** A colour as a row says it: Black and White by name, else its hex. */
function colourName(hex: string) {
  const v = hex.replace("#", "").slice(0, 6).toLowerCase();
  if (v === "000000") return "Black";
  if (v === "ffffff") return "White";
  return `#${v.toUpperCase()}`;
}
/** The row Settings › Project's header card holds. */
const HEADER_ROW = "project.name";
/** Short exclusive choices the design shows as a segmented control. */
const SEGMENTED = new Set([
  "speech.source",
  "project.colorDepth",
  "appearance",
  "open-projects-in",
]);
/** Rows whose explanation is worth an ⓘ: what they do, or what they cost,
 *  is not plain from the title. Other rows' explanations stay with
 *  VoiceOver (the control's description) and out of the window. */
const EXPLAINED = new Set([
  "workspace",
  "preview-memory",
  "media.backgroundRender",
  "media.backgroundDelay",
  "timeline.skimming",
  "interface.reduceMotion",
  "interface.evenSidePanels",
  "modelPartOrganizer",
  "speech.onImport",
  "cloud-media",
  "media.proxyCreate",
  "media.renderLimit",
  "media.cacheLimit",
  "media.clear",
  "media.folders",
  "project.notes",
  "project.colorDepth",
  "project.masteringPeak",
  "share-usage-data",
  "notifications.agent",
  "storage.native.library",
  "storage.native.media",
  "storage.native.migration",
  "storage.native.tools",
]);
const explained = (id: string) =>
  EXPLAINED.has(id) ||
  // What "Add Powermove" does to each agent app, and the app you came from.
  id.startsWith("agents.") ||
  id.startsWith("storage.original.");
/** Rows whose detail is their reading, shown under the title (a long one
 *  as a value would crush the title). */
const READINGS = new Set(["media.used"]);
/** Visual choices the window shows as rendered previews (Settings' visual
 *  picker), named by what each option previews. */
const PICKERS: Record<string, string> = {
  appearance: "appearance",
  "open-projects-in": "projects",
};
/** The card of an extension's page `row` is on. */
const cardOf = (row: Row) => row.group || "In This Project";
function RowControl({
  row,
  model,
  nowrapStatus,
}: {
  row: Row;
  model: SettingsModel;
  nowrapStatus?: boolean;
  key?: string;
}) {
  // A choice stays open while the previous one saves (the model keeps the
  // last); an action waits for the one in progress.
  const disabled =
    row.disabled ||
    row.busy ||
    (row.control === "action" && model.pending.has(row.id));
  const change = (event: SurfaceEvent) => {
    if (event.value !== undefined) void model.write(row.id, event.value);
  };
  const common = {
    label: row.label,
    disabled: disabled || !row.binding,
    binding: row.binding ?? "",
    attr: { "aria-description": row.detail ?? "" },
    onChange: change,
  };
  if (row.busy) return <UI.ProgressRow label="Checking…" />;
  // Settings › Providers on Free: the plans are on Settings › Workspaces.
  if (row.control === "action" && row.action === "settings.show-workspaces")
    return (
      <Button
        label={row.actionLabel!}
        disabled={disabled}
        onClick={() => model.select("workspaces")}
      />
    );
  if (row.control === "switch" && typeof row.value === "boolean")
    return <UI.Switch {...common} value={row.value} />;
  if (row.control === "secure")
    return row.binding ? (
      <UI.SecureField
        label={row.label}
        binding={row.binding}
        disabled={disabled}
      />
    ) : null;
  // AppKit's minimal colour well, its colour named beside it.
  if (row.control === "colour" && typeof row.value === "string")
    return (
      <div metadata={{ settingsLayout: "line" }}>
        <Copy secondary>{colourName(row.value)}</Copy>
        <UI.ColorWell
          {...common}
          minimal
          value={row.value}
          metadata={{ native: true }}
        />
      </div>
    );
  if (row.control === "action") {
    const button = (
      <Button
        // A new label (Sign In… → Sign Out) is a new control: the native
        // button keeps the title it was created with.
        key={row.actionLabel}
        label={row.actionLabel!}
        disabled={disabled || !model.services}
        onClick={() => {
          void model.perform({ type: "row", id: row.id, action: row.action! });
        }}
      />
    );
    const beside = (action?: string, label?: string) =>
      action ? (
        <Button
          key={label}
          label={label!}
          disabled={disabled || !model.services}
          onClick={() => {
            void model.perform({ type: "row", id: row.id, action });
          }}
        />
      ) : null;
    const code = beside(row.codeAction, row.codeActionLabel);
    const secondary = beside(row.secondaryAction, row.secondaryActionLabel);
    // A download's bar beside its Cancel (Settings › Providers), as a
    // speech model's under Transcription.
    if (row.progress !== undefined)
      return (
        <>
          <UI.ProgressRow label={row.label} value={row.progress ?? undefined} />
          {button}
        </>
      );
    // A sign-in waiting on the browser: its code and its page beside Cancel.
    if (code || secondary)
      return (
        <div metadata={{ settingsLayout: "line" }}>
          {code}
          {secondary}
          {button}
        </div>
      );
    // A size beside its button (Settings › Storage: 9.3 GB  Delete…).
    if (typeof row.value !== "string") return button;
    return (
      <div metadata={{ settingsLayout: "line" }}>
        <Copy secondary>{row.value}</Copy>
        {button}
      </div>
    );
  }
  if (row.control === "status")
    // An empty trailing text can stretch across the row and hide its title.
    return typeof row.value === "string" && row.value !== "" ? (
      <Copy nowrap={nowrapStatus} secondary={row.section === "storage"}>
        {row.value}
      </Copy>
    ) : null;
  // An unknown authored value stays in the service; never coerce it into a default.
  if (!row.binding) return null;
  // The design's controls: AppKit's bordered fields, and a segmented
  // control for a short exclusive choice.
  if (row.control === "number" && typeof row.value === "number")
    return (
      <UI.NumberField
        {...common}
        value={row.value}
        min={row.min}
        max={row.max}
        unit={row.unit}
        precision={row.precision}
        metadata={{ form: true }}
      />
    );
  if (row.control === "text" && typeof row.value === "string")
    return (
      <UI.TextField {...common} value={row.value} metadata={{ form: true }} />
    );
  if (
    row.control === "choice" &&
    row.value !== undefined &&
    SEGMENTED.has(row.id) &&
    row.options?.length
  ) {
    const options = row.options;
    return (
      <UI.SegmentedControl
        label={row.label}
        disabled={common.disabled}
        attr={common.attr}
        {...(PICKERS[row.id] && { metadata: { picker: PICKERS[row.id] } })}
        value={String(row.value)}
        options={options.map((o) => ({ id: String(o.v), label: o.label }))}
        onChange={(id) => {
          const option = options.find((o) => String(o.v) === id);
          if (option) void model.write(row.id, option.v);
        }}
      />
    );
  }
  if (row.control === "choice" && row.value !== undefined)
    return (
      <UI.PopUpButton
        {...common}
        value={row.value}
        options={row.options ?? []}
      />
    );
  return null;
}
function RowCopy({
  title,
  detail,
  help,
  muted,
  wraps,
  children,
}: {
  title: string;
  detail?: string;
  /** A long title wraps to a second line rather than widen the window. */
  wraps?: boolean;
  /** The row isn't in use (a speech model under Cloud): its title quiet. */
  muted?: boolean;
  /** The detail explains the row: the window shows it on request (ⓘ)
   *  rather than under the title. */
  help?: boolean;
  children?: ComponentChildren;
}) {
  return (
    <div metadata={{ settingsLayout: "copy", ...(wraps && { wrapTitle: 2 }) }}>
      {muted ? (
        <text metadata={{ settingsLayout: "mutedHeading" }}>{title}</text>
      ) : (
        <text>{title}</text>
      )}
      {detail ? (
        <text metadata={{ settingsLayout: help ? "help" : "footer" }}>
          {detail}
        </text>
      ) : null}
      {children}
    </div>
  );
}
function Group({
  id,
  title,
  symbol,
  muted,
  untitled,
  accessory,
  note,
  children,
}: {
  /** Where Settings can be opened scrolled to (settings.section.…). */
  id?: string;
  title: string;
  symbol?: string;
  muted?: boolean;
  /** The card's first row says what the title would (Appearance). */
  untitled?: boolean;
  accessory?: ComponentChildren;
  note?: string;
  children: ComponentChildren;
  key?: string;
}) {
  const heading = (
    <text
      role="heading"
      metadata={{ settingsLayout: muted ? "mutedHeading" : "heading" }}
    >
      {title}
    </text>
  );
  return (
    <div id={id} role="group" label={title} metadata={{ settingsLayout: "group" }}>
      {untitled ? null : <div metadata={{ settingsLayout: "headingLine" }}>
        {symbol ? (
          <div metadata={{ settingsLayout: "line" }}>
            <img metadata={{ settingsLayout: "glyph", symbol }} alt="" />
            {heading}
          </div>
        ) : heading}
        {accessory}
      </div>}
      <UI.FormGroup label={title}>{children}</UI.FormGroup>
      {note ? (
        <div metadata={{ settingsLayout: "note" }}>
          <Copy secondary>{note}</Copy>
        </div>
      ) : null}
    </div>
  );
}
function SettingRow({
  row,
  model,
}: {
  row: Row;
  model: SettingsModel;
  key?: string;
}) {
  // Storage names a place and its size in one title ("Media Cache · 1 MB"):
  // the size reads as the row's value, beside its button.
  const sized = row.section === "storage" && !row.value && row.label.includes(" · ");
  if (sized) {
    const at = row.label.indexOf(" · ");
    row = { ...row, label: row.label.slice(0, at), value: row.label.slice(at + 3) };
  }
  const agentApp = row.section === "agents" && row.id.startsWith("agents.")
    ? row.id.slice("agents.".length)
    : undefined;
  return (
    <div
      id={`settings.row.${row.id}`}
      role="group"
      label={row.label}
      metadata={{
        settingsLayout: "row",
        ...(agentApp && { agentApp }),
        ...(row.avatar && { avatar: row.avatar }),
      }}
    >
      <RowCopy
        title={row.label}
        // A provider's detail is its state (signed in as…, not added) and
        // Space Used's its reading: data, not an explanation, so it stays
        // in view. Other explanations show behind ⓘ only where they help.
        detail={
          row.id === "media.location" ||
          (row.section !== "providers" &&
            !READINGS.has(row.id) &&
            !row.reading &&
            !explained(row.id))
            ? undefined
            : row.detail
        }
        help={row.section !== "providers" && !READINGS.has(row.id) && !row.reading}
        wraps={row.wraps}
      >
        {row.error && (
          <div
            role="status"
            label={row.error}
            metadata={{
              settingsLayout: "error",
              symbol: "exclamationmark.triangle.fill",
            }}
          >
            {row.error}
          </div>
        )}
      </RowCopy>
      <div metadata={{ settingsLayout: "line" }}>
        {row.id === "media.location" && row.detail && (
          <text metadata={{ settingsLayout: "path" }}>{row.detail}</text>
        )}
        <RowControl row={row} model={model} nowrapStatus={Boolean(agentApp || row.wraps)} />
      </div>
      {/* This month's credits (Settings › Workspaces): a meter of what is
          used, and each day's use as thin bars; the window draws both. */}
      {row.meter && (
        <div
          role="img"
          label={`${row.meter.used} of ${row.meter.included} credits used`}
          metadata={{ settingsLayout: "meter", ...row.meter }}
        />
      )}
      {row.days && row.days.length > 0 && (
        <div
          role="img"
          label={`${row.label}: ${row.days
            .map(([day, credits]) => `${day} ${credits}`)
            .join(", ")}`}
          metadata={{
            settingsLayout: "chart",
            days: row.days,
            slots: row.slots ?? row.days.length,
          }}
        />
      )}
    </div>
  );
}
function SpeechRow({
  item,
  model,
}: {
  item: SpeechModel;
  model: SettingsModel;
  key?: string;
}) {
  const act = (action: "download" | "cancel" | "remove" | "retry" | "use") => {
    void model.perform({ type: "speech", id: item.id, action });
  };
  // The models serve only while Local is chosen: greyed out under Cloud.
  const disabled =
    !model.services ||
    model.pending.has(item.id) ||
    model.publication.speechLocal === false;
  // The drawn form gives extra children of a row its full width. An
  // installation hint beside Retry would squeeze the model name away.
  const error = item.state === "error" && (
    <div
      role="status"
      label={item.error ?? ""}
      metadata={{
        settingsLayout: "error",
        symbol: "exclamationmark.triangle.fill",
      }}
    >
      {item.error}
    </div>
  );
  return (
    <div role="group" label={item.name} metadata={{ settingsLayout: "row" }}>
      <RowCopy
        title={
          item.recommended && item.state !== "installed"
            ? `${item.name} · Recommended`
            : item.name
        }
        detail={item.size}
        muted={model.publication.speechLocal === false}
      />
      <div metadata={{ settingsLayout: "line" }}>
        {item.state === "available" && (
          <Button
            label={item.foundIn ? `Use ${item.foundIn}’s Copy` : "Download"}
            disabled={disabled}
            onClick={() => act("download")}
          />
        )}
        {item.state === "downloading" && (
          <>
            <UI.ProgressRow label={item.name} value={item.progress} />
            <Button
              label="Cancel"
              disabled={disabled}
              onClick={() => act("cancel")}
            />
          </>
        )}
        {item.state === "installed" && (
          <>
            {item.inUse ? (
              <Copy>In Use</Copy>
            ) : (
              <Button
                label="Use"
                disabled={disabled}
                onClick={() => act("use")}
              />
            )}
            <Button
              label="Delete…"
              disabled={disabled}
              onClick={() => act("remove")}
            />
          </>
        )}
        {item.state === "error" && (
          <>
            {!model.publication.drawn && error}
            <Button
              label="Retry"
              disabled={disabled}
              onClick={() => act("retry")}
            />
          </>
        )}
      </div>
      {model.publication.drawn && error}
    </div>
  );
}
const extensionSymbols: Record<ExtensionGroup, string> = {
  [AWAY]: "icloud.and.arrow.down",
  "Built-in Forks": "arrow.triangle.branch",
  Effects: "wand.and.stars",
  Panels: "rectangle.split.2x1",
  Appearance: "paintpalette",
  "Layer Types": "square.3.layers.3d",
  Media: "film",
  "Editor Tools": "hammer",
  Other: "puzzlepiece.extension",
};
const extensionFilters = Object.keys(extensionFilterLabels) as ExtensionFilter[];
const attentionLabel = (item: Extension) =>
  item.attention === "missing" ? "Missing files" : "Couldn't start";

function ExtensionRows({
  category,
  model,
}: {
  key?: ExtensionGroup;
  category: ExtensionGroup;
  model: SettingsModel;
}) {
  return (
    <Group title={category} untitled>
      <ExtensionList category={category} model={model} />
    </Group>
  );
}

function EffectGroups({ model, binding }: { key?: string; model: SettingsModel; binding?: string }) {
  const flat = model.searchingExtensions || model.effectScope !== "all";
  return (
    <Group title="Effects" accessory={binding && !model.searchingExtensions ? (
      <UI.PopUpButton
        label="Effect category"
        binding={binding}
        value={model.effectScope}
        options={model.effectScopes}
        onChange={({ value }) => {
          if (typeof value === "string") model.pickEffectScope(value);
        }}
      />
    ) : null}>
      {model.effectSections.map((section) => (
        <ExtensionList key={section.key} category="Effects" model={model} section={section} flat={flat} />
      ))}
    </Group>
  );
}

function ExtensionList({
  category, model, section, flat,
}: {
  key?: string;
  category: ExtensionGroup;
  model: SettingsModel;
  section?: { key: string; title: string };
  flat?: boolean;
}) {
  const listKey = section?.key ?? category;
  const title = section?.title ?? category;
  const { rows, range, anchorId } = model.extensionList(listKey);
  const open = flat || (section ? model.effectGroupOpen(listKey) : model.extensionGroupOpen(category));
  const attention = rows.filter((item) => item.attention).length;
  const countLabel = `${rows.length} ${rows.length === 1 ? "extension" : "extensions"}`;
  return (
    <>
      {!flat && <UI.PushButton
        id={`settings.extensions.toggle.${listKey}`}
        label={`${title}, ${countLabel}`}
        attr={{ "aria-expanded": open }}
        metadata={{
          settingsLayout: "disclosureRow",
          symbol: extensionSymbols[category],
          title,
          ...(section && { effectGroup: true }),
          count: rows.length,
          expanded: open,
          ...(attention > 0 ? { attention } : {}),
        }}
        onClick={() => section ? model.toggleEffectGroup(listKey) : model.setExtensionGroupOpen(category, !open)}
      >
        {`${title} · ${rows.length}`}
      </UI.PushButton>}
      {open ? (
        <virtual-list
          id={`settings.extensions.${listKey}`}
          role="list"
          label={title}
          count={rows.length}
          range={range}
          metadata={{
            rowCount: rows.length,
            rowFloor: Math.min(rows.length, 40),
            // The AppKit panel preview is 50pt high with 8pt vertical insets.
            rowHeight: category === "Panels" ? 66 : 44,
            rowHeightToken: "metrics.form_row",
            anchorId: anchorId ?? "",
          }}
          onRangeChange={(event) => {
            if (event.range)
              model.viewport(listKey, event.range[0], event.range[1] - event.range[0]);
          }}
        >
          {rows.slice(...range).map((item) => {
            // What somebody made or changed in a workspace, to take.
            const take = item.project?.find((row) => row.action === "workspaces.library.take");
            // An effect says where it is listed; a Store extension what it
            // does, else who made it and which workspace it is in.
            const places = item.places?.filter((place) => item.away || !item.source.startsWith(`From ${place}`)) ?? [];
            const subtitle = take?.error ?? (take && !item.away && !item.store
              ? take.detail
              : section && (flat || (item.effects?.length ?? 0) > 1)
                ? effectCategories(item).join(" · ")
                : item.store
                  ? item.about || item.author || ""
                  : [item.author, !item.away && item.source, ...places].filter(Boolean).join(" · "));
            const badge = item.name.trim().slice(0, 1).toUpperCase() || "E";
            return (
              <div
                key={item.id}
                id={`settings.extension.${item.id}`}
                role="listitem"
                label={item.name}
                metadata={{
                  settingsLayout: "row",
                  extensionBadge: badge,
                  extensionCategory: item.away ? item.type : category,
                  ...(item.store ? { extensionArt: item.id } : {}),
                  ...(category === "Panels" && { panelPreview: item.id, panelEnabled: item.enabled }),
                }}
              >
                <UI.PushButton
                  tabIndex={-1}
                  label={item.name}
                  children={[]}
                  metadata={{ settingsLayout: "nameButton" }}
                  onClick={() => model.viewExtension(item.id)}
                />
                {item.attention || item.waiting ? (
                  // The status takes the subtitle's line: the row keeps one
                  // height and its switch stays in the trailing column. A
                  // wait for the person's OK is no error: it reads as the
                  // page's status does, quiet, with Allow… on the page.
                  <text
                    role="status"
                    metadata={{ settingsLayout: item.waiting ? "secondary" : "error" }}
                    style={{ whiteSpace: "nowrap" }}
                  >
                    {item.waiting ??
                      (item.attention === "error" ? `${attentionLabel(item)} · open for details` : attentionLabel(item))}
                  </text>
                ) : subtitle ? (
                  <text metadata={{ settingsLayout: "secondary" }} style={{ whiteSpace: "nowrap" }}>{subtitle}</text>
                ) : null}
                <div metadata={{ settingsLayout: "line" }}>
                  {take && (
                    <Button
                      label={take.actionLabel!}
                      disabled={!!take.disabled || !model.services || model.pending.has(take.id)}
                      onClick={() => {
                        void model.perform({ type: "row", id: take.id, action: take.action! });
                      }}
                    />
                  )}
                  {!item.outside && (
                    <UI.Switch
                      {...(item.binding
                        ? { binding: item.binding, disabled: !model.services || model.pending.has(item.id) }
                        : { disabled: true as const })}
                      label={item.name}
                      value={item.enabled}
                      onChange={(event) => {
                        if (typeof event.value === "boolean")
                          void model.perform({
                            type: "extension.enabled",
                            id: item.id,
                            enabled: event.value,
                          });
                      }}
                    />
                  )}
                  <UI.PushButton
                    label={`Details for ${item.name}`}
                    children={[]}
                    metadata={{ settingsLayout: "detailChevron", symbol: "chevron.right" }}
                    onClick={() => model.viewExtension(item.id)}
                  />
                </div>
              </div>
            );
          })}
        </virtual-list>
      ) : null}
    </>
  );
}
function TweakRow({ mod, model }: { key?: string; mod: Tweak; model: SettingsModel }) {
  const [draft, setDraft] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  const pending = model.pending.has(mod.id);
  const toggle = (enabled: boolean) =>
    model.perform({ type: "tweak.toggle", id: mod.id, enabled });
  const name = draft?.trim() ?? "";
  const valid = name.length > 0 && [...name].length <= 80 && !/\p{Cc}/u.test(name);
  const save = async () => {
    if (!valid || pending) return;
    if (name === mod.name || await model.perform({ type: "tweak.rename", id: mod.id, name })) {
      setDraft(null);
    } else {
      setFailed(true);
    }
  };
  return (
    <div id={`settings.modrow.${mod.id}`} role="group" label={mod.name} metadata={{ settingsLayout: "row" }}>
      {draft !== null && mod.fields ? (
        <>
          <RowCopy title="Tweak name" detail={failed ? "Couldn’t save. Try again." : !valid ? "Use 1–80 characters." : undefined} />
          <UI.TextField
            label="Tweak name"
            binding={mod.fields.name}
            value={draft}
            disabled={pending}
            onInput={(event) => {
              if (typeof event.value === "string") setDraft(event.value);
              setFailed(false);
            }}
          />
          <Button label="Cancel" disabled={pending} onClick={() => setDraft(null)} />
          <Button label="Save" disabled={pending || !valid} onClick={() => void save()} />
        </>
      ) : (
        <>
          <RowCopy title={mod.name} detail={mod.subtitle}>
            {mod.fields && (
              <UI.PopUpButton
                key={`${mod.name}:${mod.enabled}`}
                label={`Manage ${mod.name}`}
                data-pm-variant="pulldown"
                metadata={{ settingsLayout: "tweakMenu" }}
                binding={mod.fields.menu}
                disabled={!model.services || pending}
                value="•••"
                options={[
                  { v: "rename", label: "Rename…" },
                  { v: "toggle", label: mod.enabled ? "Disable" : "Enable" },
                  { v: "delete", label: "Delete…" },
                ]}
                onChange={(event) => {
                  if (event.value === "rename") {
                    setFailed(false);
                    setDraft(mod.name);
                  } else if (event.value === "toggle") void toggle(!mod.enabled);
                  else if (event.value === "delete") void model.perform({ type: "tweak.delete", id: mod.id });
                }}
              />
            )}
          </RowCopy>
          <UI.Switch
            {...(mod.fields ? { binding: mod.fields.toggle, disabled: !model.services || pending } : { disabled: true as const })}
            label={mod.name}
            value={mod.enabled}
            onChange={(event) => {
              if (typeof event.value === "boolean") void toggle(event.value);
            }}
          />
        </>
      )}
    </div>
  );
}

function Interfaces({ model, mods }: { model: SettingsModel; mods: readonly InterfaceModItem[] }) {
  const facts = model.publication.interfaceMods;
  const on = facts?.mods.find((mod) => mod.enabled);
  const disabled = !model.services;
  const used = typeof on?.everywhere === "boolean" ? on.everywhere : undefined;
  const use = (id: string) => {
    // Another one is used where this one was.
    void model.perform({ type: "mod.use", id, ...(used === undefined || id === "standard" ? {} : { everywhere: used }) });
  };
  const card = (
    id: string,
    name: string,
    chosen: boolean,
    detail: string,
    picture: string | null | undefined,
    menu?: ComponentChildren,
  ) => (
    <div
      key={`interface:${id}`}
      id={`settings.interface.${id}`}
      role="group"
      label={name}
      metadata={{ settingsLayout: "interface", detail, picture: picture ?? null, on: chosen }}
    >
      <UI.PushButton id={`settings.interface.use.${id}`} label={`Use ${name}`} disabled={disabled} onClick={() => use(id)}>
        {name}
      </UI.PushButton>
      {menu}
    </div>
  );
  return (
    <Group title="Interface">
        <div role="radiogroup" label="Interface" metadata={{ settingsLayout: "interfaces" }}>
          {card("standard", "Powermove", !on, "The standard interface", facts?.standardPicture)}
          {mods.map((mod) =>
            // An installed one nobody used yet is its extension's to manage.
            card(mod.id, mod.name, mod.enabled, mod.detail ?? "", mod.picture, mod.installed ? undefined : [
              mod.id === "mod.previous" ? null : (
                <UI.PushButton
                  key="rename"
                  id={`settings.interface.rename.${mod.id}`}
                  label="Rename…"
                  metadata={{ menu: "action" }}
                  onClick={() => void model.perform({ type: "mod.rename", id: mod.id })}
                >
                  Rename…
                </UI.PushButton>
              ),
              ...(mod.versions ?? []).map((version) => (
                <UI.PushButton
                  key={version.id}
                  id={`settings.interface.use.${version.id}`}
                  label={version.name}
                  metadata={{ menu: "version" }}
                  onClick={() => use(version.id)}
                >
                  {version.name}
                </UI.PushButton>
              )),
              <UI.PushButton
                key="delete"
                id={`settings.interface.delete.${mod.id}`}
                label="Delete…"
                metadata={{ menu: "delete" }}
                onClick={() => void model.perform({ type: "mod.delete", id: mod.id })}
              >
                Delete…
              </UI.PushButton>,
            ]),
          )}
        </div>
        {on && used !== undefined ? (
          <div
            key="interface-used"
            id="settings.interface.used"
            role="group"
            label="Use it in"
            metadata={{ settingsLayout: "row" }}
          >
            <RowCopy title="Use it in" detail={facts?.used ?? ""} />
            <UI.SegmentedControl
              label={`Use ${on.name} in`}
              disabled={disabled}
              value={used ? "all" : "one"}
              options={[
                { id: "one", label: "This Project" },
                { id: "all", label: "All Projects" },
              ]}
              onChange={(id) => void model.perform({ type: "mod.everywhere", id: on.id, on: id === "all" })}
            />
          </div>
        ) : null}
    </Group>
  );
}
function InterfaceSettings({ model }: { model: SettingsModel }) {
  const facts = model.publication.interfaceMods;
  const query = model.query.trim().toLocaleLowerCase();
  const mods = (facts?.mods ?? []).filter(m =>
    !query || ("interface " + m.name + " " + (m.detail ?? "")).toLocaleLowerCase().includes(query));
  const stock = !facts?.mods.some(m => m.enabled);
  const tweaks = facts?.tweaks?.filter(t =>
    !query || ("tweaks " + t.name + " " + t.subtitle).toLocaleLowerCase().includes(query));
  return <>
    {(!query || mods.length > 0 || "powermove interface".includes(query)) && <Interfaces model={model} mods={mods} />}
    {stock && tweaks && tweaks.length > 0 && (
      <Group title="Tweaks for Powermove">
        {tweaks.map(mod => <TweakRow key={mod.id} mod={mod} model={model} />)}
      </Group>
    )}
    {facts?.keepBinding && (!query || "keep open extension panels".includes(query)) && (
      <Group title="When switching interfaces">
        <div metadata={{settingsLayout:"row"}}>
          <RowCopy title="Keep open extension panels" />
          <UI.Switch label="Keep open extension panels" binding={facts.keepBinding}
            value={facts.keepPanels !== false} disabled={!model.services}
            onChange={({value}) => {
              if (typeof value === "boolean") void model.perform({type:"tweak.keep",enabled:value});
            }} />
        </div>
      </Group>
    )}
  </>;
}

function Extensions({ model, bindings, section }: SettingsPanelProps & { section: "interface" | "extensions" }) {
  const detail = model.detail;
  // Its page as every Settings page: named groups, each a card of rows.
  if (detail && model.pageOf(detail.type) === section) {
    const detailBadge = detail.name.trim().slice(0, 1).toUpperCase() || "E";
    // What only a workspace has says nothing yet of what it is.
    const detailMeta = [detail.author, detail.source, !detail.away && detail.type]
      .filter(Boolean)
      .join(" · ");
    return (
      // Its groups spaced as the page spaces its own.
      <div
        role="group"
        label={detail.name}
        metadata={{ settingsLayout: "section" }}
      >
        <div metadata={{ settingsLayout: "backBar" }}>
          <UI.PushButton
            label={section === "interface" ? "Interface" : "Extensions"}
            metadata={{ settingsLayout: "backButton", symbol: "chevron.left" }}
            onClick={() => model.closeDetail()}
          >
            {section === "interface" ? "Interface" : "Extensions"}
          </UI.PushButton>
        </div>
        <Group title={detail.name} untitled>
          <div
            role="group"
            label={detail.name}
            metadata={{
              settingsLayout: "row",
              extensionBadge: detailBadge,
              extensionCategory: detail.type,
              extensionHero: true,
              ...(detail.store ? { extensionArt: detail.id } : {}),
            }}
          >
            <RowCopy title={detail.name} detail={detailMeta || undefined} />
            {!detail.outside && (
              <UI.Switch
                {...(detail.binding
                  ? { binding: detail.binding, disabled: !model.services || model.pending.has(detail.id) }
                  : { disabled: true as const })}
                label={detail.name}
                value={detail.enabled}
                onChange={(event) => {
                  if (typeof event.value === "boolean")
                    void model.perform({
                      type: "extension.enabled",
                      id: detail.id,
                      enabled: event.value,
                    });
                }}
              />
            )}
          </div>
        </Group>
        {[...new Set(detail.project?.map(cardOf))].map((title) => (
          <Group key={title} title={title}>
            {detail.project!.filter((row) => cardOf(row) === title).map((row) => (
              <SettingRow key={row.id} row={row} model={model} />
            ))}
          </Group>
        ))}
        {/* One that isn’t here has nothing to say yet. */}
        {detail.away ? null : <Group title="Details">
          {detail.about && (
            <div role="group" label="About" metadata={{ settingsLayout: "row" }}>
              <RowCopy title="About" detail={detail.about} />
            </div>
          )}
          {(detail.attention || detail.waiting) && (
            <div role="group" label="Extension status" metadata={{ settingsLayout: "row" }}>
              <RowCopy
                title="Extension status"
                detail={
                  detail.waiting ??
                  (detail.attentionError ? `${attentionLabel(detail)}: ${detail.attentionError}` : attentionLabel(detail))
                }
              />
              {detail.waiting ? (
                <Button
                  label="Allow…"
                  disabled={!model.services || model.pending.has(detail.id)}
                  onClick={() => {
                    void model.perform({ type: "extension.allow", id: detail.id });
                  }}
                />
              ) : detail.enabled && detail.attention === "error" && (
                <Button
                  label="Reload"
                  disabled={!model.services || model.pending.has(detail.id)}
                  onClick={() => {
                    void model.perform({ type: "extension.reload", id: detail.id });
                  }}
                />
              )}
            </div>
          )}
          {detail.includes.length > 0 && (
            <div
              role="group"
              label="Includes"
              metadata={{ settingsLayout: "row" }}
            >
              <RowCopy title="Includes" detail={detail.includes.join("\n")} />
            </div>
          )}
          {detail.shortcuts.length > 0 && (
            <div
              role="group"
              label="Keyboard Shortcuts"
              metadata={{ settingsLayout: "row" }}
            >
              <RowCopy
                title="Keyboard Shortcuts"
                detail={detail.shortcuts.join("\n")}
              />
            </div>
          )}
          {!detail.outside && (
            <div role="group" label="Files" metadata={{ settingsLayout: "row" }}>
              <RowCopy title="Files" detail={detail.files.join("\n")} />
              <div metadata={{ settingsLayout: "line" }}>
                <Button
                  label={model.publication.drawn ? "Show in Folder" : "Show in Finder"}
                  disabled={!model.services}
                  onClick={() => {
                    void model.perform({
                      type: "extension.finder",
                      id: detail.id,
                    });
                  }}
                />
              </div>
            </div>
          )}
        </Group>}
        {detail.history && detail.history.length > 0 && (
          <Group title="History">
            {detail.history.map((version) => (
              <div
                key={version.id}
                role="group"
                label={version.summary}
                metadata={{ settingsLayout: "row" }}
              >
                <RowCopy title={version.summary} detail={versionMeta(version)} />
                {!version.current && !version.deleted && (
                  <div metadata={{ settingsLayout: "line" }}>
                    <Button
                      label="Restore…"
                      disabled={!model.services || model.pending.has(detail.id)}
                      onClick={() => {
                        void model.perform({
                          type: "extension.restore",
                          id: detail.id,
                          version: version.id,
                        });
                      }}
                    />
                  </div>
                )}
              </div>
            ))}
          </Group>
        )}
        {detail.variables.length > 0 && (
          <Group title="Setup">
            {detail.variables.map((row) => (
              <SettingRow key={row.id} row={row} model={model} />
            ))}
          </Group>
        )}
        {detail.canArchive && (
          <Group title="Remove">
            <div
              role="group"
              label="Delete"
              metadata={{ settingsLayout: "row" }}
            >
              <RowCopy
                title="Delete Extension"
                detail="Its files move to the archive in your Powermove profile, and its settings are kept."
                help
              />
              <div metadata={{ settingsLayout: "line" }}>
                <Button
                  label="Delete…"
                  destructive
                  disabled={!model.services || model.pending.has(detail.id)}
                  onClick={() => {
                    void model.perform({
                      type: "extension.archive",
                      id: detail.id,
                    });
                  }}
                />
              </div>
            </div>
          </Group>
        )}
      </div>
    );
  }
  const counts = model.extensionCounts;
  const state = model.publication.extensionsState;
  const visibleCategories = model.categories.filter((type) => model.pageOf(type) === section);
  if (section === "interface") {
    return <>
      <InterfaceSettings model={model} />
      {/* The cards and tweaks are the interface. The extensions behind them
          are found by searching, as plain rows. */}
      {model.query.trim() ? visibleCategories.map(category => (
        <Group key={category} title={category}>
          <ExtensionList category={category} model={model} flat />
        </Group>
      )) : null}
    </>;
  }
  const openStore = (
    <Button
      label="Browse Store"
      disabled={!model.services}
      onClick={() => {
        void model.perform({ type: "store.open" });
      }}
    />
  );
  return (
    <>
      {model.query.trim() ? (
        <div metadata={{ settingsLayout: "note" }}>
          <text role="heading" metadata={{ settingsLayout: "heading" }}>Panels &amp; Effects</text>
        </div>
      ) : null}
      {/* Search on its own full-width line, the type beside it; the status
          filter under them, quiet: the list shows what is there. "Needs Attention"
          appears only while something does. */}
      <div metadata={{ settingsLayout: "line" }}>
        <UI.TextField
          label="Search panels & effects"
          binding={bindings.extensionSearch}
          value={model.extensionQuery}
          metadata={{
            placeholder: "Search panels & effects",
            search: true,
            settingsLayout: "filterField",
          }}
          onInput={(event) => {
            if (typeof event.value === "string") model.filterExtensions(event.value);
          }}
        />
        {model.extensionTypeOptions.length > 2 ? (
          <UI.PopUpButton
            label="Extension Type"
            binding={bindings.extensionType}
            value={model.extensionType}
            options={model.extensionTypeOptions.map((type) => ({
              v: type,
              label: type === "All Types" ? "All types" : type,
            }))}
            onChange={(event) => {
              const type = event.value as ExtensionType;
              if (model.extensionTypeOptions.includes(type))
                model.filterExtensions(model.extensionQuery, type);
            }}
          />
        ) : null}
        {/* Every one of them in one place: nothing to choose. */}
        {model.extensionPlaceOptions.length > 2 ? (
          <UI.PopUpButton
            label="Workspace"
            binding={bindings.extensionPlace}
            value={model.extensionPlace}
            options={model.extensionPlaceOptions.map((place) => ({ v: place, label: place }))}
            onChange={(event) => {
              const place = String(event.value);
              if (model.extensionPlaceOptions.includes(place)) model.setExtensionPlace(place);
            }}
          />
        ) : null}
      </div>
      {/* Nothing installed: nothing to filter. */}
      {counts.all > 0 || model.extensionFilter !== "all" ? (
        <div metadata={{ settingsLayout: "line" }}>
          <UI.SegmentedControl
            label="Extension status"
            value={model.extensionFilter}
            options={extensionFilters
              .filter(
                (filter) =>
                  filter !== "attention" ||
                  counts.attention > 0 ||
                  model.extensionFilter === "attention",
              )
              .map((filter) => ({
                id: filter,
                label: extensionFilterLabels[filter],
              }))}
            onChange={(id) => model.setExtensionFilter(id as ExtensionFilter)}
          />
        </div>
      ) : null}
      {/* Full categorized native extension list */}
      {state === "loading" ? (
        <UI.ProgressRow label="Loading extensions…" />
      ) : state === "error" ? (
        <UI.EmptyState
          label="Extensions couldn’t be loaded."
          explanation=""
          action={
            <Button
              label="Try Again"
              disabled={!model.services}
              onClick={() => { void model.perform({ type: "extensions.retry" }); }}
            />
          }
        />
      ) : state === "unavailable" ? (
        <UI.EmptyState label="Extensions are unavailable in this session." explanation="" action={null} />
      ) : (
        <>
          {visibleCategories.length > 0 ? (
            visibleCategories.map((category) => (
              category === "Effects" && model.effectSections.length
                ? <EffectGroups key={category} model={model} binding={bindings?.effectScope} />
                : <ExtensionRows key={category} category={category} model={model} />
            ))
          ) : counts.all > 0 ? (
            <UI.EmptyState
              label="No Results"
              explanation="No extensions match this filter."
              action={null}
            />
          ) : counts.all === 0 ? (
            <UI.EmptyState
              label="No Extensions Yet"
              explanation={model.publication.extensionsEmpty || `There are none on this ${model.publication.drawn ? "computer" : "Mac"}.`}
              action={null}
            />
          ) : null}
        </>
      )}
      <Group title="Store">
        <div
          role="group"
          label="Powermove Store"
          metadata={{ settingsLayout: "row" }}
        >
          <RowCopy
            title="Powermove Store"
            detail="Discover community themes, interface mods, panels, and effects."
          />
          <div metadata={{ settingsLayout: "line" }}>{openStore}</div>
        </div>
      </Group>
    </>
  );
}
/** A version's quiet line: who made it and when, the release it is, and
 * whether the extension is that version now. */
export function versionMeta(
  version: Pick<ExtensionVersion, "author" | "at" | "releases" | "current">,
  now = Date.now(),
  offset: Offset = hostOffset,
): string {
  return [
    version.author,
    version.at ? versionDate(version.at, now, offset) : "",
    ...version.releases.map((release) => `Version ${release}`),
    version.current ? "Current" : "",
  ]
    .filter(Boolean)
    .join(" · ");
}
/** When a version was made: today's by the time, so the latest reads apart
 * from the rest; earlier ones by the date. */
export function versionDate(updatedAt: unknown, now = Date.now(), offset: Offset = hostOffset): string {
  if (typeof updatedAt !== "number" || !Number.isFinite(updatedAt)) return "";
  return daysAgo(updatedAt, now, offset) === 0
    ? `Today, ${clockTime(updatedAt, { hour: "numeric", minute: "2-digit" }, offset)}`
    : clockDate(updatedAt, { month: "short", day: "numeric", year: "numeric" }, offset);
}
/** A search lists at most this many matching rows of a section, so that
 * one letter matching hundreds of commands stays one page the host takes;
 * the rest are counted under them. */
const SEARCH_ROWS = 40;
/** Shortcut rows per commit: a row is about 2.2 KB of ops, keeping a commit
 * well below the host's 1 MiB argument quota while loading the full command
 * list in one commit. */
const SHORTCUT_CHUNK = 280;
function More({ count, title }: { count: number; title: string }) {
  if (count <= 0) return null;
  return (
    <text role="status" metadata={{ settingsLayout: "secondary" }}>
      {`${count} more in ${title}. Keep typing to narrow the search.`}
    </text>
  );
}
/** Settings › Shortcuts' first card as the design has it: Your Changes
 * counts the commands changed, and Import and Export are one row. Other
 * groups pass through. */
function keysCard(
  rows: Row[],
  model: SettingsModel,
): (Row | { share: true })[] {
  const shared = rows.filter((r) => shareShortcuts.includes(r.id));
  const changed =
    model.publication.shortcuts?.rows.filter((r) => r.changed).length ?? 0;
  const out: (Row | { share: true })[] = rows
    .filter((r) => !shareShortcuts.includes(r.id))
    .map((r) =>
      r.id === "shortcuts.resetAll" && changed > 0
        ? {
            ...r,
            detail:
              `${changed} ${changed === 1 ? "command" : "commands"} changed. ${r.detail ?? ""}`.trim(),
          }
        : r,
    );
  if (shared.length) out.push({ share: true });
  return out;
}
/** Import… and Export… in one row (the design's Share Shortcuts). */
function ShareRow({ model }: { model: SettingsModel; key?: string }) {
  const run = (action: string) => {
    void model.perform({ type: "row", id: action, action });
  };
  return (
    <div
      id="settings.row.shortcuts.share"
      role="group"
      label="Share Shortcuts"
      metadata={{ settingsLayout: "row" }}
    >
      <RowCopy
        title="Share Shortcuts"
      />
      <div metadata={{ settingsLayout: "line" }}>
        <Button
          label="Import…"
          disabled={!model.services}
          onClick={() => run("shortcuts.import")}
        />
        <Button
          label="Export…"
          disabled={!model.services}
          onClick={() => run("shortcuts.export")}
        />
      </div>
    </div>
  );
}
function ShortcutKeys({
  row,
  onRecord,
}: {
  row: import("./model").ShortcutRow;
  onRecord: () => void;
}) {
  const keys = row.keys.join("  /  ");
  if (row.fixed)
    return (
      <text
        label={
          row.keys.length
            ? `${row.label}: macOS's key, not assignable`
            : `${row.label}: not assignable`
        }
        metadata={{ settingsLayout: "secondary" }}
      >
        {keys || "—"}
      </text>
    );
  return (
    <UI.PushButton
      label={
        row.recording
          ? "Type a shortcut. Escape cancels."
          : `Change the shortcut for ${row.label}`
      }
      metadata={{
        settingsLayout: row.recording ? "shortcutRecorder" : "shortcutButton",
      }}
      onClick={onRecord}
    >
      {row.recording ? "Type a shortcut…" : keys || "None"}
    </UI.PushButton>
  );
}
/** Settings › Shortcuts: every command with its keys, grouped by
 * its menu, filtered by Search Commands. Pressing a command's keys takes
 * the next key; a key another command has asks first ("press it again to
 * move it here"); Delete takes the key away, Escape keeps the old one. */
function Shortcuts({
  model,
  bindings,
}: {
  key?: number;
  model: SettingsModel;
  bindings: SettingsPanelProps["bindings"];
}) {
  const [filter, setFilter] = useState("");
  const page = model.publication.shortcuts;
  const query = model.query.trim();
  const own = filter.trim().toLocaleLowerCase();
  const matching = (page?.rows ?? []).filter(
    (row) =>
      (!query || model.matches.rows.has(`shortcut.${row.id}`)) &&
      (!own ||
        `${row.label} ${row.menu} ${row.keys.join(" ")}`
          .toLocaleLowerCase()
          .includes(own)),
  );
  const all = query || own ? matching.slice(0, SEARCH_ROWS) : matching;
  // Every command at once is more than one commit may carry (the host's
  // argument quota): the rows arrive a chunk a turn, from the first again
  // whenever the search changes.
  const key = `${query}\u0000${own}`;
  const [shown, setShown] = useState({ key, limit: SHORTCUT_CHUNK });
  const limit = shown.key === key ? shown.limit : SHORTCUT_CHUNK;
  useLayoutEffect(() => {
    // A new search starts from the first chunk, and is remembered even when
    // it fits in one (else its end found the old search's count and sent
    // every row at once).
    if (shown.key !== key) {
      setShown({ key, limit: SHORTCUT_CHUNK });
      return;
    }
    if (limit >= all.length) return;
    const timer = setTimeout(
      () => setShown({ key, limit: limit + SHORTCUT_CHUNK }),
      0,
    );
    return () => clearTimeout(timer);
  }, [key, limit, all.length, shown.key]);
  if (!page) return null;
  const rows = all.slice(0, limit);
  const byMenu = new Map<string, import("./model").ShortcutRow[]>();
  for (const row of rows) {
    let list = byMenu.get(row.menu);
    if (!list) {
      list = [];
      byMenu.set(row.menu, list);
    }
    list.push(row);
  }
  const menus = [...byMenu.keys()];
  const act = (op: "record" | "reset" | "clear", id: string) => {
    void model.perform({ type: "shortcut", op, id });
  };
  const disabled = (id: string) => !model.services || model.pending.has(id);
  const commandRow = (row: import("./model").ShortcutRow) => (
    <div
      key={row.id}
      id={`settings.shortcut.${row.id}`}
      role="group"
      label={row.label}
      metadata={{ settingsLayout: "row" }}
    >
      {/* The command's name takes a click too: it starts listening, as a
       * click on its keys does (the keys stay the keyboard's target). */}
      {row.fixed ? (
        <RowCopy title={row.label} />
      ) : (
        <UI.PushButton
          tabIndex={-1}
          label={row.label}
          metadata={{ settingsLayout: "nameButton" }}
          onClick={() => act("record", row.id)}
        >
          {row.label}
        </UI.PushButton>
      )}
      <div metadata={{ settingsLayout: "line" }}>
        {row.changed && !row.fixed && !row.recording ? (
          <Button
            key="reset"
            label="Reset"
            disabled={disabled(row.id)}
            onClick={() => act("reset", row.id)}
          />
        ) : null}
        <ShortcutKeys row={row} onRecord={() => act("record", row.id)} />
      </div>
      {row.recording && row.asked && (
        <div
          role="status"
          label="Shortcut in use"
          metadata={{ settingsLayout: "error" }}
        >
          {row.asked.menu
            ? `${row.asked.keys} belongs to ${row.asked.other} in the menu bar. Type another, or Esc to cancel.`
            : `${row.asked.keys} is used by ${row.asked.other}. Press it again to move it here, or Esc to cancel.`}
        </div>
      )}
    </div>
  );
  return (
    <>
      {/* Search Commands on its own full-width line, as Mods & Extensions'
       * search; it stays when nothing matches so the search can be cleared. */}
      {bindings.commandSearch ? (
        <div metadata={{ settingsLayout: "line" }}>
          <UI.TextField
            label="Search Commands"
            binding={bindings.commandSearch}
            value={filter}
            metadata={{ placeholder: "Search Commands", search: true, settingsLayout: "filterField" }}
            onInput={(event) => {
              if (typeof event.value === "string") setFilter(event.value);
            }}
          />
        </div>
      ) : null}
      {(menus.length || !own ? menus : [null]).map((menu) => (
        <div
          key={menu ?? "none"}
          role="group"
          label={menu ?? "No Matching Commands"}
          metadata={{ settingsLayout: "group" }}
        >
          <div metadata={{ settingsLayout: "headingLine" }}>
            <text role="heading">{menu ?? "No Matching Commands"}</text>
          </div>
          {menu === null ? null : (
            <UI.FormGroup label={menu}>
              {(byMenu.get(menu) ?? []).map(commandRow)}
            </UI.FormGroup>
          )}
        </div>
      ))}
      {!query && !own && page.conflicts.length > 0 && (
        <Group title="Shared Keys">
          {page.conflicts.map((clash) => (
            <div
              key={clash.chord}
              id={`settings.shared.${clash.chord}`}
              role="group"
              label={clash.keys}
              metadata={{ settingsLayout: "row" }}
            >
              <RowCopy
                title={clash.keys}
                detail={`Tried in this order: ${clash.labels.join(", then ")}.`}
              />
            </div>
          ))}
        </Group>
      )}
      <More count={matching.length - rows.length} title="Shortcuts" />
    </>
  );
}
/** Settings › Project's first card: the poster, the project's name (a
 * picker of the projects open when there are several), its file and Show
 * in Finder. */
function ProjectHeader({ model, bindings, window }: SettingsPanelProps) {
  const project = model.publication.project;
  const header = model.publication.header;
  if (!project || !header) return null;
  const projects = header.projects ?? [];
  const nameRow = model.rows.find((row) => row.id === HEADER_ROW);
  return (
    <UI.FormGroup label="Project">
      <div metadata={{ settingsLayout: "header" }}>
        {header.poster ? (
          <img resource={header.poster} alt={project.name} />
        ) : (
          <div metadata={{ settingsLayout: "poster", symbol: "film" }} />
        )}
        <div metadata={{ settingsLayout: "column" }}>
          {projects.length > 1 && bindings.project ? (
            <div metadata={{ settingsLayout: "line" }}>
              <UI.PopUpButton
                label="Project"
                // The design's pull-down: the project's name, the menu of
                // open projects dropping below it.
                data-pm-variant="pulldown"
                binding={bindings.project}
                value={project.id}
                options={projects.map((p) => ({ v: p.id, label: p.name }))}
                onChange={(event) => {
                  if (typeof event.value === "string")
                    window?.project(event.value);
                }}
              />
            </div>
          ) : (
            <text>{project.name}</text>
          )}
          {header.path ? (
            <text metadata={{ settingsLayout: "path" }}>{header.path}</text>
          ) : null}
        </div>
        {header.path ? (
          <div metadata={{ settingsLayout: "line" }}>
            <Button label="Show in Finder" onClick={() => window?.reveal()} />
          </div>
        ) : null}
      </div>
      {nameRow ? (
        <SettingRow row={{ ...nameRow, detail: undefined }} model={model} />
      ) : null}
    </UI.FormGroup>
  );
}
function SectionContent({
  section,
  model,
  bindings,
  window,
}: SettingsPanelProps & { section: Section }) {
  const copy = sectionCopy[section];
  // Settings › Providers replaces the agent account rows (PM-750): where it
  // shows, their placeholders (no service publishes them) are not listed.
  const replaced = model.availableSections.includes("providers")
    ? new Set(["Subscriptions", "API or Local Model"])
    : new Set<string>();
  const matching = model.rows.filter(
    (row) =>
      row.section === section &&
      !(row.section === "agents" && replaced.has(row.group)) &&
      (!model.query.trim() || model.matches.rows.has(row.id)),
  );
  const searching = !!model.query.trim();
  // The project's name stands in its header card (not while searching,
  // where it is a match like any other row).
  const listed = matching.filter(
    (row) =>
      searching ||
      section !== "project" ||
      !model.publication.header ||
      row.id !== HEADER_ROW,
  );
  const rows = searching ? listed.slice(0, SEARCH_ROWS) : listed;
  const groups = [...new Set(rows.map((row) => row.group))];
  // The recommended model first (Cohere Transcribe 2 Nano, as onboarding lists it), then
  // the rest in catalogue order.
  const speech = model.publication.speech
    .filter(
      (item) =>
        !model.query.trim() || model.matches.rows.has(`speech.${item.id}`),
    )
    .sort((a, b) => Number(!!b.recommended) - Number(!!a.recommended));
  return (
    <div
      id={`settings.section.${section}`}
      role="group"
      label={copy.title}
      metadata={{ settingsLayout: "section" }}
    >
      {/* The toolbar names the section; a search lists several, each
          under its name. */}
      {searching && section !== "extensions" ? <text role="heading">{copy.title}</text> : null}
      {section === "project" && !model.query.trim() ? (
        <ProjectHeader model={model} bindings={bindings} window={window} />
      ) : null}
      {section === "providers" && !searching ? (
        <div metadata={{ settingsLayout: "note" }}>
          <Copy secondary>
            Accounts and API keys used by Powermove’s built-in Agent.
          </Copy>
        </div>
      ) : null}
      {groups.map((group) => (
        <Group
          key={group}
          title={group}
          note={
            !searching && section === "agents" && group === "MCP Server (External Agent Apps)"
              ? "Add Powermove’s MCP server to external agent apps so they can control Powermove. To sign in for Powermove’s built-in Agent, use Providers."
              : undefined
          }
          untitled={
            (model.publication.drawn && group === copy.title) ||
            rows.find((row) => row.group === group)?.label === group
          }
        >
          {keysCard(
            rows.filter((row) => row.group === group),
            model,
          ).map((row) =>
            "share" in row ? (
              <ShareRow key="share" model={model} />
            ) : (
              <SettingRow key={row.id} row={row} model={model} />
            ),
          )}
        </Group>
      ))}
      <More count={listed.length - rows.length} title={copy.title} />
      {section === "transcription" && speech.length > 0 && (
        <Group
          title="Models"
          muted={model.publication.speechLocal === false}
          note={model.publication.speechNote ?? undefined}
        >
          {speech.map((item) => (
            <SpeechRow key={item.id} item={item} model={model} />
          ))}
        </Group>
      )}
      {(section === "interface" || section === "extensions") && (
        <Extensions model={model} bindings={bindings} section={section} />
      )}
      {section === "shortcuts" && (
        <Shortcuts key={model.commandVisit} model={model} bindings={bindings} />
      )}
    </div>
  );
}
export function SettingsPanel({ model, bindings, window }: SettingsPanelProps) {
  const [, update] = useState(0);
  useLayoutEffect(() => model.subscribe(() => update((n) => n + 1)), [model]);
  if (!model.open) return null;
  return (
    <div
      id="settings"
      role="group"
      label="Settings"
      focusScope
      metadata={{
        hostWindow: "settings",
        windowTitle: sectionCopy[model.active].title,
      }}
      onKeyDown={(event) => {
        event.stopPropagation();
        // Native cancellation must already have happened in the shell planner.
        // The frozen v4 contract forbids retroactive JS preventDefault().
        model.key(event);
      }}
    >
      <scroll
        id="settings.detail"
        role="group"
        label={sectionCopy[model.active].title}
      >
        {model.query.trim() && model.matches.count === 0 ? (
          <UI.EmptyState
            label="No Results"
            explanation="Try a different search."
          />
        ) : (
          (model.query.trim()
            ? model.visibleSections
            : model.visibleSections.filter(
                (section) => section === model.active,
              )
          ).map((section) => (
            <SectionContent
              key={section}
              section={section}
              model={model}
              bindings={bindings}
              window={window}
            />
          ))
        )}
      </scroll>
    </div>
  );
}
