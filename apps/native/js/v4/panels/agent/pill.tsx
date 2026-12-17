/**
 * The turn's status pill: the panel's one Liquid Glass element, floating
 * above the composer. While a turn works it says the turn's phase and the
 * turn's own clock ("Working · 34s"), shown after 400 ms of work and gone the
 * moment the turn ends; scrolled up it doubles as "Latest"; when the
 * provider goes quiet it turns amber and grows into a card with Keep Waiting
 * and Restart Turn. The host draws it as the system's glass capsule
 * (`v4_glass`, from `metadata.glassPill`); its children are the flat drawing
 * shown where glass can't be (Reduce Transparency, headless captures).
 */
import * as UI from "../../src/components";
import { useLayoutEffect, useRef, useState } from "preact/hooks";
import type { Json } from "../../src/protocol";
import type { Action, NativeFacts, Snapshot } from "./contract";
import { messages, providerName, workDuration, type Entry } from "./present";

const t = UI.token;
type Style = Record<string, string | number | null | { token: string }>;
type Send = (action: Action) => unknown;

/** How long a turn works before its pill shows (a quick turn never flashes it). */
export const SHOW_AFTER_MS = 400;

export interface PillButton {
  id: string;
  title: string;
  /** What VoiceOver says (the title when absent). */
  label?: string;
  symbol?: string;
  action: "latest" | "keepWaiting" | "restartTurn";
}
export interface Pill {
  label: string;
  detail: string;
  tone: "warning" | null;
  lead: "spinner" | "clock" | null;
  /** Its buttons stand under its lines, in a card. */
  stacked: boolean;
  buttons: PillButton[];
}

const LATEST: PillButton = {
  id: "agent-pill-latest",
  title: "Latest",
  label: "Scroll to latest",
  symbol: "chevron.down",
  action: "latest",
};

/** What the running turn is doing, as one word (or its own activity). */
export function turnPhase(s: Snapshot, n: NativeFacts, starting: boolean): string {
  if (s.stopping) return "Stopping…";
  if (n.needsAnswer) return "Waiting for you";
  const live = messages(s).filter((m) => m.live).at(-1)?.steps.at(-1);
  if (!live) {
    const activity = s.activity?.trim();
    if (activity && !s.stalled) return activity.replace(/…$/, "");
    return "Starting…";
  }
  if (starting) return "Starting…";
  switch (live.value.kind) {
    case "text":
      return "Writing";
    case "thought":
      return "Thinking";
    case "question":
      return "Waiting for you";
    default:
      return "Working";
  }
}

/** Who went quiet, named as a failed turn names it ("Codex"): the
 * catalogue's name for the provider, else the provider's own. */
function who(s: Snapshot): string {
  return s.catalog.providers.find(([id]) => id === s.settings.provider)?.[1] || providerName(s.settings.provider);
}

/** The pill for this moment, or none: `shown` is whether the turn has
 * worked long enough to show it, `away` whether the person scrolled up,
 * `turnMs` the turn's age since it was sent (the run's own clock, which
 * also counts from the send, when absent). */
export function pillState(
  s: Snapshot,
  n: NativeFacts,
  {
    starting,
    shown,
    away,
    turnMs = null,
  }: { starting: boolean; shown: boolean; away: boolean; turnMs?: number | null },
): Pill | null {
  const running = s.runId !== null || starting;
  const age = turnMs ?? s.elapsedMs;
  if (running && s.stalled) {
    // The card keeps the turn's one clock where the pill had it; how long
    // the provider has been quiet is its own sentence, never a second timer.
    return {
      label: `${who(s)} went quiet${age === null ? "" : ` · ${workDuration(age)}`}`,
      detail: `No reply for ${workDuration(s.stalled.silentMs)}. The connection may have dropped. Your edits so far are safe.`,
      tone: "warning",
      lead: "clock",
      stacked: true,
      buttons: [
        { id: "agent-pill-keep-waiting", title: "Keep Waiting", action: "keepWaiting" },
        {
          id: "agent-pill-restart",
          title: "Restart Turn",
          label: "Restart the turn",
          symbol: "arrow.clockwise",
          action: "restartTurn",
        },
      ],
    };
  }
  const latest = away ? [LATEST] : [];
  if (running && shown) {
    const phase = turnPhase(s, n, starting);
    // A phase still opening ("Starting…") takes the clock too once it has
    // taken a few seconds, so a slow start never reads as a frozen one.
    const opening = phase.endsWith("…");
    const clock =
      age === null || s.stopping || (opening && age < 3000) ? "" : ` · ${workDuration(age)}`;
    return {
      label: (clock && opening ? phase.slice(0, -1) : phase) + clock,
      detail: "",
      tone: null,
      lead: "spinner",
      stacked: false,
      buttons: latest,
    };
  }
  if (away) return { label: "", detail: "", tone: null, lead: null, stacked: false, buttons: latest };
  return null;
}

