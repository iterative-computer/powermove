/**
 * The Changes card: every agent turn that changed the project ends with
 * one (pm-panel-agentpanel `changes`). Where the edits landed on a mini
 * timeline of the composition (the turn's strips ringed in accent), one row
 * per changed layer, and Play Changes, Before / After and the turn's own
 * Undo. A row under the pointer rings its layer on the timeline too. In
 * history a card is one line, "<undo step> · <clip> · N changes · Undo",
 * and "undone · Redo" once it is taken back.
 */
import * as UI from "../../src/components";
import type { Action, ChangeCard, ChangeRow, ChangeSpan, Snapshot } from "./contract";
import type { Entry, Message } from "./present";

const t = UI.token;
type Send = (action: Action) => unknown;
type Style = Record<string, string | number | null | { token: string }>;

const row: Style = { display: "flex", flexDirection: "row", alignItems: "center" };
const column: Style = { display: "flex", flexDirection: "column" };
const shrink: Style = { flexShrink: 1, overflow: "hidden", whiteSpace: "nowrap", textOverflow: "ellipsis" };
const target: Style = { minWidth: t("metrics.hit"), minHeight: t("metrics.hit") };
const body: Style = { fontSize: t("typography.body"), lineHeight: t("typography.reading_leading") };
const ink: Style = { ...body, color: t("colors.text") };
const muted: Style = { ...body, color: t("colors.muted") };
const secondary: Style = { ...body, color: t("colors.secondary") };
const numbers: Style = { fontVariantNumeric: "tabular-nums", flexShrink: 0 };

/** m:ss */
export function timecode(seconds: number) {
  const s = Math.floor(Math.max(0, seconds) + 1e-6);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}
export function range(r: { from: number; to: number }) {
  return `${timecode(r.from)}–${timecode(Math.max(r.to, r.from))}`;
}
/** "3 changes" */
export function counted(n: number) {
  return `${n} ${n === 1 ? "change" : "changes"}`;
}
/** What a row says changed: "added · Added Blur" reads "added · Blur". */
export function changeWords(r: ChangeRow) {
  if (r.kind === "removed") return "removed";
  if (r.kind === "added")
    return ["added", ...r.lines.map((l) => l.replace(/^Added /, ""))].join(" · ");
  return r.lines.length ? r.lines.join(" · ") : "changed";
}
/** The clip a one-line card names: the one layer it changed, else its first. */
export function clipName(card: ChangeCard) {
  return card.rows[0]?.name ?? "";
}

/**
 * The Undo a turn's row can offer ("Undo It" on a stopped turn): its
 * `undoTurn` action while run `runId`'s Changes card is in the project and
 * its own step can still be taken back, else `null`.
 */
export function undoTurnAction(s: Pick<Snapshot, "changes">, runId: string | null | undefined) {
  const card = runId ? s.changes?.find((c) => c.runId === runId) : undefined;
  return card && card.state === "applied" && card.canUndo
    ? ({ type: "undoTurn", runId: card.runId } as const)
    : null;
}

/** The run a message's work came from. */
function runsOf(m: Message): string[] {
  return m.steps.flatMap((step) => {
    const run = step.trace?.runId;
    return typeof run === "string" && run ? [run] : [];
  });
}
function entryRuns(e: Entry): string[] {
  const any = e as Entry & { items?: Message[]; message?: Message };
  return [...(any.items ?? []), ...(any.message ? [any.message] : [])].flatMap(runsOf);
}
const isPrompt = (e: Entry) => {
  const m = (e as Entry & { message?: Message }).message;
  return e.kind === "message" && !!m && m.role === "user" && !m.steering;
};

export interface Placed {
  card: ChangeCard;
  /** The latest turn's card, still in the project: shown whole. */
  whole: boolean;
}
/**
 * Where each card stands: after the last entry of the turn whose work names
 * its run (its reply, or what it kept). The running turn has none yet.
 */
export function placeChanges(list: Entry[], s: Snapshot): Map<string, Placed[]> {
  const out = new Map<string, Placed[]>();
  const cards = s.changes ?? [];
  if (!cards.length) return out;
  const byRun = new Map(cards.map((c) => [c.runId, c]));
  const turns: { last: string; cards: ChangeCard[] }[] = [];
  let runs: string[] = [];
  let last: string | undefined;
  const flush = () => {
    if (last !== undefined) {
      const found = [...new Set(runs)].flatMap((r) => (byRun.has(r) ? [byRun.get(r)!] : []));
      turns.push({ last, cards: found });
    }
    runs = [];
    last = undefined;
  };
  for (const e of list) {
    if (isPrompt(e)) flush();
    if (e.kind === "working") continue;
    runs.push(...entryRuns(e));
    last = e.key;
  }
  flush();
  const running = s.runId !== null;
  if (running) turns.pop();
  const latest = turns.length - 1;
  turns.forEach((turn, i) => {
    if (!turn.cards.length) return;
    out.set(
      turn.last,
      turn.cards.map((card, j) => ({
        card,
        whole: i === latest && j === turn.cards.length - 1 && card.state === "applied",
      })),
    );
  });
  return out;
}

