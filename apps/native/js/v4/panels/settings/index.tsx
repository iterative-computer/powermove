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
  SettingsModel,
  type Extension,
  type ExtensionCategory,
  type ExtensionVersion,
  type ExtensionFilter,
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
  "modelPartOrganizer",
  "speech.onImport",
  "cloud-media",
  "media.proxyCreate",
  "media.renderLimit",
  "media.cacheLimit",
  "media.clear",
  "media.folders",
  "project.colorDepth",
  "project.masteringPeak",
  "memory.enabled",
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
const READINGS = new Set(["media.used", "account.choose"]);
/** Visual choices the window shows as rendered previews (Settings' visual
 *  picker), named by what each option previews. */
const PICKERS: Record<string, string> = {
  appearance: "appearance",
  "open-projects-in": "projects",
};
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
  // Settings › Providers on Free: the plans are on Settings › Account.
  if (row.control === "action" && row.action === "settings.show-account")
    return (
      <Button
        label={row.actionLabel!}
        disabled={disabled}
        onClick={() => model.select("account")}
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
  // Free: each plan card carries its own action (PlanPicker); the row
  // has none.
  if (row.control === "plans") return null;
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
/** The plan Settings › Account's picker has chosen: the person's choice,
 *  else the first offered. */
/** Free and the plans the backend offers, as the website's cards in
 *  Settings' visual picker; a plan card's button opens Checkout for it. */
function PlanPicker({ row, model }: { row: Row; model: SettingsModel }) {
  const options = row.options ?? [];
  return (
    <UI.SegmentedControl
      label="Plans"
      disabled={row.disabled || row.busy}
      attr={{ "aria-description": row.detail ?? "" }}
      metadata={{ picker: "plans" }}
      value=""
      options={options.map((o) => ({ id: String(o.v), label: o.label }))}
      onChange={(id) => {
        if (id === "free" || !row.action) return;
        void model.perform({ type: "row", id: row.id, action: row.action, plan: id });
      }}
    />
  );
}
function RowCopy({
  title,
  detail,
  help,
  muted,
  children,
}: {
  title: string;
  detail?: string;
  /** The row isn't in use (a speech model under Cloud): its title quiet. */
  muted?: boolean;
  /** The detail explains the row: the window shows it on request (ⓘ)
   *  rather than under the title. */
  help?: boolean;
  children?: ComponentChildren;
}) {
  return (
    <div metadata={{ settingsLayout: "copy" }}>
      {muted ? (
        <text metadata={{ settingsLayout: "mutedHeading" }}>{title}</text>
      ) : (
        <text>{title}</text>
      )}
      {detail && (
        <text metadata={{ settingsLayout: help ? "help" : "footer" }}>
          {detail}
        </text>
      )}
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
  note,
  children,
}: {
  /** Where Settings can be opened scrolled to (settings.section.…). */
  id?: string;
  title: string;
  symbol?: string;
  muted?: boolean;
  /** The card's one row says what the title would (Appearance). */
  untitled?: boolean;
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
      metadata={{ settingsLayout: "row", ...(agentApp && { agentApp }) }}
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
        <RowControl row={row} model={model} nowrapStatus={Boolean(agentApp)} />
      </div>
      {row.control === "plans" && row.options?.length ? (
        <PlanPicker row={row} model={model} />
      ) : null}
      {/* This month's credits (Settings › Account): a meter of what is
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
            <Button
              label="Retry"
              disabled={disabled}
              onClick={() => act("retry")}
            />
          </>
        )}
      </div>
    </div>
  );
}
const extensionSymbols: Record<ExtensionCategory, string> = {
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
  key?: ExtensionCategory;
  category: ExtensionCategory;
  model: SettingsModel;
}) {
  const { rows, range, anchorId } = model.extensionList(category);
  const open = model.extensionGroupOpen(category);
  const attention = rows.filter((item) => item.attention).length;
  const countLabel = `${rows.length} ${rows.length === 1 ? "extension" : "extensions"}`;
  return (
    <div role="group" label={category} metadata={{ settingsLayout: "group" }}>
      <UI.FormGroup label={category}>
        <UI.PushButton
          id={`settings.extensions.toggle.${category}`}
          label={`${category}, ${countLabel}`}
          attr={{ "aria-expanded": open }}
          metadata={{
            settingsLayout: "disclosureRow",
            symbol: extensionSymbols[category],
            title: category,
            count: rows.length,
            expanded: open,
            ...(attention > 0 ? { attention } : {}),
          }}
          onClick={() => model.setExtensionGroupOpen(category, !open)}
        >
          {`${category} · ${rows.length}`}
        </UI.PushButton>
        {open ? (
          <virtual-list
            id={`settings.extensions.${category}`}
            role="list"
            label={category}
            count={rows.length}
            range={range}
            metadata={{
              rowCount: rows.length,
              rowFloor: Math.min(rows.length, 40),
              // A row is a name over one secondary line: 44pt.
              rowHeight: 44,
              rowHeightToken: "metrics.form_row",
              anchorId: anchorId ?? "",
            }}
            onRangeChange={(event) => {
              if (event.range)
                model.viewport(category, event.range[0], event.range[1] - event.range[0]);
            }}
          >
            {rows.slice(...range).map((item) => {
              // A Store extension says what it does, else who made it.
              const subtitle = item.store
                ? item.about || item.author || ""
                : [item.author, item.source].filter(Boolean).join(" · ");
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
                    extensionCategory: category,
                    ...(item.store ? { extensionArt: item.id } : {}),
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
      </UI.FormGroup>
    </div>
  );
}
function Extensions({ model, bindings }: SettingsPanelProps) {
  const detail = model.detail;
  // Its page as every Settings page: named groups, each a card of rows.
  if (detail) {
    const detailBadge = detail.name.trim().slice(0, 1).toUpperCase() || "E";
    const detailMeta = [detail.author, detail.source, detail.type]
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
            label="Extensions"
            metadata={{ settingsLayout: "backButton", symbol: "chevron.left" }}
            onClick={() => model.closeDetail()}
          >
            Extensions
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
          </div>
        </Group>
        <Group title="Details">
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
          <div role="group" label="Files" metadata={{ settingsLayout: "row" }}>
            <RowCopy title="Files" detail={detail.files.join("\n")} />
            <div metadata={{ settingsLayout: "line" }}>
              <Button
                label="Show in Finder"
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
        </Group>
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
  const modState = model.publication.interfaceMods ?? {
    revision: 0,
    activeName: "Default Powermove",
    activeSubtitle: "Default Powermove appearance",
    hasMods: false,
    accent: "#FF7614",
    windowBg: "#161618",
    panelBg: "#242428",
    flatChrome: false,
    mods: [],
  };
  const q = (model.extensionQuery || model.query).trim().toLocaleLowerCase();
  const interfaceMods = modState.mods.filter(
    (m) =>
      !q ||
      `${m.name} ${m.subtitle} ${m.id} ${m.kind}`.toLocaleLowerCase().includes(q),
  );
  const visibleCategories = model.categories;
  const showInterfaceModsList = interfaceMods.length > 0;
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
          <text role="heading" metadata={{ settingsLayout: "heading" }}>Mods &amp; Extensions</text>
        </div>
      ) : null}
      {/* Search on its own full-width line, the type beside it; the status
          filter under them, quiet: the list shows what is there. "Needs Attention"
          appears only while something does. */}
      <div metadata={{ settingsLayout: "line" }}>
        <UI.TextField
          label="Search mods & extensions"
          binding={bindings.extensionSearch}
          value={model.extensionQuery}
          metadata={{
            placeholder: "Search mods & extensions",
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
      {/* Interface Mods collapsible disclosure group (matches extension categories) */}
      {showInterfaceModsList ? (() => {
        const modsOpen = model.interfaceModsGroupOpen();
        const modCountLabel = `${interfaceMods.length} ${interfaceMods.length === 1 ? "mod" : "mods"}`;
        return (
          <div role="group" label="Interface Mods" metadata={{ settingsLayout: "group" }}>
            <UI.FormGroup label="Interface Mods">
              <UI.PushButton
                id="settings.extensions.toggle.Interface Mods"
                label={`Interface Mods, ${modCountLabel}`}
                attr={{ "aria-expanded": modsOpen }}
                metadata={{
                  settingsLayout: "disclosureRow",
                  symbol: "slider.horizontal.3",
                  title: "Interface Mods",
                  count: interfaceMods.length,
                  expanded: modsOpen,
                }}
                onClick={() => model.setInterfaceModsGroupOpen(!modsOpen)}
              >
                {`Interface Mods · ${interfaceMods.length}`}
              </UI.PushButton>
              {modsOpen
                ? interfaceMods.map((mod) => (
                    <div
                      key={`mod:${mod.id}`}
                      id={`settings.modrow.${mod.id}`}
                      role="group"
                      label={mod.name}
                      metadata={{ settingsLayout: "row" }}
                    >
                      <RowCopy title={mod.name} detail={mod.subtitle} />
                      <UI.Switch
                        binding={`settings.mods.toggle.${mod.id}`}
                        disabled={!model.services || model.pending.has(mod.id)}
                        label={mod.name}
                        value={mod.enabled}
                        onChange={(event) => {
                          if (typeof event.value === "boolean") {
                            void model.perform({
                              type: "mod.toggle",
                              id: mod.id,
                              enabled: event.value,
                            });
                          }
                        }}
                      />
                    </div>
                  ))
                : null}
            </UI.FormGroup>
          </div>
        );
      })() : null}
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
              <ExtensionRows key={category} category={category} model={model} />
            ))
          ) : !showInterfaceModsList && counts.all > 0 ? (
            <UI.EmptyState
              label="No Results"
              explanation="No extensions match this filter."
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
/** In the order agents are given them (PROJECT MEMORY). */
const memoryGroups = [
  ["goal", "Goal"],
  ["constraint", "Rules"],
  ["open", "Open Items"],
  ["fact", "Facts"],
  ["decision", "Decisions"],
  ["feedback", "Feedback"],
  ["rejected", "Rejected Ideas"],
] as const;
/** A version's quiet line: who made it and when, the release it is, and
 * whether the extension is that version now. */
export function versionMeta(
  version: Pick<ExtensionVersion, "author" | "at" | "releases" | "current">,
  now = Date.now(),
  offset: Offset = hostOffset,
): string {
  return [
    version.author,
    noteDate(version.at, now, offset),
    ...version.releases.map((release) => `Version ${release}`),
    version.current ? "Current" : "",
  ]
    .filter(Boolean)
    .join(" · ");
}
/** When a note was kept: today's by the time, so the one an agent just kept
 * reads apart from the rest; earlier ones by the date. */
export function noteDate(updatedAt: unknown, now = Date.now(), offset: Offset = hostOffset): string {
  if (typeof updatedAt !== "number" || !Number.isFinite(updatedAt)) return "";
  return daysAgo(updatedAt, now, offset) === 0
    ? `Today, ${clockTime(updatedAt, { hour: "numeric", minute: "2-digit" }, offset)}`
    : clockDate(updatedAt, { month: "short", day: "numeric", year: "numeric" }, offset);
}
/** A note's quiet line: who kept it and when, resolved, and whether the
 * turn whose Remembered row opened Settings kept it. */
export function noteMeta(
  note: { author: string; resolved: boolean },
  date: string,
  keptThisTurn: boolean,
): string {
  return [
    note.author === "user" ? "You" : "Agent",
    date,
    note.resolved ? "Resolved" : "",
    keptThisTurn ? "Kept in this turn" : "",
  ]
    .filter(Boolean)
    .join(" · ");
}
function MemoryNotes({ model }: { model: SettingsModel }) {
  const memory = model.publication.memory;
  if (!memory) return null;
  const query = model.query.trim().toLocaleLowerCase();
  const matches = memory.entries.filter(
    (note) =>
      !query ||
      `${note.text} ${note.why ?? ""} ${note.kind}`
        .toLocaleLowerCase()
        .includes(query),
  );
  if (!memory.entries.length)
    return (
      <Group title="Notes">
        <div
          role="group"
          label="No Notes Yet"
          metadata={{ settingsLayout: "row" }}
        >
          <RowCopy
            title="No Notes Yet"
            detail="When an agent keeps a goal, rule, fact or decision for this project, it will show up here."
          />
        </div>
      </Group>
    );
  const kept = new Set(memory.keptNotes ?? []);
  const groups = memoryGroups.map(([kind, title]) => ({
    kind,
    title,
    notes: matches
      .filter((note) => note.kind === kind)
      .sort((a, b) => (b.updatedAt ?? 0) - (a.updatedAt ?? 0)),
  }));
  // The note the window scrolls to (`scrollTo("kept")`): the first one kept.
  const first = groups.flatMap((group) => group.notes).find((note) => kept.has(note.id));
  return (
    <>
      {groups.map(({ kind, title, notes }) => {
        if (!notes.length) return null;
        return (
          <Group key={kind} title={title} muted={!memory.enabled}>
            {notes.map((note, index) => {
              const date = noteDate(note.updatedAt);
              const meta = noteMeta(note, date, kept.has(note.id));
              const anchor = note === first ? { id: "settings.section.kept" } : {};
              const copy = (
                <>
                  <text>{note.text}</text>
                  {note.why && (
                    <text metadata={{ settingsLayout: "secondary" }}>{note.why}</text>
                  )}
                  <text
                    metadata={{
                      settingsLayout: "secondary",
                      ...(note.resolved ? { symbol: "checkmark.circle" } : {}),
                    }}
                  >
                    {meta}
                  </text>
                </>
              );
              // A note can be forgotten here once the host takes it
              // (`memory.forget`): a row, its words over its reason, with
              // Forget at the trailing edge.
              return memory.forget ? (
                <div
                  key={`${kind}.${index}`}
                  {...anchor}
                  role="group"
                  label={note.text}
                  metadata={{ settingsLayout: "row" }}
                >
                  {/* Its words wrap (three lines at most) and Forget keeps its width. */}
                  <div metadata={{ settingsLayout: "copy", wrapTitle: 3 }}>{copy}</div>
                  <Button
                    label="Forget"
                    accessibilityLabel={`Forget ${note.text}`}
                    disabled={!model.services}
                    onClick={() =>
                      void model.perform({ type: "row", id: "memory.forget", action: note.id })
                    }
                  />
                </div>
              ) : (
                <div
                  key={`${kind}.${index}`}
                  {...anchor}
                  role="group"
                  label={note.text}
                  metadata={{ settingsLayout: "note" }}
                >
                  {copy}
                </div>
              );
            })}
          </Group>
        );
      })}
    </>
  );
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
  const shared = rows.filter((r) => SHARE.includes(r.id));
  const changed =
    model.publication.shortcuts?.rows.filter((r) => r.changed).length ?? 0;
  const out: (Row | { share: true })[] = rows
    .filter((r) => !SHARE.includes(r.id))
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
const SHARE = ["shortcuts.import", "shortcuts.export"];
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
          id={section === "project" && group === "Project Memory" ? "settings.section.memory" : undefined}
          title={group}
          note={
            !searching && section === "agents" && group === "MCP Server (External Agent Apps)"
              ? "Add Powermove’s MCP server to external agent apps so they can control Powermove. To sign in for Powermove’s built-in Agent, use Providers."
              : undefined
          }
          untitled={
            rows.filter((row) => row.group === group).length === 1 &&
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
      {section === "project" && <MemoryNotes model={model} />}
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
      {section === "extensions" && (
        <Extensions model={model} bindings={bindings} />
      )}
      {section === "shortcuts" && (
        <Shortcuts model={model} bindings={bindings} />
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
