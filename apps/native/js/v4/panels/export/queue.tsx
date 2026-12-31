import { useState } from "preact/hooks";
import * as UI from "../../src/components";
import { clockDate, clockTime, daysAgo } from "../../src/clock";
import type { ExportModel, QueueJob } from "./model";
import { offMac } from "./spec";
const { token: t } = UI;
const row = {
  display: "flex",
  flexDirection: "row",
  alignItems: "center",
} as const;
const stack = { display: "flex", flexDirection: "column" } as const;
const body = { color: t("colors.text"), fontSize: t("typography.body") };
const sectionLabel = {
  color: t("colors.secondary"),
  fontSize: t("typography.minimum"),
  fontWeight: t("typography.semibold_weight"),
  fontVariantNumeric: "tabular-nums",
};
const caption = { color: t("colors.muted"), fontSize: t("typography.minimum") };
const actionsByStatus = {
  Pending: ["moveUp", "moveDown", "cancel"],
  Rendering: ["cancel"],
  Sending: ["cancel"],
  Interrupted: ["retry", "remove"],
  Failed: ["remove"],
  Done: ["finder", "remove"],
  Cancelled: ["remove"],
} as const;
/** A client's video keeps no place in line: it starts by itself. */
export const jobActions = (status: QueueJob["status"], client = false) =>
  client && status === "Pending" ? (["cancel"] as const) : actionsByStatus[status];