function Swatch({ label }: { label: string }) {
  return (
    <div
      role="presentation"
      style={{
        width: t("metrics.symbol_inline"),
        height: t("metrics.symbol_inline"),
        flexShrink: 0,
        borderRadius: t("radius.xs"),
        background: t(`colors.labels.${label}`),
      }}
    />
  );
}

/** A lane as proportional pieces: the gaps and strips along it, each as
 * long as its seconds (flex factors, so no point size is invented). */
export function laneParts(lane: ChangeSpan[], duration: number) {
  const parts: { span: ChangeSpan | null; seconds: number }[] = [];
  let at = 0;
  for (const span of [...lane].sort((a, b) => a.from - b.from)) {
    const from = Math.min(Math.max(span.from, at), duration);
    const to = Math.min(Math.max(span.to, from), duration);
    if (from > at) parts.push({ span: null, seconds: from - at });
    if (to > from) parts.push({ span, seconds: to - from });
    at = to;
  }
  if (duration > at) parts.push({ span: null, seconds: duration - at });
  return parts;
}
/** The composition's lanes, each strip where it sits in its swatch: the
 * turn's full height and ringed in accent, the rest a quiet line. */
function MiniTimeline({ card }: { card: ChangeCard }) {
  return (
    <div
      role="img"
      label={`Where the changes landed, of ${timecode(card.duration)}`}
      style={{
        ...column,
        gap: t("space.hair"),
        padding: t("space.xs"),
        background: t("colors.field"),
        borderRadius: t("metrics.inner_radius"),
      }}
    >
      {card.lanes.map((lane, i) => (
        <div key={i} role="presentation" style={{ ...row, gap: t("metrics.border"), height: t("space.sm") }}>
          {laneParts(lane, card.duration).map(({ span, seconds }, j) => (
            <div
              key={span ? span.layerId : `gap-${j}`}
              role="presentation"
              style={{
                flexGrow: seconds,
                flexShrink: 1,
                minWidth: 0,
                ...(span
                  ? {
                      height: span.changed ? t("space.sm") : t("space.hair"),
                      borderRadius: t("radius.xs"),
                      background: t(`colors.labels.${span.label}`),
                      ...(span.changed
                        ? { borderWidth: t("metrics.border"), borderColor: t("colors.accent") }
                        : {}),
                    }
                  : {}),
              }}
            />
          ))}
        </div>
      ))}
      <div style={{ ...row, justifyContent: "space-between" }}>
        {[0, 0.5, 1].map((f) => (
          <text key={f} style={{ ...muted, ...numbers, fontSize: t("typography.minimum") }}>
            {timecode(card.duration * f)}
          </text>
        ))}
      </div>
    </div>
  );
}

