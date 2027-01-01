import type { ComponentChildren } from "preact";
import * as UI from "../../src/components";
import { clockDate, clockTime, daysAgo } from "../../src/clock";
import type { ExportModel, QueueJob } from "./model";
import { localWords } from "./spec";
const actionsByStatus = {
  Pending: ["moveUp", "moveDown", "cancel"],
  Rendering: ["cancel"],
  Sending: ["cancel"],
  Interrupted: ["retry", "remove"],
  Failed: ["remove"],
  Done: ["finder", "remove"],
  Cancelled: ["remove"],
} as const;
/** A link's video keeps no place in line: it starts by itself. */
export const jobActions = (status: QueueJob["status"], link = false) =>
  link && status === "Pending" ? (["cancel"] as const) : actionsByStatus[status];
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
        png: "PNG Sequence",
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
  return `${prefix} ${clockTime(at, { hour: "numeric", minute: "2-digit" })}`;
}
const icons = {
  moveUp: ["chevron.up", "Move Up"],
  moveDown: ["chevron.down", "Move Down"],
  cancel: ["xmark", "Cancel"],
  retry: ["arrow.clockwise", "Try Again"],
  finder: ["magnifyingglass", "Show in Finder"],
  remove: ["xmark", "Remove"],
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
  const running = job.status === "Rendering" || job.status === "Sending";
  const name = job.link ?? job.name;
  const status = job.link ? linkStatus[job.status] : job.status;
  const went = job.status === "Failed" || job.status === "Interrupted";
  const filename = job.path.split(/[\\/]/).filter(Boolean).at(-1) ?? job.path;
  // What it is, then how it ended where that isn't plain from its place.
  const details = [
    ...(job.link ? [job.name] : [jobFormat(job), filename]),
    job.link || job.status !== "Done" && !running && job.status !== "Pending" ? status : "",
  ].filter(Boolean).join(" · ") || status;
  const time = jobTime(job.finishedAt);
  const actions = jobActions(job.status, !!job.link).filter(
    (action) => action !== "finder" || Boolean(job.path),
  );
  return (
    <div
      id={`queue.job.${job.id}`}
      role="group"
      label={`${name}, ${status}`}
      metadata={{ settingsLayout: "row" }}
    >
      <div metadata={{ settingsLayout: "copy" }}>
        <text>{name}</text>
        <text title={job.path} metadata={{ settingsLayout: "footer" }}>{details}</text>
        {went && job.error ? (
          <div role="status" label={job.error} metadata={{ settingsLayout: "error" }}>
            {job.error}
          </div>
        ) : null}
      </div>
      <div metadata={{ settingsLayout: "line" }}>
        {running ? (
          <UI.ProgressRow
            id={`queue.bar.${job.id}`}
            label={`${name}, ${Math.round(job.progress * 100)} percent ${job.status === "Sending" ? "uploaded" : "rendered"}`}
            value={job.progress}
          />
        ) : time ? (
          <text
            id={`queue.time.${job.id}`}
            metadata={{ settingsLayout: "secondary" }}
            style={{ whiteSpace: "nowrap" }}
          >
            {time}
          </text>
        ) : null}
        {actions.map((action) => {
          const [symbol, words] = icons[action];
          const label = localWords(words, model.state.system);
          return (
            <UI.PushButton
              key={action}
              id={`queue.${action}.${job.id}`}
              label={`${label} ${name}`}
              title={label}
              disabled={
                (action === "moveUp" && !canMoveUp) ||
                (action === "moveDown" && !canMoveDown)
              }
              metadata={{ settingsLayout: "rowAction", symbol }}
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
/** A card of jobs under its name, and what does something to all of them. */
function Jobs(props: {
  label: string;
  action?: { id: string; label: string; title: string; disabled?: boolean; run: () => void };
  children: ComponentChildren;
}) {
  const { label, action } = props;
  return (
    <div role="group" label={label} metadata={{ settingsLayout: "group" }}>
      <div metadata={{ settingsLayout: "headingLine" }}>
        <text role="heading" metadata={{ settingsLayout: "heading" }}>{label}</text>
        {action ? (
          <UI.PushButton
            id={action.id}
            label={action.label}
            title={action.title}
            disabled={action.disabled}
            onClick={action.run}
          />
        ) : null}
      </div>
      <UI.FormGroup label={label}>{props.children}</UI.FormGroup>
    </div>
  );
}
/** What is left beside the export the sheet is showing. */
export const besideCurrent = (model: ExportModel) =>
  model.activeQueueJobs.filter((job) => job.link || job.status !== "Rendering");
/** What waits, runs and is done, in the form the sheet's settings are in;
 * under an export's own progress, only what is left beside it. */
export function RenderQueue({
  model,
  watch,
  beside = false,
}: {
  model: ExportModel;
  watch: (p: Promise<unknown>) => void;
  beside?: boolean;
}) {
  const jobs = beside ? [] : model.state.queue ?? [];
  const pending = beside ? besideCurrent(model) : model.activeQueueJobs;
  const waiting = pending.filter((job) => job.status === "Pending" && !job.link);
  const firstWaiting = waiting[0]?.id;
  const lastWaiting = waiting.at(-1)?.id;
  const history = jobs
    .filter((j) => j.status === "Done" || j.status === "Failed" || j.status === "Cancelled")
    .sort(
      (a, b) => (b.finishedAt ?? b.id) - (a.finishedAt ?? a.id) || b.id - a.id,
    );
  if (!pending.length && !history.length)
    return (
      <UI.FormGroup label="Queue">
        <div id="export.queue.empty" role="group" label="No exports yet" metadata={{ settingsLayout: "row" }}>
          <div metadata={{ settingsLayout: "copy" }}>
            <text>No exports yet</text>
          </div>
        </div>
      </UI.FormGroup>
    );
  return (
    <div id="export.queue" metadata={{ settingsLayout: "section" }}>
      {pending.length ? (
        <Jobs
          label="Up Next"
          action={beside ? undefined : {
            id: "export.queue.render",
            label: "Render Pending",
            title: "Render pending jobs",
            disabled:
              !waiting.length ||
              pending.some((j) => j.status === "Rendering" && !j.link),
            run: () => watch(model.command("export.queue.render")),
          }}
        >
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
        </Jobs>
      ) : null}
      {history.length ? (
        <Jobs
          label="History"
          action={{
            id: "export.queue.clear",
            label: "Clear",
            title: "Clear finished jobs",
            run: () => watch(model.queueAction(0, "clear")),
          }}
        >
          {history.map((job) => (
            <JobRow key={job.id} job={job} model={model} watch={watch} />
          ))}
        </Jobs>
      ) : null}
    </div>
  );
}