const linkStatus: Record<QueueJob["status"], string> = {
  Pending: "Waiting",
  Rendering: "Rendering",
  Sending: "Uploading",
  Interrupted: "Stopped",
  Done: "Sent",
  Failed: "Failed",
  Cancelled: "Cancelled",
};
export function jobFormat(job: QueueJob) {
  if (job.format === "prores")
    return `ProRes ${({ "422proxy": "422 Proxy", "422lt": "422 LT", "422": "422", "422hq": "422 HQ", "4444": "4444", "4444xq": "4444 XQ" } as Record<string, string>)[job.profile ?? "4444"] ?? ""}`.trim();
  return (
    (
      {
        mp4: "MP4",
        webm: "WebM",
        png: "PNG sequence",
        still: "PNG",
        json: "Project",
      } as Record<string, string>
    )[job.format] ?? job.format
  );
}
export function jobTime(seconds?: number, now = new Date()) {
  if (!seconds) return "";
  const at = seconds * 1000;
  const days = daysAgo(at, now.getTime());
  const prefix =
    days <= 0
      ? "Today"
      : days === 1
        ? "Yesterday"
        : clockDate(at, {
            month: "short",
            day: "numeric",
          });
  return `${prefix} ${clockTime(at, { hour: "2-digit", minute: "2-digit", hour12: false })}`;
}
const icons = {
  moveUp: ["chevron.up", "Move up"],
  moveDown: ["chevron.down", "Move down"],
  cancel: ["xmark", "Cancel"],
  retry: ["arrow.clockwise", "Retry"],
  finder: ["magnifyingglass", "Show in Finder"],
  remove: ["trash", "Remove"],
} as const;
function JobRow({
  job,
  model,
  watch,
  canMoveUp = false,
  canMoveDown = false,
}: {
  key?: number;
  job: QueueJob;
  canMoveUp?: boolean;
  canMoveDown?: boolean;
  model: ExportModel;
  watch: (p: Promise<unknown>) => void;
}) {
  const [hover, setHover] = useState(false);
  const [focus, setFocus] = useState(false);
  const rendering = job.status === "Rendering" || job.status === "Sending";
  const name = job.client ?? job.name;
  const symbol = {
    Pending: "clock",
    Rendering: "",
    Sending: "",
    Interrupted: "pause.circle",
    Done: "checkmark.circle.fill",
    Failed: "exclamationmark.triangle.fill",
    Cancelled: "xmark.circle",
  }[job.status];
  const color =
    job.status === "Done"
      ? "colors.success"
      : job.status === "Failed"
        ? "colors.warning"
        : "colors.muted";
  const filename = job.path.split(/[\\/]/).filter(Boolean).at(-1) ?? job.path;
  const details = job.client
    ? [job.name, job.status === "Interrupted" && job.error ? job.error : linkStatus[job.status]].join(" · ")
    : [jobFormat(job), filename].filter(Boolean).join(" · ");
  const actions = jobActions(job.status, !!job.client).filter(
    (action) => action !== "finder" || Boolean(job.path),
  );
  return (
    <div
      id={`queue.job.${job.id}`}
      role="group"
      label={`${name}, ${job.client ? linkStatus[job.status] : job.status}`}
      title={job.error || job.path}
      onPointerEnter={() => setHover(true)}
      onPointerLeave={() => setHover(false)}
      onFocus={() => setFocus(true)}
      onBlur={(event) =>
        setFocus(
          actions.some(
            (action) => event.value === `queue.${action}.${job.id}`,
          ),
        )
      }
      style={{
        ...row,
        height: t("metrics.export_job_row"),
        minHeight: t("metrics.export_job_row"),
        gap: t("space.md"),
      }}
    >
      <div
        style={{
          ...row,
          justifyContent: "center",
          width: t("metrics.hit"),
          minWidth: t("metrics.hit"),
          flexShrink: 0,
        }}
      >
        {rendering ? (
          <UI.ProgressRow
            id={`queue.ring.${job.id}`}
            label={`${Math.round(job.progress * 100)} percent ${job.status === "Sending" ? "uploaded" : "rendered"}`}
            value={job.progress}
            children={[]}
            metadata={{ pmKit: { queueProgress: "ring" } }}
            style={{
              width: t("metrics.symbol_panel"),
              height: t("metrics.symbol_panel"),
            }}
          />
        ) : (
          <div
            attr={{ symbol }}
            label={job.status}
            style={{
              color: t(color),
              symbolSize: t("metrics.symbol_panel"),
              width: t("metrics.symbol_panel"),
              height: t("metrics.symbol_panel"),
            }}
          />
        )}
      </div>
      <div style={{ ...stack, flexGrow: 1, flexShrink: 1, overflow: "hidden" }}>
        <text
          style={{
            ...body,
            whiteSpace: "nowrap",
            overflow: "hidden",
            textOverflow: "ellipsis",
          }}
        >
          {name}
        </text>
        <text
          title={job.path}
          style={{
            ...caption,
            whiteSpace: "nowrap",
            overflow: "hidden",
            textOverflow: "ellipsis",
          }}
        >{job.status === "Interrupted" && !job.client ? "Interrupted" : details || job.status}</text>
      </div>
      {rendering ? (
        <div style={{ ...row, gap: t("space.sm"), flexShrink: 0 }}>
          <UI.ProgressRow
            id={`queue.bar.${job.id}`}
            label={`${name} progress`}
            value={job.progress}
            children={[]}
            metadata={{ pmKit: { queueProgress: "bar" } }}
            style={{
              width: t("metrics.export_job_progress_width"),
              height: t("metrics.export_job_progress_height"),
            }}
          />
          <text
            style={{ ...caption, fontVariantNumeric: "tabular-nums" }}
          >{`${Math.round(job.progress * 100)} %`}</text>
        </div>
      ) : (
        <text
          id={`queue.time.${job.id}`}
          style={{
            ...caption,
            fontVariantNumeric: "tabular-nums",
            whiteSpace: "nowrap",
          }}
        >
          {jobTime(job.finishedAt)}
        </text>
      )}
      <div style={{ ...row, flexShrink: 0, opacity: hover || focus || job.status === "Interrupted" ? 1 : 0 }}>
        {actions.map((action) => {
          const [symbol, words] = icons[action];
          const label = model.state.system === "linux" ? offMac(words) : words;
          return (
            <UI.ToolbarItem
              key={action}
              id={`queue.${action}.${job.id}`}
              label={`${label} ${name}`}
              title={label}
              disabled={
                (action === "moveUp" && !canMoveUp) ||
                (action === "moveDown" && !canMoveDown)
              }
              attr={{ symbol }}
              metadata={{ pmKit: { recipe: "icon_button" } }}
              style={{
                width: t("metrics.hit"),
                height: t("metrics.hit"),
                symbolSize: t("metrics.symbol_inline"),
              }}
              onClick={() =>
                watch(
                  action === "finder"
                    ? model.command("export.queue.finder", { id: job.id })
                    : model.queueAction(job.id, action),
                )
              }
            />
          );
        })}
      </div>
    </div>
  );
}
export function RenderQueue({
  model,
  watch,
}: {
  model: ExportModel;
  watch: (p: Promise<unknown>) => void;
}) {
  const jobs = model.state.queue ?? [];
  const pending = model.activeQueueJobs;
  const waiting = pending.filter((job) => job.status === "Pending" && !job.client);
  const firstWaiting = waiting[0]?.id;
  const lastWaiting = waiting.at(-1)?.id;
  const history = jobs
    .filter((j) => j.status === "Done" || j.status === "Failed" || j.status === "Cancelled")
    .sort(
      (a, b) => (b.finishedAt ?? b.id) - (a.finishedAt ?? a.id) || b.id - a.id,
    );
  if (!pending.length && !history.length)
    return (
      <UI.EmptyState
        id="export.queue.empty"
        label="No exports yet"
        explanation=""
        compact
      />
    );
  return (
    <div id="export.queue" style={{ ...stack, gap: t("space.lg") }}>
      {pending.length ? (
        <div role="group" label="Queue" style={stack}>
          <div
            style={{
              ...row,
              justifyContent: "space-between",
              height: t("metrics.hit"),
              marginBottom: t("space.xs"),
            }}
          >
            <text id="export.queue.pending-count" style={sectionLabel}>{`Queue · ${pending.length}`}</text>
            <UI.PushButton
              id="export.queue.render"
              label="Render Pending"
              title="Render pending jobs"
              disabled={
                !waiting.length ||
                pending.some((j) => j.status === "Rendering" && !j.client)
              }
              style={{
                fontSize: t("typography.minimum"),
                height: t("metrics.hit"),
              }}
              onClick={() => watch(model.command("export.queue.render"))}
            />
          </div>
          {pending.map((job) => (
            <JobRow
              key={job.id}
              job={job}
              model={model}
              watch={watch}
              canMoveUp={job.id !== firstWaiting}
              canMoveDown={job.id !== lastWaiting}
            />
          ))}
        </div>
      ) : null}
      {history.length ? (
        <div role="group" label="History" style={stack}>
          <div
            style={{
              ...row,
              justifyContent: "space-between",
              height: t("metrics.hit"),
              marginBottom: t("space.xs"),
            }}
          >
            <text style={sectionLabel}>History</text>
            <UI.ToolbarItem
              id="export.queue.clear"
              label="Clear"
              title="Clear finished jobs"
              disabled={!history.length}
              style={{ fontSize: t("typography.minimum") }}
              onClick={() => watch(model.queueAction(0, "clear"))}
            >
              Clear
            </UI.ToolbarItem>
          </div>
          {history.map((job) => (
            <JobRow key={job.id} job={job} model={model} watch={watch} />
          ))}
        </div>
      ) : null}
    </div>
  );
}