function ChangeLine({ card, r, send }: { key?: string; card: ChangeCard; r: ChangeRow; send: Send }) {
  const words = changeWords(r);
  return (
    <div
      role="listitem"
      label={`${r.name}, ${words}, ${range(r)}`}
      onPointerEnter={() => send({ type: "hoverChange", runId: card.runId, layerId: r.layerId })}
      onPointerLeave={() => send({ type: "hoverChange", runId: card.runId, layerId: null })}
      metadata={{ hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
      style={{
        ...column,
        justifyContent: "center",
        minHeight: t("metrics.hit"),
        paddingTop: t("space.xs"),
        paddingBottom: t("space.xs"),
        paddingLeft: t("space.sm"),
        paddingRight: t("space.sm"),
        borderRadius: t("metrics.inner_radius"),
      }}
    >
      {/* The layer's name has its line to itself; what changed and when
          read under it, so a narrow dock cuts neither. */}
      <div style={{ ...row, gap: t("metrics.text_padding") }}>
        <Swatch label={r.label} />
        <text style={{ ...ink, ...shrink, fontWeight: t("typography.medium_weight") }}>
          {r.name}
        </text>
      </div>
      <div style={{ ...row, gap: t("metrics.text_padding") }}>
        <div role="presentation" style={{ width: t("metrics.symbol_inline"), flexShrink: 0 }} />
        {/* At the dock's floor what changed wraps rather than cuts. */}
        <text style={{ ...muted, flexShrink: 1, minWidth: 0 }}>{sentence(words)}</text>
        <div style={{ flexGrow: 1, minWidth: t("metrics.gap") }} />
        <text style={{ ...muted, ...numbers, flexShrink: 0 }}>{range(r)}</text>
      </div>
    </div>
  );
}
/** Sentence case; a wrap falls after a "·", never before it. */
const sentence = (s: string) => s.replace(/^./, (c) => c.toUpperCase()).replace(/ · /g, "\u00a0· ");

const MOST_ROWS = 6;
const control: Style = { borderRadius: t("radius.xs") };

/** The latest turn's card, whole. */
function WholeCard({ card, send }: { card: ChangeCard; send: Send }) {
  const shown = card.rows.slice(0, MOST_ROWS);
  const more = card.rows.length - shown.length;
  return (
    <div
      role="group"
      label={`${counted(card.rows.length)}, one undo step, ${card.label}`}
      style={{
        ...column,
        gap: t("metrics.text_padding"),
        padding: t("metrics.inset"),
        background: t("colors.panel_secondary"),
        borderRadius: t("metrics.panel_radius"),
        borderWidth: t("metrics.border"),
        borderColor: t("colors.hairline"),
      }}
    >
      <div style={{ ...row, gap: t("metrics.text_padding"), paddingLeft: t("space.xs") }}>
        <div
          metadata={{ symbol: "square.3.layers.3d" }}
          style={{ color: t("colors.secondary"), symbolSize: t("metrics.symbol_inline"), flexShrink: 0 }}
        />
        <text style={{ ...ink, flexShrink: 0, fontWeight: t("typography.semibold_weight") }}>
          {counted(card.rows.length)}
        </text>
        {/* The reply names the undo step and Undo takes it back whole: the
            header says only how much changed, so it reads in a narrow dock. */}
        <div style={{ flexGrow: 1, minWidth: t("metrics.gap") }} />
        {card.canUndo && (
          <UI.PushButton
            label="Undo"
            style={{ ...control, flexShrink: 0 }}
            onClick={() => send({ type: "undoTurn", runId: card.runId })}
          />
        )}
      </div>
      <MiniTimeline card={card} />
      <div role="list" label="Changes" style={{ ...column, gap: t("space.hair") }}>
        {shown.map((r) => (
          <ChangeLine key={r.layerId} card={card} r={r} send={send} />
        ))}
        {more > 0 && (
          <text style={{ ...muted, paddingLeft: t("space.sm") }}>{`${more} more`}</text>
        )}
      </div>
      <div style={{ ...row, flexWrap: "wrap", gap: t("metrics.text_padding") }}>
        <UI.PushButton
          label={card.review === "playing" ? "Stop" : "Play Changes"}
          style={control}
          onClick={() => send({ type: "playChanges", runId: card.runId })}
        />
        <UI.PushButton
          label={card.review === "before" ? "Before…" : card.review === "after" ? "After…" : "Before / After"}
          style={control}
          onClick={() => send({ type: "compareChanges", runId: card.runId })}
        />
      </div>
    </div>
  );
}

/** An earlier turn's card, or one taken back: one line. */
function CardLine({ card, send }: { card: ChangeCard; send: Send }) {
  const undone = card.state === "undone";
  const action = undone ? (card.canRedo ? "Redo" : null) : card.canUndo ? "Undo" : null;
  const detail = undone ? "undone" : `${clipName(card)} · ${counted(card.rows.length)}`;
  return (
    <div
      role="group"
      label={`${card.label || "Agent edits"}, ${detail}`}
      style={{
        ...row,
        gap: t("metrics.text_padding"),
        height: t("metrics.hit"),
        paddingLeft: t("space.sm"),
        paddingRight: t("space.xs"),
        background: t("colors.panel_secondary"),
        borderRadius: t("metrics.inner_radius"),
      }}
    >
      <div
        metadata={{ symbol: "square.3.layers.3d" }}
        style={{ color: t("colors.muted"), symbolSize: t("metrics.symbol_inline"), flexShrink: 0 }}
      />
      <text style={{ ...(undone ? muted : ink), ...shrink, fontWeight: t("typography.medium_weight") }}>
        {card.label || "Agent edits"}
      </text>
      <text style={{ ...muted, ...shrink }}>{detail}</text>
      <div style={{ flexGrow: 1, minWidth: t("metrics.gap") }} />
      {action && (
        <button
          id={`changes-${action.toLowerCase()}-${card.runId}`}
          role="button"
          label={`${action} ${card.label || "the agent's edits"}`}
          tabIndex={0}
          onClick={() => send({ type: undone ? "redoTurn" : "undoTurn", runId: card.runId })}
          metadata={{ hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
          style={{
            ...target,
            ...row,
            justifyContent: "center",
            paddingLeft: t("space.sm"),
            paddingRight: t("space.sm"),
            borderRadius: t("radius.xs"),
            flexShrink: 0,
          }}
        >
          <text style={secondary}>{action}</text>
        </button>
      )}
    </div>
  );
}

export function ChangesCard({ placed, send }: { key?: string; placed: Placed; send: Send }) {
  return placed.whole ? (
    <WholeCard card={placed.card} send={send} />
  ) : (
    <CardLine card={placed.card} send={send} />
  );
}
