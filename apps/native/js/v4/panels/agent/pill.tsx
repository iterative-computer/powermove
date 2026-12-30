/**
 * The turn's clock and phase, and the "Latest" capsule. The running turn
 * counts under the person's message and says what it is doing on its own
 * line at the end of the transcript (view.tsx), one clock from the send; a provider gone quiet is an in-flow notice there too. Only while
 * the person has scrolled away does a capsule float above the composer:
 * "Latest", drawn by the host as the system's glass capsule (`v4_glass`,
 * from `metadata.glassPill`); its children are the flat drawing shown where
 * glass can't be (Reduce Transparency, headless captures).
 */
import * as UI from "../../src/components";
import { useLayoutEffect, useRef, useState } from "preact/hooks";
import type { Json } from "../../src/protocol";
import type { NativeFacts, Snapshot } from "./contract";
import { messages, providerName } from "./present";

const t = UI.token;
type Style = Record<string, string | number | null | { token: string }>;

/** How long a turn works before its live line shows (a quick turn never flashes it). */
export const SHOW_AFTER_MS = 400;

export interface PillButton {
  id: string;
  title: string;
  /** What VoiceOver says (the title when absent). */
  label?: string;
  symbol?: string;
  action: "latest";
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
    if (!activity || s.stalled) return "Starting…";
    // A provider can echo its last update while picking up a direction.
    const label = activity.replace(/…$/, "");
    for (let i = s.rows.items.length - 1; i >= 0; i--) {
      const { value } = s.rows.items[i]!;
      if (value.role === "user" && !value.steering) break;
      if (value.kind !== "text") continue;
      if (typeof value.text === "string" && value.text.trim().replace(/…$/, "") === label)
        return "Working";
      break;
    }
    return label;
  }
  if (starting) return "Starting…";
  switch (live.value.kind) {
    case "text":
      return "Writing";
    case "thought":
      return "Thinking";
    case "question":
      return live.value.status === "open" ? "Waiting for you" : "Working";
    default:
      return "Working";
  }
}

/** Who went quiet, named as a failed turn names it ("Codex"): the
 * catalogue's name for the provider, else the provider's own. */
export function quietProvider(s: Snapshot): string {
  return s.catalog.providers.find(([id]) => id === s.settings.provider)?.[1] || providerName(s.settings.provider);
}

/** The capsule for this moment, or none: "Latest" while the person has
 * scrolled away from the end. The turn's own status is in the transcript. */
export function pillState(away: boolean): Pill | null {
  return away ? { label: "", detail: "", tone: null, lead: null, stacked: false, buttons: [LATEST] } : null;
}

const row: Style = { display: "flex", flexDirection: "row", alignItems: "center" };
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

/**
 * The turn's one clock, in ms since the send: a slow start counts up, and
 * the clock never jumps back to 0s when the run begins. A run that follows
 * another one (a queued message) starts its own clock; a panel opened
 * mid-turn trusts the run's. `null` while nothing runs.
 */
export function useTurnClock(s: Snapshot, starting: boolean): number | null {
  const key = s.runId !== null || starting ? s.threadId : null;
  // While it starts, the run's id is the sent message's own: no run yet.
  const run = starting ? null : s.runId;
  const origin = useRef<{ thread: string; run: string | null; at: number } | null>(null);
  const now = Date.now();
  const o = origin.current;
  const fresh = () => ({ thread: s.threadId, run, at: now - (s.elapsedMs ?? 0) });
  if (key === null) origin.current = null;
  else if (!o || o.thread !== s.threadId || (o.run !== null && o.run !== run)) origin.current = fresh();
  else if (o.run === null && run !== null) origin.current = { ...o, run };
  const since = origin.current;
  // Before the run publishes its clock nothing else redraws the line.
  const [, tick] = useState(0);
  const waitingForRun = key !== null && run === null;
  useLayoutEffect(() => {
    if (!waitingForRun) return;
    const timer = setTimeout(() => tick((i) => i + 1), 1000);
    return () => clearTimeout(timer);
  });
  return since === null ? null : Math.max(s.elapsedMs ?? 0, now - since.at);
}

/** "Latest": while the person has scrolled away from the end, the one
 * capsule over the transcript takes them back to it. */
export function StatusPill({ away, onLatest }: { away: boolean; onLatest: () => void }) {
  const pill = pillState(away);
  if (!pill) return null;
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
        label={LATEST.label!}
        metadata={{
          glassPill: { label: "", detail: "", tone: null, lead: null, stacked: false } as Json,
        }}
        style={{
          ...row,
          gap: t("metrics.gap"),
          flexShrink: 1,
          overflow: "hidden",
          minHeight: t("metrics.hit"),
          paddingTop: t("space.xs"),
          paddingBottom: t("space.xs"),
          paddingLeft: t("space.xs"),
          paddingRight: t("space.xs"),
          background: t("colors.floating"),
          borderWidth: t("metrics.border"),
          borderColor: t("colors.hairline"),
          borderRadius: t("metrics.popover_radius"),
        }}
      >
        {pill.buttons.map((b) => <PillAction key={b.id} b={b} onPress={onLatest} />)}
      </div>
    </div>
  );
}