/** The transcript without its own "Working for 12s" row: the pill says it. */
export function withoutTurnStatus(list: Entry[]): Entry[] {
  return list.filter((e) => e.kind !== "working");
}

const row: Style = { display: "flex", flexDirection: "row", alignItems: "center" };
const line: Style = {
  fontSize: t("typography.body"),
  lineHeight: t("typography.reading_leading"),
  fontVariantNumeric: "tabular-nums",
  whiteSpace: "nowrap",
  textOverflow: "ellipsis",
  flexShrink: 1,
  overflow: "hidden",
};

function PillAction({ b, onPress }: { key?: string; b: PillButton; onPress: () => void }) {
  return (
    <button
      id={b.id}
      role="button"
      label={b.label ?? b.title}
      title={b.label ?? b.title}
      tabIndex={0}
      onClick={onPress}
      metadata={{
        glassItem: { title: b.title, ...(b.symbol ? { symbol: b.symbol } : {}) },
        hoverGroup: true,
        hoverStyle: { background: t("colors.hover") },
      }}
      style={{
        ...row,
        flexShrink: 0,
        gap: t("space.xs"),
        height: t("metrics.hit"),
        minWidth: t("metrics.hit"),
        minHeight: t("metrics.hit"),
        paddingLeft: t("metrics.gap"),
        paddingRight: t("metrics.gap"),
        borderRadius: t("metrics.inner_radius"),
        background: t("colors.fill"),
      }}
    >
      {b.symbol && (
        <div
          metadata={{ symbol: b.symbol }}
          style={{ color: t("colors.text"), symbolSize: t("metrics.symbol_inline") }}
        />
      )}
      <text style={{ fontSize: t("typography.body"), color: t("colors.text") }}>{b.title}</text>
    </button>
  );
}

/** Reserved at the transcript's end while a turn runs, so the pill never
 * covers its last line (reserved from the turn's start: nothing jumps when
 * the pill shows). A stall's card takes four hit rows. One row more stands
 * for the composer's footer (Return's hint, an Up next row) coming and
 * going under the pill: the newest line stays clear of it while the
 * transcript settles at its end. */
export function PillRoom({ s, starting }: { s: Snapshot; starting: boolean }) {
  if (s.runId === null && !starting) return null;
  const rows = (s.stalled ? 4 : 1) + 1;
  return (
    <div id="agent-pill-room" style={{ display: "flex", flexDirection: "column", flexShrink: 0 }}>
      {Array.from({ length: rows }, (_, i) => (
        <div key={i} style={{ height: t("metrics.hit"), flexShrink: 0 }} />
      ))}
    </div>
  );
}

