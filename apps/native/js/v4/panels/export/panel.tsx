import { useLayoutEffect, useReducer } from "preact/hooks";
import type { SurfaceEvent } from "../../src";
import * as UI from "../../src/components";
import { LinkLine } from "./link-page";
import { RenderQueue } from "./queue";
import { ExportModel, progress } from "./model";
import { Settings } from "./settings";
import { kinds } from "./spec";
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
const actions = { ...cluster, flexShrink: 0 } as const;
const detail = {
  color: token("colors.muted"),
  fontSize: token("typography.minimum"),
};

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
export function ExportSheet({ model, anchor }: ExportSheetProps) {
  const [, update] = useReducer((n) => n + 1, 0);
  useLayoutEffect(() => model.subscribe(() => update(null)), [model]);
  const s = model.state;
  const p = s.project;
  if (!p || !model.open || s.run.phase === "cancelled") return null;
  const o = model.options;
  const busy = model.locked;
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
  const rendering = jobs.find((job) => job.status === "Rendering" && !job.link);
  // A link's video goes on by itself and leaves the sheet free.
  const sending = jobs.find((job) => job.link && (job.status === "Rendering" || job.status === "Sending"));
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
            metadata={{
              scrollEdge: "colors.panel",
              rowFloor: jobs.length ? 2 + 2 * Math.min(jobs.length, 4) : 0,
            }}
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
          metadata={{ scrollEdge: "colors.panel" }}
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
              maxHeight: token("metrics.sheet_body_max"),
              overflow: "hidden",
            }}
          >
            <Settings model={model} watch={watch} />
          </scroll>
          {model.linking ? (
            <LinkLine
              model={model}
              summary={summary}
              warns={!!model.planningError || !!blocked}
              watch={watch}
            />
          ) : (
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
              {summary}
            </text>
          )}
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
                  label="Show in Finder"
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
                label={s.send!.waits ? "Sending…" : model.link.to ? `Send V${model.link.to.next}` : "Create Link"}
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
