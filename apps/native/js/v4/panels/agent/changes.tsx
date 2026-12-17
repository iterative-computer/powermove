/**
 * The latest turn has a compact disclosure for its changed layers,
 * playback, comparison and Undo. A row under the
 * pointer rings its layer on the real timeline. In history a list is one
 * line, "<undo step> · <clip> · N changes · Undo", and "undone · Redo"
 * once it is taken back.
 */
import { useState } from "preact/hooks";
import * as UI from "../../src/components";
import type { Action, ChangeCard, ChangeRow, Snapshot } from "./contract";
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
  // A cut is a moment: one timecode, not "0:06–0:06".
  if (timecode(r.to) === timecode(r.from) || r.to < r.from) return timecode(r.from);
  return `${timecode(r.from)}–${timecode(r.to)}`;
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

function ChangeLine({ card, r, send, first }: { key?: string; card: ChangeCard; r: ChangeRow; send: Send; first: boolean }) {
  const words = changeWords(r);
  return (
    <div
      role="listitem"
      label={`${r.name}, ${words}, ${range(r)}`}
      onPointerEnter={() => send({ type: "hoverChange", runId: card.runId, layerId: r.layerId })}
      onPointerLeave={() => send({ type: "hoverChange", runId: card.runId, layerId: null })}
      style={{
        ...column,
        justifyContent: "center",
        minHeight: t("metrics.hit"),
        paddingTop: t("metrics.gap"),
        paddingBottom: t("metrics.gap"),
        ...(first ? {} : { borderTopWidth: t("metrics.border"), borderColor: t("colors.hairline") }),
      }}
    >
      {/* The layer's name and when, then what changed under it, so a
          narrow dock cuts neither; at its floor the words wrap. */}
      <div style={{ ...row, gap: t("metrics.text_padding") }}>
        <text style={{ ...ink, ...shrink, fontWeight: t("typography.medium_weight") }}>
          {r.name}
        </text>
        <div style={{ flexGrow: 1, minWidth: t("metrics.gap") }} />
        <text style={{ ...secondary, ...numbers }}>{range(r)}</text>
      </div>
      <text style={{ ...muted, flexShrink: 1, minWidth: 0 }}>{sentence(words)}</text>
    </div>
  );
}
/** Sentence case; a wrap falls after a "·", never before it. */
const sentence = (s: string) => s.replace(/^./, (c) => c.toUpperCase()).replace(/ · /g, "\u00a0· ");

const MOST_ROWS = 6;
const control: Style = { borderRadius: t("radius.xs") };

/** The latest turn's changes, whole. */
function WholeCard({ card, send }: { card: ChangeCard; send: Send }) {
  const [open, setOpen] = useState(false);
  const expanded = open || !!card.review;
  const shown = card.rows.slice(0, MOST_ROWS);
  const more = card.rows.length - shown.length;
  return (
    <div
      role="group"
      label={`${counted(card.rows.length)}, one undo step, ${card.label}`}
      style={{ ...column, gap: t("space.xs") }}
    >
      {!card.review && (
        <button
          role="button"
          label={counted(card.rows.length)}
          aria-expanded={expanded}
          tabIndex={0}
          onClick={() => setOpen(!open)}
          metadata={{ hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
          style={{ ...row, ...target, ...control, gap: t("metrics.gap") }}
        >
          <div
            metadata={{ symbol: "chevron.right", disclose: expanded }}
            style={{ color: t("colors.muted"), symbolSize: t("metrics.symbol_inline") }}
          />
          <text style={secondary}>{counted(card.rows.length)}</text>
        </button>
      )}
      {expanded && (
        <div metadata={{ reveal: true }} style={{ ...column, gap: t("space.xs") }}>
          <div role="list" label="Changes" style={column}>
            {shown.map((r, i) => (
              <ChangeLine key={r.layerId} card={card} r={r} send={send} first={i === 0} />
            ))}
            {more > 0 && <text style={muted}>{`${more} more`}</text>}
          </div>
          {/* Undo takes the whole turn back, one step; the reply names it. */}
          <div style={{ ...row, flexWrap: "wrap", gap: t("metrics.text_padding") }}>
            <UI.PushButton
              label={card.review === "playing" ? "Stop" : "Play Changes"}
              style={{ ...control, flexShrink: 0 }}
              onClick={() => send({ type: "playChanges", runId: card.runId })}
            />
            <UI.PushButton
              label={card.review === "before" ? "Showing Before" : card.review === "after" ? "Showing After" : "Before / After"}
              style={{ ...control, flexShrink: 0 }}
              onClick={() => send({ type: "compareChanges", runId: card.runId })}
            />
            <div style={{ flexGrow: 1 }} />
            {card.canUndo && (
              <UI.PushButton
                label="Undo"
                style={{ ...control, flexShrink: 0 }}
                onClick={() => send({ type: "undoTurn", runId: card.runId })}
              />
            )}
          </div>
        </div>
      )}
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
      }}
    >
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