export function StatusPill({
  s,
  n,
  send,
  starting,
  away,
  onLatest,
}: {
  s: Snapshot;
  n: NativeFacts;
  send: Send;
  /** A sent request whose run hasn't started yet. */
  starting: boolean;
  away: boolean;
  onLatest: () => void;
}) {
  const key = s.runId !== null || starting ? s.threadId : null;
  const [armed, setArmed] = useState<string | null>(null);
  useLayoutEffect(() => {
    if (key === null) {
      setArmed(null);
      return;
    }
    const timer = setTimeout(() => setArmed(key), SHOW_AFTER_MS);
    return () => clearTimeout(timer);
  }, [key]);
  // The turn's clock runs from the send, not from when the provider took
  // the run: a slow start counts up, and the clock never jumps back to 0s
  // when the run begins. A run that follows another one (a queued message)
  // starts its own clock; a panel opened mid-turn trusts the run's.
  const origin = useRef<{ thread: string; run: string | null; at: number } | null>(null);
  const now = Date.now();
  const o = origin.current;
  const fresh = () => ({ thread: s.threadId, run: s.runId, at: now - (s.elapsedMs ?? 0) });
  if (key === null) origin.current = null;
  else if (!o || o.thread !== s.threadId || (o.run !== null && o.run !== s.runId)) origin.current = fresh();
  else if (o.run === null && s.runId !== null) origin.current = { ...o, run: s.runId };
  const since = origin.current;
  const turnMs = since === null ? null : Math.max(s.elapsedMs ?? 0, now - since.at);
  // Before the run publishes its clock nothing else redraws the pill.
  const [, tick] = useState(0);
  const waitingForRun = key !== null && s.runId === null;
  useLayoutEffect(() => {
    if (!waitingForRun) return;
    const timer = setTimeout(() => tick((i) => i + 1), 1000);
    return () => clearTimeout(timer);
  });
  const shown = key !== null && (armed === key || (turnMs ?? 0) >= SHOW_AFTER_MS);
  const pill = pillState(s, n, { starting, shown, away, turnMs });
  if (!pill) return null;
  const press = (b: PillButton) => () => {
    if (b.action === "latest") onLatest();
    else send({ type: b.action });
  };
  const ink = t(pill.tone === "warning" ? "colors.warning" : "colors.text");
  const lines = pill.label || pill.detail;
  const buttons = pill.buttons.map((b) => <PillAction key={b.id} b={b} onPress={press(b)} />);
  return (
    <div
      style={{
        ...row,
        justifyContent: "center",
        position: "absolute",
        left: t("metrics.agent_gap"),
        right: t("metrics.agent_gap"),
        bottom: t("metrics.gap"),
      }}
    >
      <div
        id="agent-status-pill"
        role="status"
        label={[pill.label, pill.detail].filter(Boolean).join(". ") || LATEST.label!}
        metadata={{
          glassPill: {
            label: pill.label,
            detail: pill.detail,
            tone: pill.tone,
            lead: pill.lead === "clock" ? "clock" : pill.lead,
            stacked: pill.stacked,
          } as Json,
        }}
        style={{
          display: "flex",
          flexDirection: pill.stacked ? "column" : "row",
          alignItems: pill.stacked ? "stretch" : "center",
          gap: t("metrics.gap"),
          flexShrink: 1,
          overflow: "hidden",
          minHeight: t("metrics.hit"),
          paddingTop: t("space.xs"),
          paddingBottom: t("space.xs"),
          paddingLeft: t(lines ? "metrics.inset" : "space.xs"),
          paddingRight: t("space.xs"),
          ...(pill.stacked ? { padding: t("metrics.inset") } : {}),
          background: t("colors.floating"),
          borderWidth: t("metrics.border"),
          borderColor: t("colors.hairline"),
          borderRadius: t("metrics.popover_radius"),
        }}
      >
        {lines && (
          <div style={{ display: "flex", flexDirection: "column", flexShrink: 1, overflow: "hidden" }}>
            <div style={{ ...row, gap: t("metrics.gap") }}>
              {pill.lead === "spinner" && <UI.ProgressRow label={pill.label}>{[]}</UI.ProgressRow>}
              {pill.lead === "clock" && (
                <div metadata={{ symbol: "clock" }} style={{ color: ink, symbolSize: t("metrics.symbol_inline"), flexShrink: 0 }} />
              )}
              <text style={{ ...line, color: ink }}>{pill.label}</text>
            </div>
            {pill.detail && (
              <text style={{ ...line, whiteSpace: "normal", color: t("colors.secondary"), fontSize: t("typography.minimum") }}>
                {pill.detail}
              </text>
            )}
          </div>
        )}
        {buttons.length > 0 &&
          (pill.stacked ? (
            <div style={{ ...row, justifyContent: "end", gap: t("metrics.gap") }}>{buttons}</div>
          ) : (
            buttons
          ))}
      </div>
    </div>
  );
}
