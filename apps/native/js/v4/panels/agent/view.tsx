/**
 * The Agent panel, natively. It follows the original app’s panel for
 * state, copy and keyboard (thread bar, conversation with folded work, tool
 * groups, questions, errors with Try Again, composer with its run options)
 * and draws it with the native kit and pm-design tokens.
 */
import { Component, createContext, type ComponentChildren } from "preact";
import { useContext, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { citationLabel, quoteSelection, type Citation } from "./citations";
import { ChangesCard, placeChanges } from "./changes";
import * as UI from "../../src/components";
import { json, type Json, type SurfaceEvent } from "../../src/protocol";
import type {
  Access,
  Action,
  AgentModel,
  InterruptedRun,
  NativeFacts,
  Publication,
  ReviewCut,
  Row,
  Snapshot,
} from "./contract";
import {
  ACCESS,
  cutGroups,
  cutLabel,
  FAMILY_SYMBOL,
  foldedMessage,
  latestWork,
  replyText,
  breakable,
  activity,
  effortLabel,
  effortShort,
  entries,
  messages,
  workDuration,
  markdown,
  plain,
  presentError,
  keptBefore,
  SIGN_IN_TITLE,
  providerName,
  mentionAt,
  slashCopy,
  str,
  suggestions,
  threadName,
  nestedThreads,
  threadPath,
  type Activity,
  type Block,
  type Entry,
  type Message,
  type Run,
  type ScriptFailure,
  type ScriptTrace,
  type ToolDetail,
  type ToolsRow,
  modelDisplayName,
} from "./present";
import { SHOW_AFTER_MS, StatusPill, quietProvider, turnPhase, useTurnClock } from "./pill";
import { here } from "../../src/ui";

/** Pure view memoization using native Preact. Importing preact/compat installs
 * DOM event normalization globally, which changes native field event plans. */
function memo<P extends object>(
  view: (props: P) => ComponentChildren,
  equal: (a: P, b: P) => boolean = (a, b) => {
    const keys = Object.keys(a) as (keyof P)[];
    return (
      keys.length === Object.keys(b).length && keys.every((k) => a[k] === b[k])
    );
  },
) {
  return class extends Component<P> {
    shouldComponentUpdate(next: P) {
      return !equal(this.props, next);
    }
    render() {
      return view(this.props);
    }
  };
}

const t = UI.token;
/** The composer and answer fields hold the model's draft (sent as actions),
 * not a host-bound value, so they take no binding. */
const Field = UI.TextField as (
  props: Omit<Parameters<typeof UI.TextField>[0], "binding"> & {
    binding?: string;
  },
) => ReturnType<typeof UI.TextField>;
type Send = (action: Action) => unknown;
type Style = Record<string, string | number | null | { token: string }>;
type Obj = Record<string, Json>;
const obj = (v: unknown): Obj =>
  v && typeof v === "object" && !Array.isArray(v) ? (v as Obj) : {};

const column: Style = { display: "flex", flexDirection: "column" };
const row: Style = {
  display: "flex",
  flexDirection: "row",
  alignItems: "center",
};
/** A flex child that may shrink below its text, so its text wraps (a
 * clipped box has no content minimum) and nothing runs past its edge. */
const shrink: Style = { flexShrink: 1, overflow: "hidden" };
/** Anything a person can press or focus is at least a hit target. */
const target: Style = {
  minWidth: t("metrics.hit"),
  minHeight: t("metrics.hit"),
};
const reading: Style = {
  color: t("colors.text"),
  fontSize: t("typography.reading"),
  lineHeight: t("typography.reading_leading"),
};
const quiet: Style = {
  color: t("colors.secondary"),
  fontSize: t("typography.body"),
  lineHeight: t("typography.reading_leading"),
};
const faint: Style = {
  color: t("colors.muted"),
  fontSize: t("typography.body"),
  lineHeight: t("typography.reading_leading"),
};
const strong: Style = {
  color: t("colors.text"),
  fontSize: t("typography.title"),
  fontWeight: t("typography.semibold_weight"),
};
const citationChip: Style = {
  fontSize: t("typography.minimum"),
  color: t("colors.secondary"),
  background: t("colors.fill"),
  borderWidth: t("metrics.border"),
  borderColor: t("colors.hairline"),
  borderRadius: t("metrics.inner_radius"),
  paddingLeft: t("metrics.gap"),
  paddingRight: t("metrics.gap"),
  whiteSpace: "nowrap",
  textOverflow: "middle",
  ...shrink,
};
export function attachmentKind(a: Record<string, unknown>) {
  const name = String(a.name ?? "").toLowerCase();
  const type = String(a.type ?? "");
  if (a.screenPick || /^Frame .*selection\.png$/i.test(name)) return "pick";
  if (type.startsWith("image/") || /\.(png|jpe?g|heic|webp|gif)$/.test(name))
    return "image";
  if (type.startsWith("video/") || /\.(mov|mp4|webm|m4v|mkv|avi|mxf)$/.test(name))
    return "video";
  if (type.startsWith("audio/") || /\.(mp3|wav|m4a|aiff?|flac|ogg|aac)$/.test(name))
    return "audio";
  return "document";
}
/** The shape a preview is drawn in: its media's own, within reason. */
function previewShape(a: Record<string, any>): number {
  const [width, height] = [Number(a.width), Number(a.height)];
  return width > 0 && height > 0 ? Math.min(2.2, Math.max(0.8, width / height)) : 1;
}
/** What a message carries, as a picture of it: an image, a clip's frame with
 * its length, a sound's waveform, a page, or else the file's name. Pressed,
 * it opens whole (Quick Look). */
export function AttachmentTile({
  a,
  armed = false,
  shown = "draft",
  send,
}: {
  key?: string | number;
  a: Record<string, any>;
  armed?: boolean;
  /** Where it stands: the composer (it can be taken away there), a message,
   * a message it is the only file of (larger), or a queued message's row. */
  shown?: "draft" | "sent" | "alone" | "queued";
  send: Send;
}) {
  const [focused, setFocused] = useState(false);
  const kind = attachmentKind(a);
  const pictured = Boolean(a.thumbnail) && kind !== "audio";
  const small = shown === "queued";
  const visual = small || pictured || ["image", "video", "pick"].includes(kind);
  const height = t(
    small ? "metrics.row" : shown === "alone" && visual ? "metrics.thumbnail_min" : "metrics.agent_preview",
  );
  const radius = t(small ? "radius.xs" : "radius.md");
  const extension = String(a.name).split(".").at(-1)?.toUpperCase();
  const symbol =
    kind === "pick"
      ? "rectangle.dashed"
      : kind === "image"
        ? "photo"
        : kind === "video"
          ? "film"
          : kind === "audio"
            ? "waveform"
            : /\.(js|ts|tsx|py|rs|json|html|css)$/i.test(a.name)
              ? "chevron.left.forwardslash.chevron.right"
              : /\.(csv|xlsx?)$/i.test(a.name)
                ? "tablecells"
                : /\.(pdf|rtf|docx?)$/i.test(a.name)
                  ? "doc.richtext"
                  : "doc.text";
  return (
    <div
      role="group"
      label={`${a.name}, attachment`}
      metadata={{ armed, kind }}
      style={{ ...column, flexShrink: 1, position: "relative" }}
    >
      <UI.ToolbarItem
        role="button"
        label={`Open ${a.name}`}
        title={kind === "pick" ? String(a.caption || a.name) : a.name}
        tabIndex={0}
        metadata={{ focusOnClick: true, ...(visual && !pictured ? { symbol } : {}) }}
        preventDefault={{ keydown: ["Enter", " "] }}
        onClick={() => send({ type: "openAttachment", id: a.id })}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ")
            send({ type: "openAttachment", id: a.id });
        }}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        style={{
          ...target,
          height,
          ...(visual
            ? { ...row, justifyContent: "center", aspectRatio: previewShape(a) }
            : { width: t("metrics.thumbnail_min") }),
          color: t("colors.secondary"),
          symbolSize: t("metrics.symbol_panel"),
          background: t(armed ? "colors.selected_fill" : "colors.fill"),
          borderRadius: radius,
          borderWidth: t("metrics.border"),
          borderColor: t(focused ? "colors.focus" : "colors.hairline"),
          position: "relative",
          overflow: "hidden",
        }}
      >
        {pictured && (
          <img
            resource={a.thumbnail}
            alt={a.name}
            metadata={{ pmKit: { presence: true } }}
            style={{ position: "absolute", inset: "fill", borderRadius: radius }}
          />
        )}
        {pictured && armed && (
          <div
            style={{
              position: "absolute",
              inset: "fill",
              borderRadius: radius,
              background: t("colors.selected_fill"),
              opacity: t("metrics.drag_opacity"),
            }}
          />
        )}
        {kind === "video" && !small && (
          <div
            style={{
              ...row,
              gap: t("space.hair"),
              position: "absolute",
              left: t("space.xs"),
              bottom: t("space.xs"),
              height: t("metrics.media_badge_height"),
              paddingLeft: t("space.xs"),
              paddingRight: t("space.xs"),
              background: t("colors.media_badge"),
              borderRadius: t("radius.xs"),
            }}
          >
            <div
              metadata={{ symbol: "play.fill" }}
              style={{ color: t("colors.white"), symbolSize: t("metrics.symbol_inline"), flexShrink: 0 }}
            />
            {a.duration && (
              <text
                style={{
                  color: t("colors.white"),
                  fontSize: t("typography.minimum"),
                  fontVariantNumeric: "tabular-nums",
                  whiteSpace: "nowrap",
                }}
              >
                {a.duration}
              </text>
            )}
          </div>
        )}
        {!visual && (
          <div
            style={{
              ...column,
              position: "absolute",
              inset: "fill",
              justifyContent: "space-between",
              padding: t("space.sm"),
            }}
          >
            <div
              metadata={kind === "audio" && a.thumbnail ? undefined : { symbol }}
              style={{
                ...row,
                height: t("metrics.hit"),
                width: a.thumbnail ? null : t("metrics.hit"),
                // The waveform ends before the button that removes it.
                marginRight: shown === "draft" ? t("metrics.hit") : null,
                position: "relative",
              }}
            >
              {kind === "audio" && a.thumbnail && (
                <img
                  resource={a.thumbnail}
                  alt={a.name}
                  metadata={{ fit: "contain" }}
                  style={{ position: "absolute", inset: "fill" }}
                />
              )}
            </div>
            <div style={{ ...row, gap: t("metrics.gap") }}>
              <text
                style={{
                  ...quiet,
                  color: t("colors.text"),
                  whiteSpace: "nowrap",
                  textOverflow: "ellipsis",
                  flexGrow: 1,
                  ...shrink,
                }}
              >
                {a.name}
              </text>
              <text style={{ ...faint, flexShrink: 0, fontVariantNumeric: "tabular-nums", whiteSpace: "nowrap" }}>
                {a.duration || (kind === "audio" ? "" : extension)}
              </text>
            </div>
          </div>
        )}
      </UI.ToolbarItem>
      {shown === "draft" && (
        <UI.ToolbarItem
          label={`Remove ${a.name}`}
          title={`Remove ${a.name}`}
          style={{
            ...target,
            ...row,
            justifyContent: "center",
            position: "absolute",
            right: t("space.hair"),
            top: t("space.hair"),
          }}
          onClick={() => send({ type: "removeAttachment", id: a.id })}
        >
          <div
            metadata={{ symbol: "xmark" }}
            style={{
              ...row,
              justifyContent: "center",
              width: t("metrics.media_badge_height"),
              height: t("metrics.media_badge_height"),
              color: t("colors.white"),
              background: t("colors.media_badge"),
              borderRadius: t("radius.xs"),
              symbolSize: t("metrics.symbol_inline"),
            }}
          />
        </UI.ToolbarItem>
      )}
    </div>
  );
}
const cardControl: Style = { borderRadius: t("radius.xs") };
/** A card in the conversation: questions, errors, results. */
const card: Style = {
  ...column,
  gap: t("metrics.text_padding"),
  background: t("colors.panel_secondary"),
  borderRadius: t("metrics.panel_radius"),
  padding: t("metrics.inset"),
};
const hairline: Style = {
  borderBottomWidth: t("metrics.border"),
  borderColor: t("colors.separator"),
};

export function elapsed(ms: number) {
  const seconds = Math.floor(Math.max(0, ms) / 1000);
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

// ── Prose ────────────────────────────────────────────────────────────────

const CitationContext = createContext<{
  threadId: string;
  cite: (q: Citation) => void;
  jump?: Citation & { nonce: number };
  reveal: (q: Citation) => void;
} | null>(null);
const ProseSendContext = createContext<Send | null>(null);
/** The colour the conversation stands on: a wide table fades into it. */
const GroundContext = createContext("colors.panel");
function QuoteSource({
  id,
  text,
  style = reading,
  code = false,
  userMessage = false,
}: {
  id: string;
  text: string;
  style?: Style;
  code?: boolean;
  userMessage?: boolean;
}) {
  const context = useContext(CitationContext);
  const [selection, setSelection] = useState<Citation | null>(null);
  const [anchor, setAnchor] = useState({ x: 0, y: 0 });
  useLayoutEffect(() => setSelection(null), [id, context?.threadId]);
  if (!context) return <Prose text={text} style={style} code={code} />;
  const cite = () => {
    if (selection) {
      context.cite(selection);
      setSelection(null);
    }
  };
  return (
    <Prose
      code={code}
      text={text}
      style={style}
      source={{
        id: `quote-source-${id}`,
        label: "Transcript text",
        tabIndex: 0,
        metadata: {
          quoteSource: `${context.threadId}:${id}`,
          ...(userMessage ? { userMessage: true } : {}),
          ...(context.jump?.messageId === id
            ? {
                revealQuote: [
                  context.jump.start,
                  context.jump.end,
                  context.jump.nonce,
                ],
              }
            : {}),
        },
        onSelect: (e) => {
          setSelection(
            e.selection
              ? quoteSelection(id, String(e.value ?? text), ...e.selection)
              : null,
          );
          setAnchor({ x: e.x ?? 0, y: e.y ?? 0 });
        },
        onKeyDown: (e) => {
          if (
            selection &&
            e.metaKey &&
            e.shiftKey &&
            (e.key === "." || e.key === ">")
          ) {
            e.stopPropagation();
            cite();
          }
        },
      }}
    >
      {selection && (
        <UI.ToolbarItem
          label="Cite selection"
          onPointerDown={(e) => e.stopPropagation()}
          title={here("Cite selection · ⌘⇧.", "Cite selection · Ctrl+Shift+.")}
          metadata={{ symbol: "quote.opening" }}
          onClick={cite}
          style={{
            ...citationChip,
            color: t("colors.accent_text"),
            position: "absolute",
            left: anchor.x,
            top: anchor.y,
          }}
        >
          Cite
        </UI.ToolbarItem>
      )}
    </Prose>
  );
}
function CitationChips({ s, send }: { key?: string; s: Snapshot; send: Send }) {
  const [editing, setEditing] = useState<number | null>(null);
  const [comment, setComment] = useState("");
  const [hovered, setHovered] = useState<number | null>(null);
  const context = useContext(CitationContext);
  const quotes = s.draft.citations ?? [];
  const save = () => {
    send({
      type: "citations",
      citations: quotes.map((q, i) => (i === editing ? { ...q, comment } : q)),
    });
    setEditing(null);
  };
  if (!quotes.length) return null;
  return (
    <div
      label="Quoted context"
      style={{ ...row, flexWrap: "wrap", gap: t("metrics.gap") }}
    >
      {quotes.map((q, i) => (
        <div
          key={i}
          role="group"
          onPointerEnter={() => setHovered(i)}
          onPointerLeave={() => setHovered(null)}
          label={`Quoted: ${q.text}`}
          title={q.comment || q.text}
          style={{ ...column, ...citationChip, color: t("colors.accent_text") }}
        >
          <div style={row}>
            <UI.ToolbarItem
              label={`Quoted: ${q.text}`}
              title={q.comment || q.text}
              metadata={{ symbol: "quote.opening" }}
              onClick={() => {
                // The source prose owns native selection and scroll-to-visible.
                context?.reveal(q);
              }}
            >
              {citationLabel(q.text)}
              {q.comment ? " •" : ""}
            </UI.ToolbarItem>
            <UI.ToolbarItem
              label="Edit comment"
              metadata={{ symbol: "pencil" }}
              onClick={() => {
                setComment(q.comment);
                setEditing(i);
              }}
            />
            <UI.ToolbarItem
              label="Remove quote"
              onFocus={() => setHovered(i)}
              onBlur={() => setHovered(null)}
              style={{ opacity: hovered === i ? 1 : 0 }}
              metadata={{ symbol: "xmark" }}
              onClick={() =>
                send({
                  type: "citations",
                  citations: quotes.filter((_, index) => index !== i),
                })
              }
            />
          </div>
          {editing === i && (
            <Field
              label="Add a comment about this quote"
              multiline
              value={comment}
              metadata={{
                placeholder: "Add a comment about this quote",
                submitOnReturn: true,
                focusOnMount: true,
              }}
              onInput={(e) => setComment(String(e.value ?? ""))}
              onChange={save}
              onKeyDown={(e) => {
                if (e.key === "Enter") save();
                if (e.key === "Escape") setEditing(null);
                e.stopPropagation();
              }}
            />
          )}
        </div>
      ))}
    </div>
  );
}

/** A paragraph of styled runs, wrapped natively as one text. */
function Para({ runs, style }: { runs: Run[]; style?: Style }) {
  const text = runs.map((r) => r.t).join("");
  const styled = runs.some((r) => r.b || r.i || r.c || r.a || r.at);
  // Long unbroken tokens (paths, links, JSON) get places to wrap.
  const shown = runs.map((r) => ({
    ...r,
    t: breakable(r.t),
  }));
  return styled ? (
    <div
      label={text}
      metadata={{ runs: shown as unknown as Json, quoteText: text }}
      style={{ ...shrink, ...style }}
    />
  ) : (
    <text metadata={{ quoteText: text }} style={{ ...shrink, ...style }}>
      {breakable(text)}
    </text>
  );
}
/** Markdown as native text: paragraphs, headings, lists, quotes and code. */
const Prose = memo(function Prose({
  text,
  style = reading,
  source,
  children,
  code = false,
}: {
  code?: boolean;
  text: string;
  style?: Style;
  children?: ComponentChildren;
  source?: {
    id: string;
    label: string;
    tabIndex: number;
    metadata: Record<string, Json>;
    onSelect: (e: SurfaceEvent) => void;
    onKeyDown: (e: SurfaceEvent) => void;
  };
}) {
  // As v1 reads: paragraphs apart, a list's items close together.
  const groups: Block[][] = [];
  const literal = code || source?.metadata.userMessage === true;
  for (const block of literal ? [] : markdown(text)) {
    const last = groups.at(-1);
    if (block.kind === "li" && last?.[0]?.kind === "li") last.push(block);
    else groups.push([block]);
  }
  return (
    <div
      {...source}
      style={{
        ...column,
        ...shrink,
        gap: t("metrics.inset"),
        ...(source ? { ...target, position: "relative" } : {}),
        // Center single-line prompts within the minimum text selection target.
        ...(source?.metadata.userMessage === true ? { justifyContent: "center" } : {}),
      }}
    >
      {literal ? (
        <text
          metadata={{ quoteText: text }}
          data-pm-variant={code ? "code" : undefined}
          style={style}
        >
          {breakable(text)}
        </text>
      ) : (
        groups.map((g, i) =>
          g.length === 1 ? (
            <ProseBlock key={i} block={g[0]!} style={style} />
          ) : (
            <div
              key={i}
              style={{ ...column, ...shrink, gap: t("metrics.pill_inset") }}
            >
              {g.map((b, j) => (
                <ProseBlock key={j} block={b} style={style} />
              ))}
            </div>
          ),
        )
      )}
      {children}
    </div>
  );
});

/** Space between a table's columns. */
const CELL_GAP = 14;
/** What a table's column asks for, from its cells' words: room in proportion
 * to its longest cell, and never less than its longest word. A character of
 * reading text is about 7 pt; prose wraps past a comfortable measure. */
function columnWidth(cells: string[]) {
  const longest = (parts: string[]) => Math.max(3, ...parts.map((p) => p.length));
  return {
    wants: Math.min(longest(cells), 36),
    least: Math.min(longest(cells.flatMap((c) => c.split(/\s+/))), 18) * 7.5,
  };
}

function ProseBlock({
  block: b,
  style,
}: {
  key?: string | number;
  block: Block;
  style: Style;
}) {
  switch (b.kind) {
    case "p":
      return <Para runs={b.runs} style={style} />;
    case "h":
      return (
        <Para
          runs={b.runs}
          style={{ ...style, fontWeight: t("typography.semibold_weight") }}
        />
      );
    case "li":
      return (
        <div
          style={{
            ...row,
            alignItems: "start",
            gap: t("metrics.gap"),
            paddingLeft: b.depth ? t("metrics.agent_gap") : t("metrics.gap"),
          }}
        >
          <text
            style={{ ...style, color: t("colors.secondary"), flexShrink: 0, fontVariantNumeric: "tabular-nums" }}
          >
            {b.marker}
          </text>
          <Para runs={b.runs} style={{ ...style, flexGrow: 1 }} />
        </div>
      );
    case "quote":
      return (
        <div
          style={{
            ...shrink,
            borderLeftWidth: t("metrics.border"),
            borderColor: t("colors.separator"),
            paddingLeft: t("metrics.inset"),
          }}
        >
          <Para
            runs={b.runs}
            style={{ ...style, color: t("colors.secondary") }}
          />
        </div>
      );
    case "code":
      return (
        <div
          style={{
            ...shrink,
            background: t("colors.fill"),
            borderRadius: t("radius.xs"),
            padding: t("metrics.text_padding"),
          }}
        >
          <text
            metadata={{ quoteText: b.text }}
            data-pm-variant="code"
            style={{
              fontSize: t("typography.minimum"),
              color: t("colors.text"),
              lineHeight: t("typography.dense_leading"),
            }}
          >
            {breakable(b.text)}
          </text>
        </div>
      );
    case "image": {
      const send = useContext(ProseSendContext);
      const basename =
        b.path
          .split(/[?#]/)[0]
          ?.split(/[\\/]/)
          .filter(Boolean)
          .at(-1) ?? b.path;
      const caption = b.alt || basename || "Image";
      const previewRadius = t("metrics.inner_radius");
      return (
        <div
          role="group"
          label={caption}
          style={{ ...card, gap: t("metrics.gap") }}
        >
          {!b.remote && (
            <div
              style={{
                alignSelf: "stretch",
                height: t("metrics.thumbnail_min"),
                position: "relative",
                overflow: "hidden",
                borderRadius: previewRadius,
                background: t("colors.fill"),
                borderWidth: t("metrics.border"),
                borderColor: t("colors.hairline"),
              }}
            >
              <img
                resource={`local-image:${b.path}`}
                alt={caption}
                metadata={{ pmKit: { presence: true } }}
                style={{
                  position: "absolute",
                  inset: "fill",
                  borderRadius: previewRadius,
                }}
              />
            </div>
          )}
          <div
            style={{
              ...row,
              justifyContent: "space-between",
              gap: t("metrics.text_padding"),
            }}
          >
            {send ? (
              <button role="button" label={b.remote ? "Open in Browser" : `Open ${caption}`}
                tabIndex={0} style={{ ...target, ...row, ...shrink, flexGrow: 1 }}
                onClick={() => send({ type: "openMedia", path: b.path, reveal: false })}>
                <text style={fileLabel}>{caption}</text>
              </button>
            ) : <text style={fileLabel}>{caption}</text>}
            {send && !b.remote && <Finder name={caption} path={b.path} send={send} />}
          </div>
        </div>
      );
    }
    case "table": {
      const ground = useContext(GroundContext);
      const rows = [b.headers, ...b.rows];
      const widths = b.headers.map((_, col) =>
        columnWidth(rows.map((cells) => cells[col]!.map((r) => r.t).join(""))),
      );
      return (
        <div
          role="table"
          label="Table"
          style={{ ...column, overflowX: "scroll" }}
          metadata={{ scrollEdge: ground }}
        >
          {rows.map((cells, index) => (
            <div
              key={index}
              role="row"
              style={{
                ...row,
                alignItems: "start",
                minWidth: widths.reduce((sum, w) => sum + w.least + CELL_GAP, -CELL_GAP),
                gap: CELL_GAP,
              }}
            >
              {cells.map((runs, col) => (
                <div
                  key={col}
                  role={index === 0 ? "columnheader" : "cell"}
                  style={{
                    ...shrink,
                    flexGrow: widths[col]!.wants,
                    minWidth: widths[col]!.least,
                    paddingTop: t("metrics.gap"),
                    paddingBottom: t("metrics.gap"),
                  }}
                >
                  <Para
                    runs={runs}
                    style={{
                      ...style,
                      ...(index === 0
                        ? { fontWeight: t("typography.semibold_weight") }
                        : {}),
                    }}
                  />
                </div>
              ))}
            </div>
          ))}
        </div>
      );
    }
    case "rule":
      return <div style={hairline} />;
  }
}

// ── Menus and the thread bar ────────────────────────────────────────────

/** Aero is offered: the picker is harness, then model. */
export function harnessMode(s: Snapshot): boolean {
  return s.catalog.providers.some(([id]) => id === "aero");
}
/** The provider (Settings › Providers) a harness's model runs on: Aero's
 * every model is Powermove inference. */
export function providerGroup(harness: string, model: string): string {
  if (harness === "chatgpt") return "OpenAI";
  if (harness === "claude") return "Anthropic";
  return model === FAKE_MODEL ? "Development" : "Powermove";
}
/** The development switch's demo model. */
const FAKE_MODEL = "fake/model";
/** An Aero catalogue model's own mark, from its provider (`pm/<provider>/<model>`):
 * Claude's for Anthropic, OpenAI's blossom, Pierre's neutral sparkle for the rest
 * (Google's marks need its approval). */
export function aeroModelMark(model: string): string {
  const provider = model.startsWith("pm/") ? model.split("/")[1] : "";
  return provider === "anthropic" ? "claude" : provider === "openai" ? "chatgpt" : "compatible";
}
/** The model the chooser shows: the chosen one, else the one that runs
 * when none is chosen (the provider's default, else the first listed). */
export function harnessModel(s: Snapshot, n?: NativeFacts): string {
  const chosen = s.settings.model;
  if (chosen && chosen !== "default") return chosen;
  const group = n?.modelGroups?.[s.settings.provider];
  return group?.find(([, , on]) => on)?.[0] ?? s.catalog.models[0]?.[0] ?? "";
}
/** The reasoning level the model runs at, always one of its own levels:
 * the chosen one when the model offers it, else the model's default, else
 * its first level ("" for a model with none). */
export function currentEffort(s: Snapshot, efforts: string[]): string {
  const chosen = s.settings.effort;
  if (chosen && efforts.includes(chosen)) return chosen;
  const fallback = s.catalog.defaultEffort;
  return fallback && efforts.includes(fallback) ? fallback : (efforts[0] ?? "");
}
/** How long a picked level shows in the pill without the kernel confirming
 * it, before the pill reads the kernel's again. */
const PICK_SETTLE_MS = 2000;
/** The mark the chooser and the pill show for a harness's model: Claude
 * Code's own, Codex's OpenAI blossom, and the Powermove mark for Aero. */
function providerMark(harness: string, group: string): string {
  if (harness === "claude") return "claude";
  if (harness === "chatgpt") return "chatgpt";
  return group === "Powermove" ? "powermove" : "compatible";
}
/** A model label's context note ("Opus 5.5 (1M context)" → "1M"), when it
 * names one. */
export function modelContext(label: string): string | undefined {
  return label.match(/\(([^)]*?)\s*context[^)]*\)/i)?.[1]?.trim() || undefined;
}
/** A model label without its context note. */
export function modelBase(label: string): string {
  return label.replace(/\s*\([^)]*context[^)]*\)/i, "");
}
/** How the chooser and the pill name a model: its base name, with a short
 * context qualifier ("Opus 5.5 (1M)") when another listed model shares
 * that base name, so two variants never read alike. */
export function chooserName(models: [string, string][], id: string, label: string): string {
  const base = modelBase(label);
  const context = modelContext(label);
  const shared = models.some(([other, text]) => other !== id && modelBase(text) === base);
  return context && shared ? `${base} (${context})` : base;
}
/** The account heading a harness's model is listed under in the chooser. */
export function accountHeading(harness: string, model: string, n?: NativeFacts): string {
  if (harness === "chatgpt") return n?.accounts?.chatgpt ?? "ChatGPT";
  if (harness === "claude") return n?.accounts?.claude ?? "Claude";
  return model === FAKE_MODEL ? "Development" : "Powermove";
}
/** A chooser heading's small mark: its provider's. */
function headingIcon(heading: string): string {
  if (heading === "ChatGPT" || heading === "OpenAI API key") return "provider.chatgpt";
  if (heading === "Claude" || heading === "Anthropic API key") return "provider.claude";
  return heading === "Powermove" ? "provider.powermove" : "provider.compatible";
}
/** Each harness's own mark in the chooser's rail. */
function harnessMark(harness: string): string {
  return harness === "aero" ? "powermove" : harness === "chatgpt" ? "chatgpt" : "claude";
}
/** The chosen harness has no account yet (Aero: the Powermove account): the
 * chooser leads to Settings › Providers. */
export function harnessSignedOut(s: Snapshot, n: NativeFacts): boolean {
  return (
    harnessMode(s) &&
    s.runId === null &&
    (n.connection === "waiting" || (n.connection === "unavailable" && !!n.signedOut))
  );
}
/** Aero signed in on Free: it needs a plan. Honest and quiet (no fault, no
 * Try Again); Subscribe… leads to Settings › Account. */
export function aeroNeedsPlan(s: Snapshot, n: NativeFacts): boolean {
  return s.settings.provider === "aero" && n.connection === "unavailable" && !n.signedOut && !!n.aero?.needsPlan;
}
/** What Aero needs before it can run in this project: a plan of whoever pays
 * there. */
export function needsPlanCopy(aero: NativeFacts["aero"]): string {
  const { team, couldMoveTo } = aero ?? {};
  const move = couldMoveTo ? `ove this project to ${couldMoveTo} to use its credits.` : null;
  if (!team) return move ? `Subscribe to Aerolite, or m${move}` : "Subscribe to Aerolite.";
  if (team.owner) return `${team.name} has no plan.${move ? ` You can also m${move}` : ""}`;
  return `${team.name} has no plan. Ask an owner to choose one${move ? `, or m${move}` : "."}`;
}
/** The button for it, when there is something the person can do. */
export function needsPlanAction(aero: NativeFacts["aero"]): string | null {
  return aero?.team ? (aero.team.owner ? "Choose a Plan" : null) : "Subscribe";
}
/** Quiet credit notice copy for Aero once 80% or 95% of monthly credits are used. */
export function aeroLowCreditsCopy(
  low: NonNullable<NonNullable<NativeFacts["aero"]>["lowCredits"]>,
  team?: string,
): string {
  const fmt = (v: number) => v.toLocaleString("en-US");
  const almost = low.level === "critical";
  const head = team
    ? `${team} is ${almost ? "almost out of" : "low on"} credits`
    : almost ? "Almost out of credits" : "Low on credits";
  const reset = low.resets ? ` · resets ${low.resets}` : "";
  return `${head}: ${fmt(low.remaining)} of ${fmt(low.included)} left${reset}`;
}
/** The one quiet line under a signed-out composer: what the chosen harness
 * runs on, and where to sign in. One line at the narrowest dock. */
export function signInCopy(harness: string): string {
  if (harness === "chatgpt") return "Sign in to ChatGPT in Settings › Providers";
  if (harness === "claude") return "Sign in to Claude in Settings › Providers";
  return "Sign in to Powermove in Settings › Providers";
}
/** One row of the window's field menu (the kit's searchable menu). */
export interface MenuOption {
  label: string;
  value: string;
  checked?: boolean;
  detail?: string;
  default?: boolean;
  /** The section it is listed under. */
  category?: string;
  /** Stable provider ID for model rows. */
  provider?: string;
  /** Choosing it keeps the menu open (a provider: its models follow). */
  stays?: boolean;
  /** Quiet status text, not a choice; with a provider, a greyed row in
   * that provider's group (its `detail` on the right). */
  informational?: boolean;
  /** Where a chooser row stands (harness, heading, model, connect,
   * effort, action). */
  kind?: string;
  /** The row's small mark (a symbol name). */
  icon?: string;
  /** Shown greyed, never chosen. */
  disabled?: boolean;
  /** The row's hover trashcan answers this value (the thread picker's). */
  deleteValue?: string;
}
/** Opens the field menu at `anchor` (a node id); answers the chosen
 * value, or null when it closed unchosen. */
export type Menu = (request: {
  anchor: number;
  placeholder: string;
  options: MenuOption[];
  /** Composer pop-ups track their button rather than the legacy field menu.
   * `chooser`: one of the pill's own menus (the model picker, or with
   * `menu: "effort"` the reasoning menu). */
  picker?: "model" | "access" | "add" | "chooser" | "threads";
  /** Asked for by typing in the composer, which gets the keyboard back.
   * `names`: the window lists what the project holds (layers, compositions,
   * media) and answers with a name. */
  typed?: "commands" | "names";
  /** Which of the pill's menus a `chooser` request opens. */
  menu?: "effort";
  /** The model picker's usage monitor (Aero's credits, plan, reset day). */
  usage?: [string, string][];
  search?: boolean;
  /** New rows for the menu still open after a row that stays was chosen. */
  update?: boolean;
  /** Change the open model menu's rows without replacing its pending choice. */
  refresh?: boolean;
}) => Promise<unknown>;
/** A borderless trigger in a bar or header that opens the window's menu:
 * its value, then the pop-up chevron (as a bar NSPopUpButton). */
function Trigger({
  id,
  label,
  text,
  disabled,
  open,
  tone = "colors.secondary",
  fixed,
  inset = "metrics.gap",
}: {
  id: string;
  label: string;
  text: string;
  disabled?: boolean;
  open: (anchor: number) => void;
  tone?: string;
  /** A short label (an effort) keeps its width; the model's name gives way. */
  fixed?: boolean;
  /** The words' distance from the pill's edge. */
  inset?: string;
}) {
  return (
    <UI.ToolbarItem
      id={id}
      label={label}
      aria-haspopup="menu"
      disabled={disabled}
      onClick={(event) => {
        if (!disabled) open(Number(event.currentTarget));
      }}
      style={{
        ...row,
        ...(fixed ? { flexShrink: 0 } : shrink),
        gap: t("metrics.pill_inset"),
        paddingLeft: t(inset),
        paddingRight: t(inset),
        borderRadius: t("metrics.inner_radius"),
        color: t(tone),
      }}
    >
      <text
        style={{
          ...quiet,
          ...shrink,
          color: t(tone),
          whiteSpace: "nowrap",
          textOverflow: "ellipsis",
        }}
      >
        {text}
      </text>
      <div
        metadata={{ symbol: "chevron.down" }}
        style={{
          color: t("colors.muted"),
          symbolSize: t("metrics.symbol_inline"),
          flexShrink: 0,
        }}
      />
    </UI.ToolbarItem>
  );
}
/** The dock always shows both menu affordances when effort is available.
 * The popover uses a split pill and reveals its second chevron on hover. */
function ModelChooser({
  docked,
  mark,
  model,
  effort,
  effortText = effort,
  disabled,
  opened,
  openModels,
  openEffort,
  signedOut = false,
  narrowest = false,
}: {
  docked: boolean;
  /** The provider mark before the name in the popover. */
  mark: string | null;
  model: string;
  /** Null for a model with no effort levels. */
  effort: string | null;
  /** The effort as shown: its short name at the narrowest dock. */
  effortText?: string | null;
  disabled: boolean;
  opened: string | null;
  openModels: (anchor: number) => void;
  openEffort: (anchor: number) => void;
  /** The Powermove harness has no account: the name reads "Sign in to
   * Powermove" (or "Connect a provider") and its menu leads to Settings ›
   * Providers. */
  signedOut?: boolean;
  /** The narrowest dock: past the effort's room the name ends in an
   * ellipsis instead of being cut. */
  narrowest?: boolean;
}) {
  const ink = t(disabled ? "colors.faint" : docked ? "colors.text" : "colors.secondary");
  const quietInk = t(disabled ? "colors.faint" : docked ? "colors.secondary" : "colors.muted");
  const split = effort !== null;
  const chevron = (open: boolean, reveal: boolean) => (
    <div
      metadata={{ symbol: "composer.chevron", turn: open, ...(reveal && !docked ? { pill: "reveal" } : {}) }}
      style={{
        flexShrink: 0,
        width: t(docked ? "metrics.symbol_inline" : "metrics.composer_symbol"),
        height: t(docked ? "metrics.symbol_inline" : "metrics.composer_symbol"),
        symbolSize: t(docked ? "metrics.symbol_inline" : "metrics.composer_symbol"),
        marginLeft: t("space.xs"),
        color: quietInk,
      }}
    />
  );
  // No tooltips: the part's own text names it, and a tooltip would stand
  // over the composer under the pointer.
  const part = (
    which: "model" | "effort",
    label: string,
    open: (anchor: number) => void,
    flexible: boolean,
    children: ComponentChildren,
  ) => (
    <button
      id={`agent-${which}`}
      role="button"
      tabIndex={0}
      label={label}
      disabled={disabled}
      open={opened === which}
      aria-haspopup="menu"
      aria-expanded={opened === which}
      metadata={{ menuAnchor: true, ...(!docked ? { pill: "part" } : {}) }}
      preventDefault={{ keydown: ["Enter", " "] }}
      onClick={(e) => {
        if (!disabled) open(Number(e.currentTarget));
      }}
      onKeyDown={(e) => {
        if (disabled || e.repeat || e.metaKey || e.ctrlKey || e.altKey) return;
        if (e.key === "Enter" || e.key === " ") open(Number(e.currentTarget));
      }}
      style={{
        ...target,
        ...row,
        // A part that keeps its width still clips: the hidden chevron
        // folds into it rather than showing past the name. At the
        // narrowest dock the effort gives way before the model's name does.
        ...(flexible
          ? { ...shrink, ...(narrowest && which === "effort" ? { flexShrink: 8 } : {}) }
          : { flexShrink: 0, overflow: "hidden" }),
        height: t("metrics.hit"),
        paddingLeft: t(docked ? "space.xs" : "space.sm"),
        paddingRight: t(docked ? "space.xs" : "space.sm"),
        borderRadius: t("metrics.inner_radius"),
      }}
    >
      {children}
    </button>
  );
  return (
    <div id="agent-chooser" metadata={docked ? undefined : { pill: "group" }} style={{ ...row, ...shrink }}>
      {part(
        "model",
        signedOut ? model : `Model, ${model}`,
        openModels,
        // The model's name gives way last: Approvals, then the effort, do;
        // at the narrowest dock it ends in an ellipsis rather than a cut.
        narrowest,
        <>
          {!docked && mark !== null && (
            <div
              metadata={{ symbol: `provider.${mark}` }}
              style={{
                flexShrink: 0,
                width: t("metrics.symbol_panel"),
                height: t("metrics.symbol_panel"),
                symbolSize: t("metrics.symbol_panel"),
                marginRight: t(docked ? "space.xs" : "space.sm"),
                color: ink,
              }}
            />
          )}
          <text
            style={{
              ...shrink,
              fontSize: t(docked ? "typography.minimum" : "typography.body"),
              ...(docked ? { fontWeight: t("typography.medium_weight") } : {}),
              color: ink,
              whiteSpace: "nowrap",
              textOverflow: "ellipsis",
            }}
          >
            {modelBase(model)}
          </text>
          {chevron(opened === "model", split)}
        </>,
      )}
      {split &&
        part(
          "effort",
          `Reasoning effort, ${effort}`,
          openEffort,
          true,
          <>
            <text
              style={{
                ...shrink,
                fontSize: t(docked ? "typography.minimum" : "typography.body"),
                color: quietInk,
                whiteSpace: "nowrap",
                textOverflow: "ellipsis",
              }}
            >
              {effortText}
            </text>
            {chevron(opened === "effort", false)}
          </>,
        )}
    </div>
  );
}
/** Threads by what they're doing: each top-level thread with its
 * subthreads, working ones (any of them busy) first, each section in the
 * list's own order. */
export function threadSections<T extends { thread: { busy: boolean }; depth: number }>(
  rows: T[],
): (T & { working: boolean })[] {
  const families: T[][] = [];
  for (const r of rows) {
    if (r.depth === 0 || !families.length) families.push([r]);
    else families.at(-1)!.push(r);
  }
  const marked = families.map((f) => ({ f, working: f.some((r) => r.thread.busy) }));
  return [...marked.filter((m) => m.working), ...marked.filter((m) => !m.working)].flatMap(
    ({ f, working }) => f.map((r) => ({ ...r, working })),
  );
}
/** The other projects' threads, a project's together: the project last
 * worked in first. */
function elsewhere(s: Snapshot) {
  const projects = new Map<string, NonNullable<Snapshot["elsewhere"]>>();
  for (const thread of s.elsewhere ?? [])
    projects.set(thread.project, [...(projects.get(thread.project) ?? []), thread]);
  return [...projects.values()].flat();
}
function Header({
  s,
  n,
  send,
  menu,
}: {
  s: Snapshot;
  n: NativeFacts;
  send: Send;
  menu?: Menu;
}) {
  const popover = n.presentation === "popover";
  const title = threadName(s.threadTitle || "");
  // Switching while a change is applied would leave it half done.
  const blocked = s.composerDisabled;
  return (
    // The popover shows it as the window's header. Docked, it is the panel's
    // own first row: a thread's name in the dock's tab row takes its width
    // from the tabs.
    <div
      id="agent-header"
      {...(popover ? { "data-pm-slot": "header" } : {})}
      role="group"
      label="Agent threads"
      style={{
        ...row,
        flexShrink: 0,
        gap: t("metrics.pill_inset"),
        height: t(popover ? "metrics.header" : "metrics.control"),
        // Docked, the name starts where the messages' words do.
        paddingLeft: t(popover ? "metrics.gap" : "metrics.text_padding"),
        paddingRight: t(popover ? "metrics.gap" : "metrics.text_padding"),
      }}
    >
      <Trigger
        id="agent-threads"
        label={
          blocked
            ? "Finish applying the current change to switch threads"
            : `Switch thread, ${title}`
        }
        // The trigger names the thread it shows.
        text={title}
        inset={popover ? "metrics.gap" : "metrics.text_padding"}
        tone={popover ? "colors.text" : "colors.secondary"}
        disabled={!menu || blocked}
        open={(anchor) => {
          const threads = s.threads ?? [];
          void menu?.({
            anchor,
            // The composer's own picker: searchable, each row with its
            // hover trashcan (the host asks before it deletes).
            picker: "threads",
            search: true,
            placeholder: "Search threads…",
            options: [
              ...(blocked ? [] : [{ label: "New Thread", value: "new" }]),
              // What's working first, then the rest; a thread keeps its
              // subthreads under it, in its section.
              ...threadSections(nestedThreads(threads)).map(({ thread: t, depth, working }) => ({
                label: `${"  ".repeat(depth)}${depth ? "↳ " : ""}${threadName(t.title)}${t.busy ? " · Working…" : ""}`,
                value: `thread:${t.id}`,
                checked: t.id === s.threadId,
                category: working ? "Working" : "Earlier",
                deleteValue: `delete:${t.id}`,
              })),
              // The other projects', each under its project's name.
              ...(blocked ? [] : elsewhere(s)).map((t) => ({
                label: threadName(t.title),
                value: `bring:${t.project}:${t.id}`,
                category: t.projectName || "Other Projects",
              })),
            ],
          }).then((choice) => {
            if (typeof choice !== "string") return;
            if (choice === "new") send({ type: "newThread" });
            else if (choice.startsWith("bring:")) {
              const [, project, ...id] = choice.split(":");
              send({ type: "bringThread", project: project!, id: id.join(":") });
            } else if (choice.startsWith("thread:")) {
              const id = choice.slice(7);
              if (id !== s.threadId && !blocked)
                send({ type: "switchThread", id });
            } else if (choice.startsWith("delete:"))
              send({ type: "deleteThread", id: choice.slice(7) });
          });
        }}
      />
      <div style={{ flexGrow: 1 }} />
      <UI.ToolbarItem
        id="agent-new"
        label="New Thread"
        title="New Thread"
        disabled={blocked}
        metadata={{ symbol: "plus" }}
        style={{ flexShrink: 0, symbolSize: t("metrics.symbol_panel") }}
        onClick={() => {
          if (!blocked) send({ type: "newThread" });
        }}
      />
      {popover && (
        <UI.ToolbarItem
          id="agent-presentation"
          label="Pin to Workspace"
          title="Pin to Workspace"
          metadata={{ symbol: "pin" }}
          style={{ flexShrink: 0, symbolSize: t("metrics.symbol_panel") }}
          onClick={() => send({ type: "shell", action: "pin" })}
        />
      )}
    </div>
  );
}

function SubthreadBar({ s, send }: { s: Snapshot; send: Send }) {
  const path = threadPath(s.threads ?? [], s.threadId);
  if (path.length < 2) return null;
  const active = path.at(-1)!;
  return (
    <div
      id="agent-subthread"
      role="group"
      label="Thread path"
      style={{
        ...column,
        gap: t("metrics.gap"),
        background: t("colors.fill"),
        borderRadius: t("metrics.inner_radius"),
        marginLeft: t("metrics.text_padding"),
        marginRight: t("metrics.text_padding"),
        padding: t("metrics.gap"),
      }}
    >
      <div style={{ ...row, flexWrap: "wrap", gap: t("metrics.gap") }}>
        {path.slice(0, -1).map((thread) => (
          <UI.ToolbarItem
            key={thread.id}
            label={`Back to ${threadName(thread.title)}`}
            onClick={() => send({ type: "switchThread", id: thread.id })}
            disabled={s.composerDisabled}
          >
            <text style={quiet}>{threadName(thread.title)} ›</text>
          </UI.ToolbarItem>
        ))}
        <text style={quiet}>{threadName(active.title)}</text>
      </div>
      <text style={faint}>
        {active.kind === "subagent"
          ? active.busy
            ? "A subagent is working here. Your messages go to it."
            : "A subagent worked here. Send a message to start a new turn."
          : "The agent started this thread."}
      </text>
    </div>
  );
}

// ── Empty state and connection ───────────────────────────────────────────

function Welcome({
  s,
  n,
  send,
  compact,
}: {
  s: Snapshot;
  n: NativeFacts;
  send: Send;
  compact: boolean;
}) {
  const explanation = n.extensionContext
    ? "Build and improve your extensions."
    : s.settings.access === "editor"
      ? "Your ideas. Editable motion."
      : "Create, research, and build with your project.";
  return (
    <div
      id="agent-welcome"
      role="group"
      label="Make your next move"
      style={{
        ...column,
        flexShrink: 0,
        paddingTop: t("metrics.agent_gap"),
        gap: t(compact ? "space.hair" : "space.md"),
      }}
    >
      {/* The heading's words start where the rows' words do. */}
      <div style={{ ...column, gap: t("metrics.gap"), paddingLeft: t("metrics.text_padding") }}>
        <text
          id="agent-welcome-title"
          style={{
            ...strong,
            fontSize: t("typography.title"),
            ...(compact ? { lineHeight: t("typography.dense_leading") } : {}),
          }}
        >
          Make your next move
        </text>
        {!compact && !aeroNeedsPlan(s, n) && (
          <text id="agent-welcome-description" style={quiet}>
            {explanation}
          </text>
        )}
        {aeroNeedsPlan(s, n) && (
          <div
            id="agent-welcome-plan"
            style={{
              // More than the few words that fit beside the button go above it.
              ...(n.aero?.team || n.aero?.couldMoveTo ? { alignItems: "flex-start" as const } : row),
              gap: t("metrics.gap"),
            }}
          >
            <text style={quiet}>{needsPlanCopy(n.aero)}</text>
            {needsPlanAction(n.aero) && (
              <button
                id="agent-welcome-subscribe"
                role="button"
                tabIndex={0}
                label={needsPlanAction(n.aero)!}
                onClick={() => send({ type: "subscribe" })}
                style={{ ...target, color: t("colors.accent_text") }}
              >
                <text style={{ ...strong, color: t("colors.accent_text") }}>{`${needsPlanAction(n.aero)}…`}</text>
              </button>
            )}
          </div>
        )}
      </div>
      <div
        id="agent-suggestions"
        style={{ ...column, gap: t("space.hair") }}
      >
        {(n.extensionContext || !s.starters?.length
          ? suggestions(s.settings.access, n.extensionContext)
          : s.starters
        )
          // A short panel shows the first two whole rather than slicing a
          // third under the composer.
          .slice(0, compact ? 2 : 3)
          .map(
          ([label, prompt]) => (
            <button
              key={label}
              role="button"
              label={label}
              tabIndex={0}
              onClick={() =>
                send({
                  type: "draft",
                  text: prompt,
                  selection: [prompt.length, prompt.length],
                  base: s.draft.text,
                })
              }
              // A quiet row: the words on the panel's own ground, washed
              // under the pointer; the chevron says it fills the composer.
              metadata={{ hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
              style={{
                ...target,
                ...row,
                gap: t("metrics.gap"),
                flexShrink: 0,
                minHeight: t("metrics.hit"),
                paddingLeft: t("metrics.text_padding"),
                paddingRight: t("metrics.text_padding"),
                borderRadius: t("metrics.inner_radius"),
              }}
            >
              <text
                style={{
                  ...shrink,
                  flexGrow: 1,
                  color: t("colors.text"),
                  fontSize: t("typography.body"),
                }}
              >
                {label}
              </text>
              <div
                metadata={{ symbol: "chevron.right" }}
                style={{
                  flexShrink: 0,
                  color: t("colors.muted"),
                  symbolSize: t("metrics.symbol_inline"),
                }}
              />
            </button>
          ),
        )}
      </div>
    </div>
  );
}
function Gate({
  s,
  n,
  send,
  compact,
}: {
  s: Snapshot;
  n: NativeFacts;
  send: Send;
  compact: boolean;
}) {
  const provider = s.settings.provider;
  const name = providerName(provider);
  const local = provider === "compatible";
  const checking = n.connection === "checking";
  const waiting = n.connection === "waiting";
  const fault = n.connection === "unavailable" && !n.signedOut;
  const heading = checking
    ? "Checking connection…"
    : waiting
      ? `Finish connecting ${name}`
      : local
        ? "Bring your own model"
        : `Connect ${name}`;
  // Signed out is the plain ask (v1.2.0's gate): the reason is for a fault.
  const body = checking
    ? `Checking your ${name} connection.`
    : (!n.signedOut && n.reason) ||
      n.signInFailure ||
      (local
        ? here("Run a model on this Mac with Ollama or LM Studio, or use an API key from OpenRouter, OpenAI, Anthropic, Google and others.")
        : `Use your ${name} subscription to power the Powermove agent.`);
  return (
    <div
      id="agent-connect"
      role="group"
      label="Connect your agent"
      style={{
        ...column,
        gap: t("metrics.inset"),
        ...(compact ? {} : { flexGrow: 1, justifyContent: "center" }),
      }}
    >
      {/* v1.2.0's provider switch: the kit's one segmented control. */}
      <div style={{ ...row, justifyContent: "center" }}>
        <UI.SegmentedControl
          id="agent-connect-provider"
          label="Connection provider"
          value={provider}
          options={s.catalog.providers.map(([id, label]) => ({
            id,
            label: id === "compatible" ? "API / local" : label,
          }))}
          onChange={(id) => {
            if (id !== provider) send({ type: "setProvider", provider: id });
          }}
        />
      </div>
      {fault ? (
        <ErrorNotice
          raw={n.reason || `Powermove couldn’t start its ${name} service.`}
          fallbackTitle={`${name} couldn’t start`}
          retry={() => send({ type: "retryConnection" })}
          id="agent-connect-error"
        />
      ) : (
        <div style={{ ...card }} role="status" label={`${heading}. ${body}`}>
          <text style={strong}>{heading}</text>
          <text style={quiet}>{body}</text>
          <div style={{ ...row }}>
            <UI.PushButton
              id="agent-connect-action"
              style={cardControl}
              role="default"
              label={
                checking
                  ? "Checking…"
                  : waiting
                    ? "Waiting for sign-in…"
                    : local
                      ? "Open Settings"
                      : `Connect ${name}`
              }
              disabled={checking || waiting}
              onClick={() =>
                send(local ? { type: "openSettings" } : { type: "connect" })
              }
            />
            {waiting && n.signInCode && (
              <UI.PushButton
                id="agent-connect-enter-code"
                style={cardControl}
                label="Enter Code…"
                onClick={() => send({ type: "enterSignInCode" })}
              />
            )}
            {waiting && n.signInPage && (
              <UI.PushButton
                id="agent-connect-open-page"
                style={cardControl}
                label="Open Sign-In Page"
                onClick={() => send({ type: "openSignInPage" })}
              />
            )}
            {waiting && (
              <UI.PushButton
                id="agent-connect-cancel"
                style={cardControl}
                label="Cancel"
                onClick={() => send({ type: "cancelSignIn" })}
              />
            )}
          </div>
        </div>
      )}
      {(!local || fault) && (
        <div style={{ ...row, justifyContent: "center" }}>
          <button
            role="button"
            label="Connection settings"
            tabIndex={0}
            onClick={() => send({ type: "openSettings" })}
            style={{
              ...target,
              ...row,
              gap: t("metrics.gap"),
              borderRadius: t("metrics.inner_radius"),
            }}
          >
            <text style={faint}>Connection settings</text>
            <div
              metadata={{ symbol: "chevron.right" }}
              style={{
                color: t("colors.muted"),
                symbolSize: t("metrics.symbol_inline"),
              }}
            />
          </button>
        </div>
      )}
    </div>
  );
}

// ── Errors ───────────────────────────────────────────────────────────────

/** What an interrupted run's saved checkpoint says it did, in a person's
 * words (the host words it for the agent that resumes it). */
export function interruptedSummary(summary: string): string {
  const saved = /^Last saved completed edit operations: (.+?)\. Later or unfinished edits/s.exec(summary);
  return saved
    ? `Saved before it stopped: ${saved[1]}. Its edits stay in the project.`
    : "Its edits so far stay in the project.";
}
/** The thread's last run stopped with the app (it quit or crashed): Resume
 * asks its saved request again, with the directions it was given on the
 * way; Dismiss keeps its work in the thread and closes the notice. */
function InterruptedNotice({ run, send }: { run: InterruptedRun; send: Send }) {
  const dropped = run.directionsDropped ?? 0;
  const reason = !run.requestAvailable
    ? run.unavailableReason ?? "Its request wasn’t saved."
    : run.requiresComputerConsent && run.canResume !== true
      ? "Approve Full Access again to resume it."
      : "";
  const message = [
    interruptedSummary(run.appliedSummary),
    dropped > 0
      ? `${dropped === 1 ? "One earlier direction wasn’t" : `${dropped} earlier directions weren’t`} kept.`
      : "",
    reason,
  ]
    .filter(Boolean)
    .join(" ");
  const title = "This run stopped when Powermove closed";
  return (
    <div id="agent-interrupted" role="status" label={`${title}. ${message}`} style={card}>
      <div style={{ ...row, gap: t("metrics.text_padding") }}>
        <div
          metadata={{ symbol: "arrow.clockwise.circle" }}
          style={{
            color: t("colors.muted"),
            symbolSize: t("metrics.symbol_panel"),
            flexShrink: 0,
          }}
        />
        <text style={{ ...strong, ...shrink }}>{title}</text>
      </div>
      <div style={{ ...column, gap: t("metrics.text_padding"), paddingLeft: t("metrics.hit") }}>
        <text style={{ ...quiet, ...shrink }}>{message}</text>
        {(run.canResume === true || run.canDismiss === true) && (
          <div style={{ ...row, gap: t("metrics.text_padding") }}>
            {run.canResume === true && (
              <UI.PushButton
                id="agent-interrupted-resume"
                style={cardControl}
                role="default"
                label="Resume"
                onClick={() => send({ type: "resumeInterrupted", runId: run.runId })}
              />
            )}
            {run.canDismiss === true && (
              <UI.PushButton
                id="agent-interrupted-dismiss"
                style={cardControl}
                label="Dismiss"
                onClick={() => send({ type: "dismissInterrupted", runId: run.runId })}
              />
            )}
          </div>
        )}
      </div>
    </div>
  );
}
/** What a failed turn left in the project, in words: the person reads
 * whether their project changed before deciding to try again. */
function keptLine({ edits, steps, label }: ReturnType<typeof keptBefore>): string | undefined {
  if (edits === 1 && label) return `Kept from before it stopped: ${label}.`;
  if (edits === 1) return "The edit it made before stopping is kept.";
  if (edits > 1) return `The ${edits} edits it made before stopping are kept.`;
  if (steps > 0) return "Nothing in the project changed.";
  return undefined;
}
function ErrorNotice({
  raw,
  retry,
  retryDisabled,
  fallbackTitle,
  signIn,
  id,
  who,
  kept,
}: {
  raw: string;
  /** The provider that failed, named in the title. */
  who?: string;
  /** What the failed turn left in the project, in a line of its own. */
  kept?: string;
  retry?: () => void;
  retryDisabled?: boolean;
  fallbackTitle?: string;
  /** A failed sign-in offers the provider's sign-in, not only a retry. */
  signIn?: () => void;
  id: string;
}) {
  const [open, setOpen] = useState(false);
  const p = presentError(raw, who);
  const reconnect = p.title === SIGN_IN_TITLE ? signIn : undefined;
  const title =
    fallbackTitle && p.title === "Something needs attention"
      ? fallbackTitle
      : p.title;
  // When nothing was translated the message already is the raw text.
  const details = p.details !== p.message ? p.details : "";
  return (
    <div id={id} role="alert" label={`${title}. ${p.message}`} style={{ ...column, gap: t("space.xs") }}>
      <div style={row}>
        <div style={glyphColumn}>
          <div
            metadata={{ symbol: "exclamationmark.triangle" }}
            style={{
              color: t("colors.danger"),
              symbolSize: t("metrics.symbol_inline"),
              flexShrink: 0,
            }}
          />
        </div>
        <text style={{ ...strong, ...shrink, fontSize: t("typography.body") }}>{title}</text>
      </div>
      <div
        style={{
          ...column,
          gap: t("metrics.text_padding"),
          paddingLeft: t("metrics.hit"),
        }}
      >
        <text style={{ ...quiet, ...shrink }}>{p.message}</text>
        {kept && <text style={{ ...quiet, ...shrink, color: t("colors.text") }}>{kept}</text>}
        {(retry || reconnect || details) && (
          <div style={{ ...row, gap: t("metrics.text_padding") }}>
            {reconnect && (
              <UI.PushButton
                id={`${id}-sign-in`}
                style={cardControl}
                role="default"
                label="Sign In Again"
                onClick={reconnect}
              />
            )}
            {retry && (
              <UI.PushButton
                id={`${id}-retry`}
                style={cardControl}
                label="Try Again"
                disabled={retryDisabled}
                onClick={retryDisabled ? undefined : retry}
              />
            )}
            <div style={{ flexGrow: 1 }} />
            {details && (
              <button
                role="button"
                label={open ? "Hide details" : "Details"}
                aria-expanded={open}
                tabIndex={0}
                onClick={() => setOpen(!open)}
                style={{
                  ...target,
                  ...row,
                  gap: t("metrics.gap"),
                  height: t("metrics.hit"),
                  paddingLeft: t("metrics.text_padding"),
                  paddingRight: t("metrics.gap"),
                  borderRadius: t("radius.xs"),
                }}
              >
                <text style={faint}>Details</text>
                <div
                  metadata={{ symbol: open ? "chevron.up" : "chevron.down" }}
                  style={{
                    color: t("colors.muted"),
                    symbolSize: t("metrics.symbol_inline"),
                  }}
                />
              </button>
            )}
          </div>
        )}
        {details && open && (
          <div
            style={{
              ...shrink,
              background: t("colors.panel_secondary"),
              borderRadius: t("radius.xs"),
              padding: t("metrics.text_padding"),
            }}
          >
            <text
              data-pm-variant="code"
              style={{
                fontSize: t("typography.minimum"),
                color: t("colors.secondary"),
                lineHeight: t("typography.dense_leading"),
              }}
            >
              {breakable(details)}
            </text>
          </div>
        )}
      </div>
    </div>
  );
}

// ── Conversation ─────────────────────────────────────────────────────────

interface Local {
  open: Record<string, boolean>;
  toggle: (key: string, value: boolean) => void;
  typed: Record<string, string>;
  type: (key: string, text: string) => void;
}

/** Show the result of the most recent clipboard write. */
function CopyButton({ text, label, send }: { text: string; label: string; send: Send }) {
  const [status, setStatus] = useState<"Copy" | "Copied" | "Copy failed">("Copy");
  const attempt = useRef(0);
  useLayoutEffect(() => {
    if (status === "Copy") return;
    const timer = setTimeout(() => setStatus("Copy"), 1200);
    return () => clearTimeout(timer);
  }, [status]);
  return (
    <button
      role="button"
      label={label}
      title={status}
      tabIndex={0}
      onClick={async () => {
        const current = ++attempt.current;
        setStatus("Copy");
        try {
          await send({ type: "copy", text });
          if (current === attempt.current) setStatus("Copied");
        } catch {
          if (current === attempt.current) setStatus("Copy failed");
        }
      }}
      metadata={{
        symbol: status === "Copied" ? "checkmark"
          : status === "Copy failed" ? "exclamationmark.triangle.fill" : "doc.on.doc",
        hoverGroup: true,
        hoverStyle: { background: t("colors.hover") },
      }}
      style={{
        ...target,
        ...row,
        flexShrink: 0,
        justifyContent: "center",
        width: t("metrics.hit"),
        height: t("metrics.hit"),
        borderRadius: t("metrics.inner_radius"),
        color: t("colors.muted"),
        symbolSize: t("metrics.symbol_inline"),
      }}
    />
  );
}

function UserMessageView({
  m,
  send,
  pending,
  retry,
  told,
  divided,
  whole,
  onWhole,
}: {
  key?: string | number;
  m: Message;
  send: Send;
  /** A long message stands open (else its first lines). */
  whole?: boolean;
  onWhole: (whole: boolean) => void;
  pending?: boolean;
  retry?: () => void;
  /** Its failure is the error card right after it, which has Try Again. */
  told?: boolean;
  /** Leave a little space between turns. */
  divided?: boolean;
}) {
  const text = str(m.value.text);
  const first = foldedMessage(text);
  const files = Array.isArray(m.value.attachments) ? m.value.attachments : [];
  const citations = Array.isArray(m.value.citations) ? m.value.citations : [];
  const delivery =
    m.value.delivery === "failed" && !told
      ? "Couldn’t send"
      : m.value.delivery === "resent"
        ? "Sent again"
        : null;
  const steering = !delivery && (pending || m.value.delivery === "steering");
  const status = delivery ?? (steering ? "Steering" : null);
  const shown =
    text ||
    (files.length
      ? `Attached ${files.length} file${files.length === 1 ? "" : "s"}`
      : "");
  return (
    <div
      role="listitem"
      label={status ? `You said: ${shown} (${status})` : `You said: ${shown}`}
      metadata={{ rowId: m.rowId, hoverGroup: true }}
      style={{
        ...row,
        justifyContent: "end",
        gap: t("space.xs"),
        paddingLeft: t("space.md"),
        ...(divided ? { paddingTop: t("metrics.gap") } : {}),
      }}
    >
      {/* Copy stands in the bubble's gutter, only under the pointer. */}
      <div style={{ ...row, width: t("metrics.hit"), height: t("metrics.hit"), flexShrink: 0 }}>
        {text && (
          <div metadata={{ hoverOnly: true }} style={row}>
            <CopyButton text={text} label="Copy message" send={send} />
          </div>
        )}
      </div>
      <div
        style={{
          ...column,
          ...shrink,
          alignItems: "end",
          gap: t("metrics.gap"),
        }}
      >
        {files.length > 0 && (
          <div
            style={{
              ...row,
              flexWrap: "wrap",
              justifyContent: "end",
              gap: t("metrics.gap"),
            }}
          >
            {files.map((f, i) => (
              <AttachmentTile key={i} a={obj(f)} shown={files.length === 1 ? "alone" : "sent"} send={send} />
            ))}
          </div>
        )}
        {(citations.length > 0 || text || steering || delivery) && (
          <div
            style={{
              ...column,
              ...shrink,
              background: t("colors.field"),
              borderRadius: t("metrics.panel_radius"),
              paddingLeft: t("space.xl"),
              paddingRight: t("space.xl"),
              paddingTop: t("space.lg"),
              paddingBottom: t("space.lg"),
              gap: t("space.xs"),
            }}
          >
            {citations.map((value, i) => {
              const q = obj(value);
              return (
                <div
                  key={i}
                  role="group"
                  label={`Quoted: ${str(q.text)}`}
                  style={{ ...column, ...citationChip, ...cardControl }}
                >
                  <text style={quiet}>{"❝ " + str(q.text)}</text>
                  {str(q.comment) && (
                    <text style={reading}>{str(q.comment)}</text>
                  )}
                </div>
              );
            })}
            {text && <QuoteSource id={m.rowId} text={first === null || whole ? text : first} userMessage />}
            {first !== null && (
              <button
                role="button"
                label={whole ? "Show less" : "Show whole message"}
                aria-expanded={whole === true}
                tabIndex={0}
                onClick={() => onWhole(!whole)}
                style={{ ...target, ...row, height: t("metrics.hit") }}
              >
                <text style={quiet}>{whole ? "Show Less" : "Show More"}</text>
              </button>
            )}
            {steering && (
              <text role="status" label="Not read yet" style={faint}>
                Not read yet
              </text>
            )}
            {delivery &&
              (retry ? (
                <div style={{ ...row, gap: t("metrics.gap") }}>
                  <text style={{ ...faint, whiteSpace: "nowrap" }}>{delivery}</text>
                  <QueueAction label="Send Again" title="Send it again" onClick={retry} />
                </div>
              ) : (
                <text style={quiet}>{delivery}</text>
              ))}
          </div>
        )}
      </div>
    </div>
  );
}
const UserMessage = memo(
  UserMessageView,
  (a, b) =>
    a.pending === b.pending && a.retry === b.retry && a.told === b.told && a.divided === b.divided && a.whole === b.whole &&
    JSON.stringify(a.m) === JSON.stringify(b.m),
);
const MEDIA_KIND: Record<string, string> = {
  image: "Image",
  video: "Video",
  audio: "Sound",
};
function AssistantMessageView({
  m,
  s,
  send,
  latest,
}: {
  key?: string | number;
  m: Message;
  s: Snapshot;
  send: Send;
  /** The thread's latest outcome (an error here offers Try Again). */
  latest?: boolean;
}) {
  const v = m.value;
  const text = str(v.text);
  const working = s.runId !== null;
  if (v.stopped === true)
    return (
      <div
        role="listitem"
        label="Stopped"
        metadata={{ rowId: m.rowId }}
        style={{ ...row, height: t("metrics.hit") }}
      >
        <div style={glyphColumn}>
          <div
            metadata={{ symbol: "stop.fill" }}
            style={{ color: t("colors.muted"), symbolSize: t("metrics.symbol_inline") }}
          />
        </div>
        <text style={faint}>Stopped</text>
      </div>
    );
  if (v.error === true)
    return (
      <div
        role="listitem"
        label={text}
        metadata={{ rowId: m.rowId }}
        style={column}
      >
        <ErrorNotice
          id={`error-${m.key}`}
          raw={text}
          who={named(s.catalog.providers, s.settings.provider) || undefined}
          kept={keptLine(keptBefore(s.rows.items, m.rowId))}
          // Only the thread's latest outcome offers Try Again.
          {...(latest ? { retry: () => send({ type: "retry", id: m.rowId }) } : {})}
          retryDisabled={working}
          signIn={() =>
            send(
              s.settings.provider === "compatible"
                ? { type: "openSettings" }
                : { type: "connect", again: true },
            )
          }
        />
      </div>
    );
  if (v.nativeResult || v.kind === "result")
    return (
      <Result s={s} send={send} text={text} result={obj(v.nativeResult)} />
    );
  return (
    <div
      role="listitem"
      label={`Agent: ${plain(text)}`}
      metadata={{ rowId: m.rowId }}
      style={{ ...column, gap: t("metrics.text_padding") }}
    >
      {text && <QuoteSource id={m.rowId} text={text} />}
      {v.requiresProject === true && (
        <div style={row}>
          <UI.PushButton
            label="Continue with project tools"
            disabled={working}
            onClick={
              working
                ? undefined
                : () => {
                    send({ type: "setAccess", access: "auto" });
                    send({ type: "retry", id: m.rowId });
                  }
            }
          />
        </div>
      )}
      <ReplyCards value={v} rowId={m.rowId} send={send} />
    </div>
  );
}
const AssistantMessage = memo(AssistantMessageView, (a, b) => {
  // Only inert prose can ignore changing command callbacks and run facts.
  // Interactive replies always render, keeping retry/media actions current.
  const inert = ({ value: v }: Message) =>
    !v.error &&
    !v.nativeResult &&
    v.kind !== "result" &&
    !v.requiresProject &&
    !Array.isArray(v.visualReplies) &&
    !Array.isArray(v.media);
  return (
    inert(a.m) && inert(b.m) && JSON.stringify(a.m) === JSON.stringify(b.m)
  );
});
const fileRow: Style = {
  ...target,
  ...row,
  flexShrink: 0,
  height: t("metrics.agent_attachment"),
};
const fileLabel: Style = {
  ...strong,
  ...shrink,
  whiteSpace: "nowrap",
  textOverflow: "ellipsis",
};
const fileGroup: Style = {
  ...column,
  flexShrink: 0,
  overflow: "hidden",
  background: t("colors.panel_secondary"),
  borderRadius: t("metrics.panel_radius"),
};
const hoverFile = {
  hoverGroup: true,
  hoverStyle: { background: t("colors.hover") },
};

function Finder({
  id,
  path,
  name,
  send,
}: {
  id?: string;
  path: string;
  name: string;
  send: Send;
}) {
  const show = here("Show in Finder");
  return (
    <button
      id={id}
      role="button"
      title={show}
      label={show.replace(" ", () => ` ${name} `)}
      tabIndex={0}
      metadata={{ ...hoverFile, symbol: "finder" }}
      style={{
        ...target,
        ...row,
        justifyContent: "center",
        flexShrink: 0,
        width: t("metrics.agent_attachment_sent"),
        height: t("metrics.agent_attachment_sent"),
        color: t("colors.secondary"),
        symbolSize: t("metrics.symbol_panel"),
        borderRadius: t("metrics.inner_radius"),
      }}
      onClick={() => send({ type: "openMedia", path, reveal: true })}
    />
  );
}

function FileRow({
  item,
  id,
  send,
  nested = false,
}: {
  key?: string;
  item: Obj;
  id: string;
  send: Send;
  nested?: boolean;
}) {
  const path = str(item.path);
  const name = str(item.name);
  const kind = str(item.kind);
  const remote = item.remote === true;
  const poster = str(item.thumbnail);
  const ext = path.match(/\.([a-z0-9]+)$/i)?.[1]?.toUpperCase();
  const dimensions =
    item.width && item.height ? ` · ${item.width} × ${item.height}` : "";
  const detail =
    !remote && kind === "video" && ext
      ? ext + dimensions
      : (MEDIA_KIND[kind] ?? "File") + (remote ? " on the web" : "");
  const symbol = remote
    ? "globe"
    : kind === "audio"
      ? "waveform"
      : kind === "image"
        ? "photo"
        : "film";
  return (
    <div style={{ ...fileRow, paddingRight: t("metrics.gap") }}>
      <button
        id={id}
        role="button"
        title={remote ? "Open in Browser" : name}
        label={remote ? `Open ${name} in Browser` : `Open ${name}`}
        tabIndex={0}
        onClick={() => send({ type: "openMedia", path, reveal: false })}
        metadata={hoverFile}
        style={{
          ...fileRow,
          ...shrink,
          flexGrow: 1,
          gap: t("metrics.inset"),
          paddingLeft: t(nested ? "metrics.nav_row" : "metrics.inset"),
        }}
      >
        <div
          metadata={poster ? undefined : { symbol }}
          style={{
            ...row,
            flexShrink: 0,
            justifyContent: "center",
            position: "relative",
            width: t("metrics.row"),
            height: t("metrics.agent_attachment_sent"),
            borderRadius: t("metrics.media_small_radius"),
            overflow: "hidden",
            background: t("colors.fill"),
            color: t("colors.secondary"),
            symbolSize: t("metrics.symbol_panel"),
          }}
        >
          {poster && (
            <img
              resource={poster}
              alt={name}
              style={{
                position: "absolute",
                inset: "fill",
                borderRadius: t("metrics.media_small_radius"),
              }}
            />
          )}
          {poster && kind === "video" && (
            <div
              metadata={{ symbol: "play.fill" }}
              style={{
                color: t("colors.white"),
                symbolSize: t("metrics.symbol_inline"),
              }}
            />
          )}
        </div>
        <div style={{ ...column, ...shrink, flexGrow: 1 }}>
          <text style={fileLabel}>{name}</text>
          <text
            style={{
              ...faint,
              ...shrink,
              whiteSpace: "nowrap",
              textOverflow: "ellipsis",
            }}
          >
            {detail}
          </text>
        </div>
      </button>
      {!remote && (
        <Finder id={`${id}-reveal`} path={path} name={name} send={send} />
      )}
    </div>
  );
}

function FileList({
  files,
  id,
  send,
  nested = false,
}: {
  files: Obj[];
  id: string;
  send: Send;
  nested?: boolean;
}) {
  return (
    <div
      metadata={{ agentFileList: true }}
      style={{
        ...column,
        flexShrink: 0,
        overflow: files.length > 4 ? "scroll" : "hidden",
      }}
    >
      {files.map((item, index) => (
        <FileRow
          key={str(item.path)}
          id={`${id}-${index}`}
          item={item}
          send={send}
          nested={nested}
        />
      ))}
    </div>
  );
}

function FolderRow({
  item,
  id,
  send,
}: {
  key?: string;
  item: Obj;
  id: string;
  send: Send;
}) {
  const files = Array.isArray(item.children) ? item.children.map(obj) : [];
  const show = here("Show in Finder");
  const [open, setOpen] = useState(false);
  // Keep the rows for the exit animation, then remove their focus targets.
  const [closing, setClosing] = useState(false);
  useLayoutEffect(() => {
    if (!closing) return;
    const timer = setTimeout(() => setClosing(false), 220);
    return () => clearTimeout(timer);
  }, [closing]);
  const name = str(item.name);
  const count = files.length;
  const noun =
    count && files.every((f) => f.kind === "video") ? "video" : "media file";
  const summary = count
    ? `${count}${item.more ? "+" : ""} ${noun}${count === 1 ? "" : "s"}`
    : show;
  return (
    <div style={fileGroup}>
      <div style={{ ...fileRow, paddingRight: t("metrics.gap") }}>
        <button
          id={id}
          role="button"
          label={`${name}, ${summary}`}
          title={name}
          aria-expanded={count ? open : undefined}
          tabIndex={0}
          metadata={hoverFile}
          onClick={() => {
            if (!count)
              return send({
                type: "openMedia",
                path: str(item.path),
                reveal: true,
              });
            setClosing(open);
            setOpen(!open);
          }}
          style={{
            ...fileRow,
            ...shrink,
            flexGrow: 1,
            paddingLeft: t("metrics.inset"),
            gap: t("metrics.gap"),
          }}
        >
          {count > 0 && <Chevron open={open} />}
          <div
            metadata={{ symbol: "folder.fill" }}
            style={{
              color: t("colors.accent"),
              symbolSize: t("metrics.media_folder_glyph"),
              flexShrink: 0,
            }}
          />
          <div style={{ ...column, ...shrink, flexGrow: 1 }}>
            <text style={fileLabel}>{name}</text>
            <text style={faint}>{summary}</text>
          </div>
        </button>
        <Finder
          id={`${id}-reveal`}
          name={name}
          path={str(item.path)}
          send={send}
        />
      </div>
      <div
        metadata={{ pmKit: { agentFolder: open, rows: Math.min(count, 4) } }}
        style={{ ...column, flexShrink: 0, overflow: "hidden" }}
      >
        {(open || closing) && (
          <FileList files={files} id={id} send={send} nested />
        )}
      </div>
    </div>
  );
}

function ReplyFiles({
  media,
  rowId,
  send,
}: {
  media: Json[];
  rowId: string;
  send: Send;
}) {
  const items = media.map(obj);
  const files = items.filter((it) => {
    const p = str(it.path);
    return (
      it.kind !== "folder" &&
      !(
        it.kind === "image" &&
        (p.startsWith("/tmp/") ||
          p.startsWith("/private/tmp/") ||
          p.includes("/captures/capture_"))
      )
    );
  });
  return (
    <>
      {files.length > 0 && (
        <div style={fileGroup}>
          <FileList files={files} id={`${rowId}-media`} send={send} />
        </div>
      )}
      {items
        .filter((it) => it.kind === "folder")
        .map((item, index) => (
          <FolderRow
            key={str(item.path)}
            id={`${rowId}-folder-${index}`}
            item={item}
            send={send}
          />
        ))}
    </>
  );
}

/** What a reply names besides its words: interactive visual replies (each
 * opens in its own viewer, or is the text of its page on a system without
 * one) and the images, videos and sounds it mentions
 * (each opens in its own app; a web address only when asked). */
function ReplyCards({
  value: v,
  rowId,
  send,
}: {
  value: Obj;
  rowId: string;
  send: Send;
}) {
  const visuals = Array.isArray(v.visualReplies) ? v.visualReplies : [];
  const media = Array.isArray(v.media) ? v.media : [];
  if (!visuals.length && !media.length) return null;
  const m = { rowId };
  return (
    <>
      {visuals.map((reply) => {
        const r = obj(reply);
        if (typeof r.text === "string")
          return (
            <div key={str(r.id)} role="group" label={str(r.title)} style={card}>
              <text style={strong}>{str(r.title)}</text>
              <text style={faint}>
                {r.text ? "Text of an interactive visualization" : "Interactive visualization"}
              </text>
              {r.text && <text style={reading}>{r.text}</text>}
            </div>
          );
        return (
          <div
            key={str(r.id)}
            role="group"
            label={str(r.title)}
            style={{ ...card, ...row, gap: t("metrics.text_padding") }}
          >
            <div
              metadata={{ symbol: "chart.bar.doc.horizontal" }}
              style={{
                color: t("colors.secondary"),
                symbolSize: t("metrics.symbol_action"),
                flexShrink: 0,
              }}
            />
            <div style={{ ...column, ...shrink, flexGrow: 1 }}>
              <text style={strong}>{str(r.title)}</text>
              <text style={faint}>Interactive visualization</text>
            </div>
            <UI.PushButton
              id={`${m.rowId}-${str(r.id)}`}
              style={cardControl}
              label="Open"
              onClick={() => send({ type: "openVisual", id: str(r.id) })}
            />
          </div>
        );
      })}
      <ReplyFiles media={media} rowId={rowId} send={send} />
    </>
  );
}
function PlanPreview({ s, send }: { s: Snapshot; send: Send }) {
  const plan = obj(s.plan);
  if (!s.plan) return null;
  const typed =
    typeof plan.revision === "number" &&
    Number.isFinite(plan.revision) &&
    Array.isArray(plan.commands) &&
    !plan.sceneEdit &&
    (!plan.kind || plan.kind === "native");
  const allowed =
    typed &&
    s.phase === "preview" &&
    s.runId === null &&
    !s.composerDisabled &&
    s.resultActions?.apply === true;
  return (
    <div
      role="group"
      label="Proposed change"
      style={{ ...card, margin: t("metrics.text_padding") }}
    >
      <text style={strong}>Proposed change</text>
      <Prose
        text={
          str(plan.summary) ||
          str(plan.text) ||
          str(plan.title) ||
          str(obj(plan.sceneEdit).label) ||
          str(s.plan) ||
          "Review the proposed change."
        }
      />
      {allowed && (
        <UI.PushButton
          label="Apply change"
          style={cardControl}
          onClick={() => send({ type: "applyPlan" })}
        />
      )}
    </div>
  );
}
const generatedResultSummaries = new Set([
  "Agent result",
  "Agent changes",
  "Applied agent plan",
  "This plan made no changes.",
]);

function Result({
  s,
  send,
  text,
  result,
}: {
  s: Snapshot;
  send: Send;
  text: string;
  result: Obj;
}) {
  const current = !!s.result && str(result.runId) === s.result.runId;
  const ready =
    current && s.phase === "result" && s.runId === null && !s.composerDisabled;
  const extensions = Array.isArray(result.extensions) ? result.extensions : [];
  const warning = str(result.verificationError);
  const summary = str(result.summary);
  // Earlier receipts combined the summary and the warning into saved prose.
  const textWithoutWarning =
    warning && text.endsWith(`\n\n${warning}`)
      ? text.slice(0, -(warning.length + 2))
      : text === warning
        ? ""
        : text;
  const prose = textWithoutWarning || summary;
  return (
    <div role="listitem" label="Rendered result" style={card}>
      <text style={{ ...faint, fontWeight: t("typography.semibold_weight") }}>
        Rendered result
      </text>
      <text style={strong}>Review the actual result</text>
      {prose && !generatedResultSummaries.has(prose) && <Prose text={prose} />}
      {warning && (
        <text role="status" style={quiet}>
          {warning}
        </text>
      )}
      {extensions.map((entry, index) => {
        const e = obj(entry);
        const canOpen =
          e.status === "ready" &&
          e.action !== "removed" &&
          !!str(e.extensionId) &&
          !!str(e.panelId);
        return (
          <div key={index} style={{ ...row, gap: t("metrics.gap") }}>
            <text style={{ ...quiet, ...shrink, flexGrow: 1 }}>
              {str(e.name)}
              {e.action === "removed"
                ? " · Removed"
                : e.action === "created"
                  ? " · Created"
                  : " · Updated"}
            </text>
            {canOpen && (
              <UI.PushButton
                label={`Open panel, ${str(e.name)}`}
                style={cardControl}
                onClick={() =>
                  send({
                    type: "openResultPanel",
                    extensionId: str(e.extensionId),
                    panelId: str(e.panelId),
                  })
                }
              />
            )}
          </div>
        );
      })}
      {ready && (
        <div
          style={{
            ...row,
            justifyContent: "end",
            gap: t("metrics.text_padding"),
          }}
        >
          {s.resultActions?.undo === true && (
            <UI.PushButton
              label="Undo Change"
              style={cardControl}
              onClick={() => send({ type: "undoResult" })}
            />
          )}
          {s.resultActions?.keep === true && (
            <UI.PushButton
              label="Keep Change"
              style={cardControl}
              onClick={() => send({ type: "keepResult" })}
            />
          )}
        </div>
      )}
    </div>
  );
}
/** Review Cuts: what the agent cut, so nothing is lost unseen. Cuts it
 * wants checked come first; the rest are safe edits grouped by kind, each
 * group kept at once. Opening a cut moves the playhead to its join and
 * offers Before / After (a second either side), Keep and Restore. */
function CutReview({
  cuts,
  send,
  local,
}: {
  cuts: ReviewCut[];
  send: Send;
  local: Local;
}) {
  const { needs, safe } = cutGroups(cuts);
  return (
    <div role="group" label="Review cuts" style={card}>
      <text style={strong}>Review cuts</text>
      {needs.length > 0 && (
        <div role="list" label="Needs review" style={column}>
          <text style={{ ...faint, fontWeight: t("typography.semibold_weight") }}>
            Needs review
          </text>
          {needs.map((c) => (
            <CutLine key={c.id} c={c} send={send} local={local} />
          ))}
        </div>
      )}
      {safe.length > 0 && (
        <div role="list" label="Safe edits" style={column}>
          <text style={{ ...faint, fontWeight: t("typography.semibold_weight") }}>
            Safe edits
          </text>
          {safe.map((g) => {
            const key = `cuts:${g.kind}`;
            const open = local.open[key] ?? false;
            return (
              <div key={g.kind} role="group" label={g.summary} style={column}>
                <div style={{ ...row, gap: t("metrics.gap") }}>
                  <button
                    id={`cut-group-${g.kind}`}
                    role="button"
                    label={g.summary}
                    aria-expanded={open}
                    tabIndex={0}
                    onClick={() => local.toggle(key, !open)}
                    metadata={{ hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
                    style={{
                      ...target,
                      ...row,
                      flexGrow: 1,
                      ...shrink,
                      height: t("metrics.hit"),
                      borderRadius: t("metrics.inner_radius"),
                    }}
                  >
                    <div style={glyphColumn}>
                      <Chevron open={open} />
                    </div>
                    <text style={{ ...quiet, ...shrink, whiteSpace: "nowrap", textOverflow: "ellipsis" }}>
                      {g.summary}
                    </text>
                  </button>
                  <UI.PushButton
                    label="Keep All"
                    style={cardControl}
                    onClick={() => send({ type: "cutKeep", ids: g.cuts.map((c) => c.id) })}
                  />
                </div>
                {open && (
                  <div role="list" label={`${g.summary}, each`} metadata={{ reveal: true }} style={column}>
                    {g.cuts.map((c) => (
                      <CutLine key={c.id} c={c} send={send} local={local} />
                    ))}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
function CutLine({ c, send, local }: { key?: string; c: ReviewCut; send: Send; local: Local }) {
  const key = `cut:${c.id}`;
  const open = local.open[key] ?? false;
  const label = cutLabel(c);
  return (
    <div role="listitem" label={label} style={column}>
      <button
        id={`cut-${c.id}`}
        role="button"
        label={`${label}${c.reason ? `, ${c.reason}` : ""}`}
        aria-expanded={open}
        tabIndex={0}
        onClick={() => {
          local.toggle(key, !open);
          if (!open) send({ type: "cutOpen", id: c.id });
        }}
        metadata={{ hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
        style={{
          ...target,
          ...row,
          height: t("metrics.hit"),
          paddingRight: t("metrics.gap"),
          borderRadius: t("metrics.inner_radius"),
        }}
      >
        <div style={glyphColumn}>
          <Chevron open={open} />
        </div>
        <text style={{ ...quiet, ...shrink, whiteSpace: "nowrap", textOverflow: "ellipsis", color: t("colors.text") }}>
          {label}
        </text>
        <div style={{ flexGrow: 1 }} />
        <text style={{ ...faint, flexShrink: 0, paddingLeft: t("metrics.gap"), fontVariantNumeric: "tabular-nums" }}>
          {elapsed(c.time * 1000)}
        </text>
      </button>
      {open && (
        <div metadata={{ reveal: true }} style={{ ...column, gap: t("metrics.text_padding"), paddingLeft: t("metrics.hit") }}>
          {c.reason && <text style={{ ...faint, ...shrink }}>{c.reason}</text>}
          <div style={{ ...row, gap: t("metrics.text_padding") }}>
            <UI.PushButton
              label="Before"
              style={cardControl}
              onClick={() => send({ type: "cutPlay", id: c.id, side: "before" })}
            />
            <UI.PushButton
              label="After"
              style={cardControl}
              onClick={() => send({ type: "cutPlay", id: c.id, side: "after" })}
            />
            <div style={{ flexGrow: 1 }} />
            <UI.PushButton
              label="Restore"
              style={cardControl}
              onClick={() => send({ type: "cutRestore", id: c.id })}
            />
            <UI.PushButton
              label="Keep"
              style={cardControl}
              onClick={() => send({ type: "cutKeep", ids: [c.id] })}
            />
          </div>
        </div>
      )}
    </div>
  );
}
function Trail({
  m,
  s,
  send,
  local,
}: {
  key?: string | number;
  m: Message;
  s: Snapshot;
  send: Send;
  local: Local;
}) {
  const rows = activity(m.steps);
  const running = s.runId !== null && m.live;
  if (!rows.length && running && s.activity && !s.stalled)
    return (
      <div
        role="status"
        label={s.activity}
        style={{ ...row, gap: t("metrics.text_padding") }}
      >
        <div
          metadata={{ symbol: "circle.dotted" }}
          style={{
            color: t("colors.muted"),
            symbolSize: t("metrics.symbol_inline"),
            flexShrink: 0,
          }}
        />
        <text style={{ ...faint, ...shrink }}>{plain(s.activity)}</text>
      </div>
    );
  return (
    <div style={{ ...column, gap: t("metrics.inset") }}>
      {rows.map((r, i) => (
        <Step
          key={r.key}
          r={r}
          s={s}
          send={send}
          local={local}
          live={running && i === rows.length - 1 && r.kind === "tools" && r.status === "running"}
        />
      ))}
    </div>
  );
}
function Step({
  r,
  s,
  send,
  local,
  live,
  only,
}: {
  key?: string | number;
  r: Activity;
  s: Snapshot;
  send: Send;
  local: Local;
  live: boolean;
  /** Which of a run of tool calls to show (a running turn's latest). */
  only?: Set<number>;
}) {
  switch (r.kind) {
    case "text":
      return (
        <div
          role="listitem"
          label={`Agent: ${plain(r.text)}`}
          metadata={{ rowId: r.key }}
        >
          <div style={{ ...column, gap: t("metrics.text_padding") }}>
            <QuoteSource id={r.row.id} text={r.text} />
            <ReplyCards
              value={r.row.value as Obj}
              rowId={r.row.id}
              send={send}
            />
          </div>
        </div>
      );
    case "thought":
      // Reasoning stays inline, quieter than the reply.
      return (
        <div
          role="listitem"
          label={`Thought: ${plain(r.text)}`}
          metadata={{ rowId: r.key }}
        >
          <QuoteSource id={r.key} text={r.text} style={faint} />
        </div>
      );
    case "question":
      return <Question row={r.row} send={send} local={local} />;
    case "tools":
      return <Tools r={r} s={s} send={send} local={local} live={live} {...(only ? { only } : {})} />;
  }
}
const STATUS_WORD: Record<string, string> = {
  error: "Didn’t finish",
  stopped: "Stopped",
  waiting: "Waiting",
  continued: "Continued",
};
/** A work row's leading column: one hit wide, so every row's words, the
 * group's summary and an opened row's detail start on one edge. */
const glyphColumn: Style = {
  ...row,
  width: t("metrics.hit"),
  flexShrink: 0,
};
/** A disclosure's chevron: it springs a quarter turn as it opens. */
function Chevron({ open }: { open: boolean }) {
  return (
    <div
      metadata={{ symbol: "chevron.right", disclose: open }}
      style={{
        color: t("colors.muted"),
        symbolSize: t("metrics.symbol_inline"),
        flexShrink: 0,
      }}
    />
  );
}
/** A run of tool calls: what they did, counted ("Ran 3 commands · edited 2
 * files · 1 failed"). Opening the summary reveals individual calls. */
function Tools({
  r,
  send,
  local,
  live,
  only,
}: {
  r: ToolsRow;
  s: Snapshot;
  send: Send;
  local: Local;
  live: boolean;
  only?: Set<number>;
}) {
  // A live group stays open while the run works; it settles closed once the
  // run moves on. A person's own toggle wins.
  const auto =
    live ||
    r.details.some((d) => (d.task && d.status === "error") || d.needsModel);
  const open = local.open[r.key] ?? auto;
  // While the turn runs its steps stand flat, one list in the order they
  // happen; the running one is the live line's at the transcript's end
  // (`LiveLine`), so it isn't said twice. The group folds once done.
  const headerless = r.toolCount === 0 || live;
  const running = r.status === "running";
  const shown = r.details.flatMap((d, i) =>
    (only ? only.has(i) : !live || d.status !== "running" || !!d.task) ? [{ d, i }] : []);
  const details = (
    <div
      role="list"
      label="Tool activity details"
      // Opened by a press, the rows spring in under the summary along a quiet hairline spine.
      metadata={headerless ? undefined : { reveal: true }}
      style={
        headerless
          ? column
          : {
              ...column,
              marginLeft: t("metrics.gap"),
              paddingLeft: t("metrics.gap"),
              borderLeftWidth: t("metrics.border"),
              borderColor: t("colors.hairline"),
            }
      }
    >
      {shown.map(({ d, i }) => (
        <ToolLine
          key={`${d.id}-${i}`}
          d={d}
          k={`${r.key}:${d.id}-${i}`}
          send={send}
          local={local}
        />
      ))}
    </div>
  );
  if (headerless) return shown.length ? details : null;
  // What a folded group says on the right: only what went wrong.
  const word =
    r.status === "error"
      ? "Didn’t finish"
      : r.status === "partial"
        ? `${r.failedCount} didn’t finish`
        : "";
  const heading = running && r.toolCount ? `${r.title}…` : r.title;
  return (
    <div role="group" label={r.label} style={column}>
      <button
        id={`${r.key}-work`}
        role="button"
        label={`${r.title}${word ? `, ${word}` : ""}`}
        title={r.tooltip ?? r.summary}
        aria-expanded={open}
        tabIndex={0}
        onClick={() => local.toggle(r.key, !open)}
        metadata={{ hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
        style={{
          ...target,
          ...row,
          height: t("metrics.hit"),
          paddingRight: t("metrics.gap"),
          borderRadius: t("metrics.inner_radius"),
        }}
      >
        <div style={glyphColumn}>
          <div
            metadata={{ symbol: FAMILY_SYMBOL[r.details[0]?.family ?? "tool"] }}
            style={{ color: t("colors.muted"), symbolSize: t("metrics.symbol_inline") }}
          />
        </div>
        <text
          style={{
            ...faint,
            ...shrink,
            whiteSpace: "nowrap",
            textOverflow: "ellipsis",
            paddingRight: t("metrics.gap"),
          }}
        >
          {heading}
        </text>
        <Chevron open={open} />
        <div style={{ flexGrow: 1 }} />
        {word && (
          <text
            style={{
              ...faint,
              flexShrink: 0,
              paddingLeft: t("metrics.gap"),
              color: t("colors.muted"),
              fontVariantNumeric: "tabular-nums",
            }}
          >
            {word}
          </text>
        )}
      </button>
      {open && details}
    </div>
  );
}
/** The code face, small and quiet: a call or what it printed. */
const codeText: Style = {
  fontSize: t("typography.minimum"),
  color: t("colors.secondary"),
  lineHeight: t("typography.dense_leading"),
};
/** One tool call on one line: its glyph, what it did and on what, and how it
 * ended (quiet status or how long it took). Pressed, it opens to structured
 * details or raw output on demand. */
function ToolLine({
  d,
  k,
  send,
  local,
}: {
  key?: string | number;
  d: ToolDetail;
  k: string;
  send: Send;
  local: Local;
}) {
  const thought = d.kind === "thought";
  const failed = d.status === "error";
  const recovered = failed && d.recovered === true;
  const running = d.status === "running" && !thought;
  // What the line can't hold: the whole call, its output, its exit code.
  const call = !thought && !d.task && d.call && d.call.replace(/\s+/g, " ") !== d.target
    ? d.call
    : !thought && !d.task && d.call.length > 80
      ? d.call
      : "";
  const structured = !!(d.failure || d.trace);
  const expandable = thought
    ? d.output.length > d.target.length
    : !!(call || d.output || structured || (failed && d.exitCode));
  const auto = (!!d.task && failed) || (thought && d.status === "running");
  const open = expandable && (local.open[k] ?? auto);
  const traceOpen = local.open[`${k}:trace`] ?? false;
  const symbol =
    d.task && d.status !== "running"
      ? d.task.status === "cancelled"
        ? "stop.fill"
        : failed
          ? "circle.dashed"
          : "checkmark"
      : recovered
        ? "circle.dashed"
        : failed
          ? "exclamationmark.circle"
          : FAMILY_SYMBOL[d.family];
  const exit = failed && !recovered && d.exitCode !== undefined && d.exitCode !== 0
    ? `exit ${d.exitCode}`
    : "";
  const word = recovered
    ? "Retried"
    : STATUS_WORD[d.status] ??
      (d.task?.status === "cancelled"
        ? "Stopped"
        : d.task?.status === "waiting"
          ? "Waiting"
          : "");
  const status = [word, exit].filter(Boolean).join(" · ");
  const code = !thought && !d.task && !failed && ["run", "read", "edit", "search"].includes(d.family);
  const line = (
    <>
      <div style={glyphColumn}>
        {running ? (
          // The call in flight: the kit's indeterminate spinner.
          <UI.ProgressRow label={`${d.verb} is running`}>{[]}</UI.ProgressRow>
        ) : (
          <div
            metadata={{ symbol }}
            style={{
              color: t(failed ? "colors.faint" : "colors.muted"),
              symbolSize: t("metrics.symbol_inline"),
              flexShrink: 0,
            }}
          />
        )}
      </div>
      <text
        style={{
          ...faint,
          ...(recovered ? { color: t("colors.faint") } : {}),
          flexShrink: 0,
          paddingRight: t("space.xs"),
        }}
      >
        {d.verb}
      </text>
      {d.target && !(open && thought) && (
        <text
          {...(code ? { "data-pm-variant": "code" } : {})}
          style={{
            ...(code ? codeText : faint),
            color: t(recovered ? "colors.faint" : "colors.muted"),
            ...shrink,
            whiteSpace: "nowrap",
            textOverflow: code && d.family !== "run" ? "middle" : "ellipsis",
          }}
        >
          {d.target}
        </text>
      )}
      <div style={{ flexGrow: 1 }} />
      {status && (
        <text
          style={{
            ...faint,
            color: t(recovered ? "colors.faint" : "colors.muted"),
            flexShrink: 0,
            paddingLeft: t("metrics.gap"),
            fontVariantNumeric: "tabular-nums",
          }}
        >
          {status}
        </text>
      )}
    </>
  );
  const lineStyle: Style = {
    ...row,
    minHeight: t("metrics.hit"),
    paddingRight: t("metrics.gap"),
    borderRadius: t("metrics.inner_radius"),
  };
  const well: Style = {
    ...shrink,
    background: t("colors.fill"),
    borderRadius: t("metrics.inner_radius"),
    padding: t("metrics.text_padding"),
  };
  const traceCount = d.failure
    ? d.failure.calls
    : (d.trace?.count ?? d.trace?.steps.length ?? 0);
  return (
    <div
      role="listitem"
      label={`${d.verb}${d.target ? ` ${d.target}` : ""}${status ? `, ${status}` : ""}`}
      style={column}
    >
      <div style={row}>
        {expandable ? (
          <button
            role="button"
            label={`${d.verb}${d.target ? ` ${d.target}` : ""}`}
            aria-expanded={open}
            tabIndex={0}
            onClick={() => local.toggle(k, !open)}
            metadata={{ hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
            style={{ ...target, ...lineStyle, ...shrink, flexGrow: 1 }}
          >
            {line}
          </button>
        ) : (
          <div style={{ ...lineStyle, ...shrink, flexGrow: 1 }}>{line}</div>
        )}
        {d.task && d.status === "running" && (
          <UI.PushButton
            label="Stop"
            title={`Stop ${d.verb}`}
            onClick={() => send({ type: "stopTask", id: d.rowId })}
          />
        )}
      </div>
      {/* Its own line, so the step keeps its words in a narrow panel. */}
      {d.needsModel && (
        <div style={{ ...row, paddingLeft: t("metrics.hit") }}>
          <UI.PushButton
            label="Open Transcription Settings"
            title="Download a speech model in Settings › Transcription"
            onClick={() =>
              send({ type: "openSettings", section: "transcription" })
            }
          />
        </div>
      )}
      {d.task && d.status === "running" && !open && d.progress && (
        <text style={{ ...faint, ...shrink, paddingLeft: t("metrics.hit") }}>
          {d.progress}
        </text>
      )}
      {open && (
        <div
          metadata={{ reveal: true }}
          style={{
            ...column,
            ...shrink,
            gap: t("metrics.gap"),
            marginLeft: t("metrics.hit"),
            paddingBottom: t("metrics.gap"),
          }}
        >
          {thought || d.task ? (
            <QuoteSource id={d.sourceId} text={d.output} style={faint} />
          ) : (
            <>
              {call && (
                <div style={well}>
                  <QuoteSource id={d.sourceId} text={call} code style={codeText} />
                </div>
              )}
              {d.failure && <ScriptFailureLines id={d.sourceId} f={d.failure} well={well} />}
              {d.trace && <ScriptTraceLines trace={d.trace} />}
              {structured && d.output && (
                <button
                  role="button"
                  label={traceOpen ? "Hide trace" : "Trace"}
                  aria-expanded={traceOpen}
                  tabIndex={0}
                  onClick={() => local.toggle(`${k}:trace`, !traceOpen)}
                  metadata={{ hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
                  style={{ ...target, ...row, gap: t("metrics.gap"), minHeight: t("metrics.hit"), borderRadius: t("metrics.inner_radius") }}
                >
                  <Chevron open={traceOpen} />
                  <text style={faint}>
                    {traceCount > 0
                      ? `Trace · ${traceCount} ${traceCount === 1 ? "call" : "calls"}`
                      : "Trace"}
                  </text>
                </button>
              )}
              {d.output && (!structured || traceOpen) && (
                <div style={well}>
                  <QuoteSource
                    id={d.sourceId}
                    text={
                      d.output.length > 6000
                        ? `${d.output.slice(0, 6000)}\n…`
                        : d.output
                    }
                    code
                    style={codeText}
                  />
                </div>
              )}
              {exit && (
                <text style={{ ...faint, color: t("colors.muted") }}>
                  {`Exited with code ${d.exitCode}`}
                </text>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
}

/** A failed script in plain words: what went wrong, then the call that
 * failed (its label and op, at the script's line) and the shape of what it
 * was given. */
function ScriptFailureLines({ id, f, well }: { id: string; f: ScriptFailure; well: Style }) {
  const where = [f.line, f.call, f.op].filter(Boolean).join(" · ");
  return (
    <>
      <QuoteSource id={id} text={f.error} style={{ ...quiet, color: t("colors.secondary") }} />
      {where && <text style={{ ...faint, ...shrink }}>{where}</text>}
      {f.args && (
        <div style={well}>
          <QuoteSource
            id={id}
            text={f.args.length > 600 ? `${f.args.slice(0, 600)}…` : f.args}
            code
            style={codeText}
          />
        </div>
      )}
    </>
  );
}

/** Structured inner Powermove operations from a succeeding script call. */
function ScriptTraceLines({ trace }: { trace: ScriptTrace }) {
  return (
    <div style={{ ...column, gap: t("metrics.gap"), ...shrink }}>
      {trace.steps.map((s, i) => (
        <div
          key={`${s.op}-${i}`}
          style={{ ...row, gap: t("metrics.gap"), ...shrink }}
        >
          <text
            style={{
              ...faint,
              color: t(s.ok ? "colors.secondary" : "colors.muted"),
              ...shrink,
              flexGrow: 1,
              whiteSpace: "nowrap",
              textOverflow: "ellipsis",
            }}
          >
            {s.label}
          </text>
          {s.durationMs !== undefined && (
            <text
              style={{
                ...faint,
                color: t("colors.faint"),
                flexShrink: 0,
                fontVariantNumeric: "tabular-nums",
              }}
            >
              {s.durationMs < 1000
                ? `${Math.round(s.durationMs)}ms`
                : `${(s.durationMs / 1000).toFixed(1)}s`}
            </text>
          )}
        </div>
      ))}
      {trace.count !== undefined && trace.count > trace.steps.length && (
        <text style={{ ...faint, color: t("colors.faint"), ...shrink }}>
          {`and ${trace.count - trace.steps.length} more ${trace.count - trace.steps.length === 1 ? "call" : "calls"}`}
        </text>
      )}
      {trace.undo && (
        <text style={{ ...faint, color: t("colors.faint"), ...shrink }}>
          {`Undo: ${trace.undo}`}
        </text>
      )}
    </div>
  );
}

/** A question from the agent, answered in place. Choices and a typed answer
 * combine; nothing is sent until Answer. */
function Question({
  row: r,
  send,
  local,
}: {
  row: Row;
  send: Send;
  local: Local;
}) {
  const v = r.value as Obj;
  const status = str(v.status);
  const open = status === "open";
  const questions = (Array.isArray(v.questions) ? v.questions : []).map(obj);
  const answers = obj(v.answers);
  // One question with one answer: pressing an option answers it.
  const quick = questions.length === 1 && questions[0]!.multiSelect !== true;
  // Then Answer is only for one typed instead.
  const typed = !quick || questions[0]!.allowOther !== false;
  const [sent, setSent] = useState(false);
  const typedKey = (q: string) => `${r.id}:${q}`;
  const answered =
    Object.values(r.chosen).some((a) => a.length > 0) ||
    questions.some((q) => (local.typed[typedKey(str(q.id))] ?? "").trim());
  return (
    <div
      role="group"
      label={`Question from the agent: ${plain(str(questions[0]?.question))}`}
      metadata={{ rowId: r.id }}
      style={{
        // Open, its options stand on the panel itself; settled, it is a card.
        ...(open ? column : { ...card, background: t("colors.fill") }),
        gap: t("metrics.inset"),
      }}
    >
      {questions.map((q) => {
        const id = str(q.id);
        const options = (Array.isArray(q.options) ? q.options : []).map(obj);
        const chosen = r.chosen[id] ?? [];
        const multiple = q.multiSelect === true;
        return (
          <div
            key={id}
            role="group"
            label={plain(str(q.question))}
            style={{ ...column, gap: t("metrics.text_padding") }}
          >
            {str(q.header) && (
              <text
                style={{
                  ...faint,
                  fontWeight: t("typography.semibold_weight"),
                }}
              >
                {plain(str(q.header))}
              </text>
            )}
            <Prose text={str(q.question)} />
            {open ? (
              <>
                {options.length > 0 && (
                  <div
                    role="radiogroup"
                    label={plain(str(q.question))}
                    style={{ ...column, gap: t("metrics.gap") }}
                  >
                    {options.map((o) => {
                      const label = str(o.label);
                      const on = chosen.includes(label);
                      return (
                        <button
                          key={label}
                          id={`${r.id}-${id}-${label}`}
                          role="button"
                          label={plain(label)}
                          aria-pressed={on}
                          tabIndex={0}
                          onClick={() => {
                            if (sent) return;
                            if (!quick || !on)
                              send({
                                type: "chooseAnswer",
                                step: r.commandId,
                                question: id,
                                option: label,
                              });
                            if (!quick) return;
                            setSent(true);
                            send({ type: "answer", step: r.commandId, skip: false });
                          }}
                          metadata={{ hoverStyle: { background: t("colors.fill_strong") } }}
                          style={{
                            ...target,
                            ...row,
                            alignItems: "start",
                            gap: t("metrics.text_padding"),
                            minHeight: t("metrics.control"),
                            paddingTop: t("metrics.gap"),
                            paddingBottom: t("metrics.gap"),
                            paddingLeft: t("metrics.text_padding"),
                            paddingRight: t("metrics.text_padding"),
                            borderRadius: t("metrics.inner_radius"),
                            ...(on
                              ? { background: t("colors.fill_strong") }
                              : quick
                                ? { background: t("colors.field") }
                                : {}),
                          }}
                        >
                          {!quick && (
                            <div
                              metadata={{
                                symbol: multiple
                                  ? on
                                    ? "checkmark.square.fill"
                                    : "square"
                                  : on
                                    ? "largecircle.fill.circle"
                                    : "circle",
                              }}
                              style={{
                                color: t(
                                  on ? "colors.accent_text" : "colors.muted",
                                ),
                                symbolSize: t("metrics.symbol_panel"),
                                flexShrink: 0,
                              }}
                            />
                          )}
                          <div style={{ ...column, ...shrink, flexGrow: 1 }}>
                            <Para
                              runs={[{ t: plain(label) }]}
                              style={{
                                ...reading,
                                color: t(
                                  on || quick ? "colors.text" : "colors.secondary",
                                ),
                              }}
                            />
                            {str(o.description) && (
                              <text style={{ ...faint, ...shrink }}>
                                {plain(str(o.description))}
                              </text>
                            )}
                          </div>
                        </button>
                      );
                    })}
                  </div>
                )}
                {multiple && options.length > 0 && (
                  <text style={faint}>Choose any that apply</text>
                )}
                {q.allowOther !== false && (
                  <Field
                    id={`${r.id}-${id}-other`}
                    style={cardControl}
                    label={`Answer: ${plain(str(q.question))}`}
                    value={local.typed[typedKey(id)] ?? ""}
                    metadata={{
                      placeholder: options.length
                        ? "Or type an answer"
                        : "Type an answer",
                      secret: q.secret === true,
                    }}
                    onInput={(e) => {
                      const text = String(e.value ?? "");
                      local.type(typedKey(id), text);
                      send({
                        type: "typeAnswer",
                        step: r.commandId,
                        question: id,
                        text,
                      });
                    }}
                    onChange={(e) => {
                      const text = String(e.value ?? "");
                      local.type(typedKey(id), text);
                      send({
                        type: "typeAnswer",
                        step: r.commandId,
                        question: id,
                        text,
                      });
                    }}
                    onKeyDown={(e: SurfaceEvent) => {
                      if (
                        e.key === "Enter" &&
                        !e.shiftKey &&
                        !e.composing &&
                        answered
                      )
                        send({
                          type: "answer",
                          step: r.commandId,
                          skip: false,
                        });
                    }}
                  />
                )}
              </>
            ) : status === "answered" && str(answers[id]) ? (
              <div
                role="group"
                label={`Answered: ${str(answers[id])}`}
                style={{ ...row, gap: t("metrics.gap") }}
              >
                <div
                  metadata={{ symbol: "checkmark" }}
                  style={{
                    color: t("colors.muted"),
                    symbolSize: t("metrics.symbol_inline"),
                    flexShrink: 0,
                  }}
                />
                <Para
                  runs={[{ t: str(answers[id]) }]}
                  style={{ ...quiet, ...shrink }}
                />
              </div>
            ) : (
              <text
                role="status"
                label={status === "answered" ? "Skipped" : "Not answered"}
                style={faint}
              >
                {status === "answered" ? "Skipped" : "Not answered"}
              </text>
            )}
          </div>
        );
      })}
      {open && (typed || v.transport === "reply") && (
        <div
          style={{
            ...row,
            justifyContent: "end",
            gap: t("metrics.text_padding"),
          }}
        >
          {v.transport === "reply" && (
            <UI.PushButton
              id={`${r.id}-skip`}
              style={cardControl}
              label="Skip"
              onClick={() =>
                send({ type: "answer", step: r.commandId, skip: true })
              }
            />
          )}
          {typed && (
            <UI.PushButton
              id={`${r.id}-answer`}
              style={cardControl}
              role="default"
              label="Answer"
              disabled={!answered}
              onClick={
                answered
                  ? () => send({ type: "answer", step: r.commandId, skip: false })
                  : undefined
              }
            />
          )}
        </div>
      )}
    </div>
  );
}

function Conversation({
  s,
  n,
  send,
  local,
  starting,
  retryLocal,
  resend,
  resume,
  room,
  children,
}: {
  s: Snapshot;
  n: NativeFacts;
  send: Send;
  local: Local;
  /** The room the turn just sent takes, so its message stands at the top of
   * the panel and the answer grows in the space under it. */
  room: number | null;
  /** What follows the last turn (a plan to approve, cuts to review). */
  children?: ComponentChildren;
  starting: "waiting" | "delayed" | null;
  retryLocal?: { id: string; run: () => void };
  /** Send a direction the run refused again, as a message of its own
   * (queued while a turn runs); absent while the composer holds a draft. */
  resend?: (from: string, text: string) => void;
  /** Send words of the person's own as the next message (an empty
   * composer only); absent while the composer holds a draft. */
  resume?: (text: string) => void;
}) {
  const list = entries(s);
  // A direction sent mid-turn starts nothing: the turn already under way
  // keeps its words and its clock.
  const opening = starting !== null && !turnUnderway(s);
  const turnMs = useTurnClock(s, opening);
  const liveLine = (counted: boolean) => (
    <LiveLine s={s} n={n} send={send} starting={starting} opening={opening} turnMs={turnMs} counted={counted} />
  );
  // An error card after a failed send tells its failure (with Try Again),
  // so the bubble doesn't say it again; only the latest outcome retries.
  const said = messages(s).filter((m) => m.value.delivery !== "queued");
  const told = new Set<string>();
  let latestError: string | undefined;
  said.forEach((m, i) => {
    if (m.role === "user") latestError = undefined;
    if (m.role === "assistant" && m.value.error === true) latestError = m.rowId;
    const next = said[i + 1];
    if (m.role === "user" && next?.role === "assistant" && next.value.error === true)
      told.add(m.rowId);
  });
  const lastWork = list.filter((e) => e.kind === "work").at(-1)?.key;
  // Leave space above follow-up prompts.
  const firstPrompt = list.find(
    (e) => e.kind === "message" && e.message.role === "user" && !e.message.steering,
  )?.key;
  const render = (e: Entry): ComponentChildren => {
    if (e.kind === "work") {
      // A turn's work, folded behind how long it took and what it did;
      // pressed, the whole history opens in place. While the turn runs the
      // row counts and its latest steps roll by under it; when it ends the
      // row stays where it is and the answer takes their place.
      const open = local.open[e.key] ?? false;
      const latest = e.live && !open ? latestWork(e.items) : [];
      const begun = !e.live || e.items.some((m) => m.steps.length > 0);
      const label = !e.live
        ? e.label
        : turnMs === null || turnMs < 1000
          ? "Working"
          : `Working for ${workDuration(turnMs)}`;
      return (
        <div key={e.key} style={{ ...column, ...(e.live ? {} : { gap: t("metrics.agent_gap") }) }}>
          {begun && <button
            id={e.key}
            role="button"
            label={e.summary ? `${label}, ${e.summary}` : label}
            aria-expanded={open}
            tabIndex={0}
            onClick={() => local.toggle(e.key, !open)}
            metadata={{ hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
            style={{
              ...target,
              ...row,
              height: t("metrics.hit"),
              paddingRight: t("metrics.gap"),
              borderRadius: t("metrics.inner_radius"),
            }}
          >
            <div style={glyphColumn}>
              <Chevron open={open} />
            </div>
            <text
              style={{
                ...faint,
                flexShrink: 0,
                fontVariantNumeric: "tabular-nums",
              }}
            >
              {label}
            </text>
            {e.summary && (
              <text
                style={{
                  ...faint,
                  ...shrink,
                  whiteSpace: "nowrap",
                  textOverflow: "ellipsis",
                  paddingLeft: t("metrics.gap"),
                }}
              >
                {e.summary}
              </text>
            )}
          </button>}
          {open ? (
            <div
              metadata={{ reveal: true }}
              style={{
                ...column,
                gap: t("metrics.agent_gap"),
                ...(e.live ? { paddingTop: t("metrics.gap"), paddingBottom: t("metrics.gap") } : {}),
              }}
            >
              {e.items.map((m) => item(m, e.live?.unanswered.has(m.key)))}
            </div>
          ) : e.live ? (
            latest.length > 0 && <div key="latest" style={column}>
              {latest.map((part) => part.kind === "message" ? (
                <div key={part.message.key} style={{ ...column, paddingTop: t("metrics.gap"), paddingBottom: t("metrics.gap") }}>
                  {item(part.message, e.live!.unanswered.has(part.message.key))}
                </div>
              ) : part.row.kind === "tools" ? (
                <Step key={part.row.key} r={part.row} s={s} send={send} local={local} live={!!part.only} only={part.only} />
              ) : (
                <div key={part.row.key} style={{ ...column, paddingTop: t("metrics.inset"), paddingBottom: t("metrics.inset") }}>
                  <Step r={part.row} s={s} send={send} local={local} live />
                </div>
              ))}
            </div>
          ) : (
            // Folded, the work goes; what the person said stays, in order.
            e.said.map((m) => item(m))
          )}
          {e.live && liveLine(begun)}
          {e.stopped && e.key === lastWork && s.runId === null && resume && (
            // The turn the person stopped picks up where it stopped, in
            // their own words; what Up next holds waits for its Send Now.
            <div style={{ ...row, paddingLeft: t("metrics.hit"), gap: t("space.xs") }}>
              <QueueAction
                label="Resume"
                title="Ask the agent to carry on from where it stopped"
                onClick={() => resume("Carry on from where you stopped.")}
              />
            </div>
          )}
        </div>
      );
    }
    return item(e.message, e.pending === true, e.key !== firstPrompt);
  };
  const item = (m: Message, pending = false, divided = false) =>
    m.role === "user" ? (
      <UserMessage key={m.key} m={m} send={send} pending={pending}
        told={told.has(m.rowId)} divided={divided}
        whole={local.open[`said-${m.rowId}`] ?? false}
        onWhole={(whole) => local.toggle(`said-${m.rowId}`, whole)}
        retry={m.value.delivery !== "failed" || told.has(m.rowId)
          ? undefined
          : m.steering
            // A direction the run refused: its words go again, as a message
            // of their own, even while the turn still runs.
            ? resend && (str(m.value.text).trim() || Array.isArray(m.value.attachments) && m.value.attachments.length)
              ? () => resend(m.rowId, str(m.value.text))
              : undefined
            : s.runId !== null
              ? undefined
              : retryLocal?.id === m.rowId
                ? retryLocal.run
                : () => send({ type: "retry", id: m.rowId })}
      />
    ) : m.role === "assistant" ? (
      <AssistantMessage key={m.key} m={m} s={s} send={send} latest={m.rowId === latestError} />
    ) : (
      <Trail key={m.key} m={m} s={s} send={send} local={local} />
    );
  // Each turn that changed the project ends with its Changes card.
  const changes = placeChanges(list, s);
  // Each turn is one block, from the person's message on.
  const turns: { key: string; list: Entry[] }[] = [];
  for (const e of list) {
    const asks = e.kind === "message" && e.message.role === "user" && !e.message.steering;
    if (asks || !turns.length) turns.push({ key: `turn-${e.key}`, list: [] });
    turns.at(-1)!.list.push(e);
  }
  const live = list.some((e) => e.kind === "work" && e.live);
  if (!turns.length) return <>{liveLine(false)}{children}</>;
  return <>
    {turns.map((turn, i) => {
      const last = i === turns.length - 1;
      const words = last && s.runId !== null ? "" : replyText(turn.list);
      return (
        <div
          key={turn.key}
          metadata={{ hoverGroup: true }}
          style={{
            ...column,
            flexShrink: 0,
            ...(last && room !== null ? { minHeight: room } : {}),
          }}
        >
          <div style={{ ...column, flexShrink: 0, gap: t("metrics.agent_gap") }}>
            {turn.list.map((e) => [
              render(e),
              ...(changes.get(e.key) ?? []).map((placed) =>
                <ChangesCard key={`changes-${placed.card.runId}`} placed={placed} send={send} />),
            ])}
            {last && !live && liveLine(false)}
            {last && children}
          </div>
          {/* Copy stands in the space a finished turn leaves under it. */}
          {words !== "" && (
            <div style={{ ...row, height: t("metrics.hit") }}>
              <div metadata={{ hoverOnly: true }} style={row}>
                <CopyButton text={words} label="Copy reply" send={send} />
              </div>
            </div>
          )}
        </div>
      );
    })}
  </>;
}

/** What the running turn is doing, in a few words: the step in flight (the
 * agent's own label, "Checking clip 5 of 12"), else its phase. */
function liveLabel(s: Snapshot, n: NativeFacts, starting: boolean, underway: boolean): string {
  const live = messages(s).filter((m) => m.live).at(-1);
  const last = live ? activity(live.steps).at(-1) : undefined;
  const step = last?.kind === "tools"
    ? last.details.filter((d) => d.status === "running" && !d.task).at(-1)
    : undefined;
  if (step && !starting && !s.stopping && !n.needsAnswer)
    // A command or file the step works on is what it is doing: "Running ls -la".
    return step.target && !step.task && ["run", "read", "edit", "search"].includes(step.family)
      ? `${step.verb} ${step.target}`
      : step.verb;
  const phase = turnPhase(s, n, starting);
  // A turn that has already worked, picking up again after a direction,
  // is working, not starting.
  return underway && phase === "Starting…" ? "Working" : phase;
}

/** Whether the turn since the person's last request has already worked:
 * a direction sent mid-turn starts nothing new. */
function turnUnderway(s: Snapshot): boolean {
  const list = messages(s);
  let asked = list.length - 1;
  while (asked >= 0 && !(list[asked]!.role === "user" && !list[asked]!.steering)) asked--;
  return list.slice(asked + 1).some((m) => m.role === "trace" && m.steps.length > 0);
}

/**
 * The running turn, at the end of its work: what it is doing now, and the
 * turn's clock until its own row under the message counts. Shown after a moment, so a quick turn never
 * flashes it. A provider gone quiet turns it into a notice that says so,
 * with Keep Waiting and Restart Turn.
 */
function LiveLine({
  s,
  n,
  send,
  starting,
  opening,
  turnMs,
  counted,
}: {
  s: Snapshot;
  n: NativeFacts;
  send: Send;
  starting: "waiting" | "delayed" | null;
  /** The turn hasn't shown anything yet. */
  opening: boolean;
  turnMs: number | null;
  /** The turn's own row counts already ("Working for 12s"). */
  counted: boolean;
}) {
  const running = s.runId !== null || opening;
  const key = running ? s.threadId : null;
  const [armed, setArmed] = useState<string | null>(null);
  useLayoutEffect(() => {
    if (key === null) {
      setArmed(null);
      return;
    }
    const timer = setTimeout(() => setArmed(key), SHOW_AFTER_MS);
    return () => clearTimeout(timer);
  }, [key]);
  if (!running) return null;
  if (s.stalled) {
    const title = `No reply from ${quietProvider(s)} for ${workDuration(s.stalled.silentMs)}`;
    return (
      <div
        id="agent-stalled"
        role="alert"
        label={`${title}. The connection may have dropped. Your edits so far are safe.`}
        style={{ ...column, gap: t("space.xs") }}
      >
        <div style={row}>
          <div style={glyphColumn}>
            <div
              metadata={{ symbol: "clock" }}
              style={{ color: t("colors.warning"), symbolSize: t("metrics.symbol_inline"), flexShrink: 0 }}
            />
          </div>
          <text
            style={{
              ...quiet,
              ...shrink,
              color: t("colors.warning"),
              fontWeight: t("typography.semibold_weight"),
              fontVariantNumeric: "tabular-nums",
            }}
          >
            {title}
          </text>
        </div>
        <div style={{ ...column, gap: t("metrics.text_padding"), paddingLeft: t("metrics.hit") }}>
          <text style={{ ...quiet, ...shrink }}>
            The connection may have dropped. Your edits so far are safe.
          </text>
          <div style={{ ...row, gap: t("metrics.text_padding") }}>
            <UI.PushButton
              id="agent-keep-waiting"
              style={cardControl}
              label="Keep Waiting"
              onClick={() => send({ type: "keepWaiting" })}
            />
            <UI.PushButton
              id="agent-restart-turn"
              style={cardControl}
              label="Restart Turn"
              onClick={() => send({ type: "restartTurn" })}
            />
          </div>
        </div>
      </div>
    );
  }
  if (opening && starting === "waiting") return null;
  if (armed !== key && (turnMs ?? 0) < SHOW_AFTER_MS) return null;
  const label = liveLabel(s, n, opening, turnUnderway(s));
  const phrase = label.endsWith("…");
  // A phase still opening ("Starting…") takes the clock too once it has
  // taken a few seconds, so a slow start never reads as a frozen one.
  const clock =
    counted || turnMs === null || s.stopping || (phrase && turnMs < 3000) ? "" : workDuration(turnMs);
  const said = clock && phrase ? label.slice(0, -1) : label;
  return (
    <div
      id="agent-live"
      role="status"
      label={clock ? `${said}, ${clock}` : said}
      style={{ ...row, minHeight: t("metrics.hit"), paddingRight: t("metrics.gap") }}
    >
      <div style={glyphColumn}>
        <UI.ProgressRow label={label}>{[]}</UI.ProgressRow>
      </div>
      <text
        style={{
          ...faint,
          ...shrink,
          whiteSpace: "nowrap",
          textOverflow: "ellipsis",
        }}
      >
        {said}
      </text>
      <div style={{ flexGrow: 1, minWidth: t("metrics.gap") }} />
      {clock && (
        <text style={{ ...faint, flexShrink: 0, fontVariantNumeric: "tabular-nums" }}>{clock}</text>
      )}
    </div>
  );
}

// ── Queue ────────────────────────────────────────────────────────────────

/** What Send does with the words in the composer, and says it does. */
export function sendAs(s: Snapshot, n: NativeFacts): { does: "save" | "send" | "steer" | "queue"; label: string; title: string } {
  if (s.queue?.some((q) => q.editing))
    return { does: "save", label: "Save queued message", title: here("Save this queued message · Return", "Save this queued message · Enter") };
  if (s.runId === null) return { does: "send", label: "Send", title: here("Send · Return", "Send · Enter") };
  if (steersNow(s, n))
    return {
      does: "steer",
      label: "Steer",
      title: here("Steer this turn · Return\nSend after this turn · ⌘Return\nStop · ⌘.", "Steer this turn · Enter\nSend after this turn · Ctrl+Enter\nStop · Ctrl+."),
    };
  return { does: "queue", label: "Up next", title: here("Send after this turn · Return\nStop · ⌘.", "Send after this turn · Enter\nStop · Ctrl+.") };
}
const SEND_SYMBOL = { save: "composer.send", send: "composer.send", steer: "arrow.turn.down.right", queue: "text.append" };
/** Return reaches the running turn now (else it joins the queue). */
const steersNow = (s: Snapshot, n: NativeFacts) =>
  s.runId !== null && n.steering === "live" && !s.queue?.length;
/** A small text action in a queue row (Steer, Save). */
function QueueAction({
  label,
  title,
  onClick,
  strong: emphasis,
}: {
  key?: string;
  label: string;
  title: string;
  onClick: () => void;
  strong?: boolean;
}) {
  return (
    <button
      role="button"
      label={label}
      title={title}
      tabIndex={0}
      onClick={onClick}
      metadata={{ hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
      style={{
        ...target,
        ...row,
        flexShrink: 0,
        justifyContent: "center",
        height: t("metrics.hit"),
        paddingLeft: t("metrics.gap"),
        paddingRight: t("metrics.gap"),
        borderRadius: t("metrics.inner_radius"),
      }}
    >
      <text
        style={{
          ...quiet,
          color: t(emphasis ? "colors.text" : "colors.secondary"),
          ...(emphasis ? { fontWeight: t("typography.medium_weight") } : {}),
        }}
      >
        {label}
      </text>
    </button>
  );
}
/** A glyph-only action in a queue row (Edit, Remove). */
function QueueIcon({
  label,
  title,
  symbol,
  onClick,
}: {
  key?: string;
  label: string;
  title: string;
  symbol: string;
  onClick: () => void;
}) {
  return (
    <button
      role="button"
      label={label}
      title={title}
      tabIndex={0}
      onClick={onClick}
      metadata={{ symbol, hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
      style={{
        ...target,
        ...row,
        flexShrink: 0,
        justifyContent: "center",
        width: t("metrics.hit"),
        height: t("metrics.hit"),
        borderRadius: t("metrics.inner_radius"),
        color: t("colors.secondary"),
        symbolSize: t("metrics.symbol_inline"),
      }}
    />
  );
}
/**
 * Up next: messages waiting for the turn to end, in the order they'll go,
 * as the top band of the composer itself (one unit, one corner). Each can
 * be sent now (into the running turn where its harness takes a word
 * mid-turn: Steer; else Send Now, which restarts the turn with it), edited
 * in the composer (it keeps its place) or removed. After a stop they wait
 * for Send Now. Each shows its words whole.
 */
function UpNext({ s, n, send }: { s: Snapshot; n: NativeFacts; send: Send }) {
  const queue = s.queue ?? [];
  if (!queue.length) return null;
  const editing = queue.some((q) => q.editing);
  const draftEmpty = !s.draft.text && !s.attachments.length;
  const working = s.runId !== null;
  const live = working && n.steering === "live";
  return (
    <div
      id="agent-queue"
      role="list"
      label={`Up next, ${queue.length} ${queue.length === 1 ? "message" : "messages"}`}
      metadata={{ reveal: true }}
      style={{
        ...column,
        paddingTop: t("space.xs"),
        paddingBottom: t("space.xs"),
        paddingLeft: t("space.xs"),
        paddingRight: t("space.xs"),
        gap: t("metrics.border"),
        borderBottomWidth: t("metrics.border"),
        borderColor: t("colors.hairline"),
      }}
    >
      {queue.map((q, i) => {
        const words = q.text.trim();
        const count = q.attachments.length;
        const files = count ? `${count} ${count === 1 ? "file" : "files"}` : "";
        return (
          <div
            key={q.id}
            role="listitem"
            label={`Up next ${i + 1}: ${words.split("\n")[0] ?? ""}${files ? `, ${files}` : ""}`}
            metadata={{ hoverGroup: true, hoverStyle: { background: t("colors.hover") } }}
            style={{
              ...row,
              alignItems: "start",
              minHeight: t("metrics.row"),
              paddingLeft: t("space.sm"),
              borderRadius: t("metrics.inner_radius"),
              gap: t("space.xs"),
            }}
          >
            <div
              style={{
                ...column,
                ...shrink,
                flexGrow: 1,
                paddingTop: t("space.xs"),
                paddingBottom: t("space.xs"),
                minHeight: t("metrics.row"),
                justifyContent: "center",
              }}
            >
              <div style={{ ...row, alignItems: "start", gap: t("metrics.gap") }}>
                {i === 0 && !q.editing && (
                  <text style={{ ...faint, flexShrink: 0, whiteSpace: "nowrap" }}>Up next</text>
                )}
                <text
                  style={{
                    ...quiet,
                    ...shrink,
                    color: t(q.editing ? "colors.muted" : "colors.text"),
                  }}
                >
                  {q.editing ? "Editing in the composer…" : words.replace(/\s*\n\s*/g, " ")}
                </text>
              </div>
              {count > 0 && !q.editing && (
                <div style={{ ...row, flexWrap: "wrap", gap: t("space.xs"), paddingTop: t("space.hair") }}>
                  {q.attachments.map((a, k) => (
                    <AttachmentTile key={k} a={a} shown="queued" send={send} />
                  ))}
                </div>
              )}
            </div>
            <div style={{ ...row, flexShrink: 0, minHeight: t("metrics.row") }}>
              {q.editing ? (
                <>
                  <QueueAction
                    label="Cancel"
                    title="Keep the message as it was"
                    onClick={() => send({ type: "queueCancel" })}
                  />
                  <QueueAction
                    label="Save"
                    title="Save the composer's words in its place"
                    strong
                    onClick={() => send({ type: "queueSave" })}
                  />
                </>
              ) : (
                <>
                  {!editing && draftEmpty && (
                    <QueueIcon
                      label="Edit"
                      title="Edit in the composer"
                      symbol="pencil"
                      onClick={() => send({ type: "queueEdit", id: q.id })}
                    />
                  )}
                  <QueueIcon
                    label="Remove"
                    title="Remove from Up next"
                    symbol="xmark"
                    onClick={() => send({ type: "queueRemove", id: q.id })}
                  />
                  {!editing && !n.needsAnswer && !s.stopping && (
                    <QueueAction
                      label={live ? "Steer" : "Send Now"}
                      title={
                        live
                          ? "Send to the agent now, in this turn"
                          : working
                            ? "Stop this turn and start again with it"
                            : "Send it now"
                      }
                      strong
                      onClick={() => send({ type: "queueSend", id: q.id })}
                    />
                  )}
                </>
              )}
            </div>
          </div>
        );
      })}
    </div>
  );
}

// ── Composer ─────────────────────────────────────────────────────────────
/** Below this panel width Approvals steps out of the composer's row. */
export const NARROW = 400;
/** Below this the effort takes its short name ("Med"): the host's
 *  `atMinimumDockWidth` (builtins' `AGENT_FULL_ROW`). */
export const NARROWEST = 340;
/** Below this (the dock goes to 200 pt) the effort steps out too, so the
 *  model's name keeps its room. */
export const TIGHTEST = 260;
/** The catalog's name for a value (the value itself when unlisted). The
 *  model already names the provider's default model for "no choice"; only
 *  before a provider lists its models is there none, and then the picker
 *  names the provider (`fallback`), never a "Default" that is no model. */
function named(entries: [string, string][], current: string, fallback = "") {
  return entries.find(([v]) => v === current)?.[1] || current || fallback;
}
/** Names a catalogue listed this session, so a thread keeps its model's name
 *  while the catalogue is away (signed out, or a 401). */
const seenModelNames = new Map<string, string>();
/** A model's name: the catalogue's, else `modelDisplayName`, else `fallback`
 *  when no model is chosen. Never the raw id. */
function modelNamed(entries: [string, string][], id: string, fallback = "") {
  const label = entries.find(([v]) => v === id)?.[1];
  if (label && label !== id) {
    seenModelNames.set(id, label);
    return label;
  }
  return id ? (seenModelNames.get(id) ?? modelDisplayName(id)) : fallback;
}
/** A saved model the catalog no longer lists stays visible, by name, rather
 *  than missing; no choice is never a row of its own. */
function pairs(entries: [string, string][], current: string) {
  const options = entries.map(([v, label]) => ({ v, label: label && label !== v ? label : modelNamed(entries, v) }));
  return !current || entries.some(([v]) => v === current)
    ? options
    : [...options, { v: current, label: modelNamed(entries, current) }];
}
function Composer({
  s,
  n,
  send,
  submit,
  stop,
  submitting,
  optimistic,
  menu,
  shown,
  width = null,
}: {
  key?: string;
  /** The panel's measured width (10 pt steps), null until the host says. */
  width?: number | null;
  s: Snapshot;
  n: NativeFacts;
  send: Send;
  submit: (action: Action) => void;
  stop: () => void;
  submitting: boolean;
  optimistic?: string;
  menu?: Menu;
  /** Counts the panel's showings (each change of presentation). */
  shown: number;
}) {
  const [dragging, setDragging] = useState(false);
  const working = s.runId !== null;
  // The row fits its real width, never clipping a control part-way:
  // Approvals steps out first, then the effort takes its short name, then
  // the effort steps out.
  const fit =
    n.atMinimumDockWidth || (width !== null && width < NARROWEST)
      ? "narrowest"
      : width !== null && width < NARROW
        ? "narrow"
        : "wide";
  const harness = harnessMode(s);
  const available = n.connection === "connected" || working;
  const disabled = !available || s.composerDisabled;
  // With the Powermove harness, signed out keeps the composer as it is: a
  // draft can be written; the chooser and one line under it lead to
  // Settings › Providers.
  const signedOut = harnessSignedOut(s, n);
  const fieldDisabled = harness ? s.composerDisabled : disabled;
  const acceptsFiles = !disabled && s.attachments.length < 6;
  const dropTarget = acceptsFiles && (dragging || n.dropTarget);
  const placeholder = !available && !harness
    ? "Connect an agent to start"
    : working
      ? "Add direction…"
      : "Ask, edit, build anything.";
  const hasDraft = s.draft.text.trim().length > 0 || s.attachments.length > 0;
  const editingQueue = s.queue?.some((q) => q.editing) ?? false;
  const sending = sendAs(s, n);
  // The composer's one surface: lifted off the panel; in the popover, whose
  // ground is the floating surface, a step more. Drops add only the
  // selected-fill wash. The draft is written on it (the field takes the
  // same fill, so no well shows).
  const surface = t(
    dropTarget
      ? "colors.selected_fill"
      : n.presentation === "popover"
        ? "colors.raised"
        : "colors.field",
  );
  const openModelMenu = useRef<{ anchor: number; rows: string } | null>(null);
  const requestModelMenu: Menu = async (request) => {
    const open = {
      anchor: request.anchor,
      rows: JSON.stringify(request.options),
    };
    openModelMenu.current = open;
    try {
      return await menu?.(request);
    } finally {
      if (openModelMenu.current === open) openModelMenu.current = null;
    }
  };
  const modelName = modelNamed(
    s.catalog.models,
    s.settings.model,
    named(s.catalog.providers, s.settings.provider),
  );
  const shownModel = harnessModel(s, n);
  // The model's reasoning effort is its own menu beside the model's; a
  // model with no effort levels lists none, and the pill has no effort part.
  const efforts = s.catalog.efforts.filter((e) => e && e !== "default");
  // A level just picked from this model's own list shows in the pill at
  // once, before the kernel's next publication carries it (nothing flickers
  // back). Only a level: a picked model's levels and default come with the
  // kernel's publication, so the pill never pairs a model with a level it
  // can't run. A pick the kernel refused falls back when it answers, or
  // after a beat.
  const [picked, setPicked] = useState<string | null>(null);
  useLayoutEffect(
    () => setPicked(null),
    [s.settings.provider, s.settings.model, s.settings.effort, efforts.join(" ")],
  );
  useLayoutEffect(() => {
    if (picked === null) return;
    const timer = setTimeout(() => setPicked(null), PICK_SETTLE_MS);
    return () => clearTimeout(timer);
  }, [picked]);
  const effortNow =
    picked !== null && efforts.includes(picked) ? picked : currentEffort(s, efforts);
  const effortName = effortNow ? effortLabel(effortNow) : "";
  const choicesLocked = working || s.composerDisabled;
  const [openPicker, setOpenPicker] = useState<string | null>(null);
  const menuEpoch = useRef(0);
  // Provider and model share one menu. A provider row keeps it open: the
  // Model section follows that provider, its default ticked, in the same
  // menu; it closes on a model, Escape or a click outside.
  const latest = useRef(s);
  latest.current = s;
  const native = useRef(n);
  native.current = n;
  const awaiting = useRef<{
    anchor: number;
    provider: string;
    epoch: number;
  } | null>(null);
  // With the harnesses, the pill's model part opens the model picker
  // (PM-727, Capy's layout): the harnesses as a rail attached to the card of
  // the models the chosen one runs, under their account headings, with
  // Aero's usage monitor at its foot. Signed out, the card leads to
  // Settings › Providers.
  const chooserRequest = (s: Snapshot): { options: MenuOption[]; usage?: [string, string][] } => {
    const n = native.current;
    const harness = s.settings.provider;
    const harnessName = named(s.catalog.providers, harness);
    const options: MenuOption[] = s.catalog.providers.map(([id, label]) => ({
      kind: "harness",
      label,
      value: `provider:${id}`,
      checked: id === harness,
      icon: `provider.${harnessMark(id)}`,
      stays: true,
    }));
    const listed = pairs(s.catalog.models, s.settings.model);
    // Nothing to choose: one compact pane with its one action (Try Again
    // for a harness that couldn't start), and no card. The composer's own
    // line says where to sign in.
    // Aero on Free: one quiet line and Subscribe…, which opens Settings ›
    // Account on its plans.
    if (aeroNeedsPlan(s, n) && s.runId === null) {
      const action = needsPlanAction(n.aero);
      options.push({ kind: "status", label: needsPlanCopy(n.aero), value: "" });
      if (action) options.push({ kind: "action", label: `${action}…`, value: "subscribe:" });
      return { options };
    }
    const fault = !harnessSignedOut(s, n) && n.connection === "unavailable" && s.runId === null;
    if (harnessSignedOut(s, n) || !listed.length || fault) {
      // The compact card says it once: what's wrong, then its one button.
      // A sign-in waiting on the browser, or a saved one whose runtime is
      // coming back, is no sign-out.
      const waiting = n.connection === "waiting" && s.runId === null;
      const status = fault
        ? `${harnessName} couldn’t start.`
        : waiting
          ? `Finish signing in to ${providerName(harness)} in your browser.`
          : n.connection === "checking"
            ? `Checking your ${providerName(harness)} sign-in…`
            : n.findingModels && !harnessSignedOut(s, n)
              ? "Finding models…"
              : (harness === "aero" && n.aeroAway) || signInCopy(harness);
      options.push({ kind: "status", label: status, value: "" });
      options.push(
        fault
          ? { kind: "action", label: "Try Again", value: "retry:" }
          : waiting && n.signInPage
            ? { kind: "action", label: "Open Sign-In Page", value: "signInPage:" }
          : harness === "aero" && !n.aeroAway
            ? { kind: "action", label: "Sign In to Powermove…", value: "providers:" }
            : { kind: "action", label: "Connect a provider…", value: "providers:" },
      );
      // Its page may show a code instead of coming back to Powermove.
      if (waiting && n.signInCode)
        options.push({ kind: "action", label: "Enter Code…", value: "signInCode:" });
      return { options };
    }
    const shown = harnessModel(s, n);
    const groups = new Map<string, MenuOption[]>();
    for (const { v, label } of listed) {
      const heading = accountHeading(harness, v, n);
      const rows = groups.get(heading) ?? [];
      rows.push({
        kind: "model",
        label: chooserName(s.catalog.models, v, label),
        value: `model:${v}`,
        checked: v === shown,
        icon: `provider.${harness === "aero" ? aeroModelMark(v) : providerMark(harness, providerGroup(harness, v))}`,
      });
      groups.set(heading, rows);
    }
    const order = ["Powermove", "ChatGPT", "OpenAI API key", "Claude", "Anthropic API key", "Development"];
    const rank = (heading: string) => order.indexOf(heading) >>> 0;
    for (const heading of [...groups.keys()].sort((a, b) => rank(a) - rank(b)))
      options.push({ kind: "heading", label: heading, value: "", icon: headingIcon(heading) }, ...groups.get(heading)!);
    // Out of credits: until when, extra usage and the bigger plan (Settings › Account).
    const spent = harness === "aero" ? n.aero?.outOfCredits : null;
    const team = n.aero?.team;
    if (spent) {
      options.push({
        kind: "status",
        label: team
          ? `${team.name} is out of credits${spent.resets ? ` until ${spent.resets}` : " this month"}.`
          : spent.resets ? `Out of credits until ${spent.resets}.` : "Out of credits this month.",
        value: "",
      });
      // A team's are its owners' to add to, on its own page (Subscribe leads there).
      const page = team ? "subscribe:" : "account:";
      const can = !team || team.owner;
      if (can && spent.extraUsage) options.push({ kind: "action", label: "Add Extra Usage…", value: page });
      if (can && spent.upgrade) options.push({ kind: "action", label: `Upgrade to ${spent.upgrade}…`, value: page });
    }
    options.push({ kind: "add", label: "Providers…", value: "providers:" });
    // Aero's usage monitor (credits, plan, reset day) once the backend has
    // answered; Claude Code and Codex report none.
    const usage = harness === "aero" && n.aero?.usage.length ? n.aero.usage : undefined;
    return { options, ...(usage ? { usage } : {}) };
  };
  const modelRows = (s: Snapshot): MenuOption[] =>
    harnessMode(s) ? chooserRequest(s).options : s.catalog.providers.flatMap(([provider, providerName]) => {
      const active = provider === s.settings.provider;
      const group = native.current.modelGroups?.[provider];
      const category = provider === "compatible"
        ? (native.current.connectedModelName ?? providerName)
        : providerName;
      const models = active
        ? pairs(s.catalog.models, s.settings.model)
        : (group ?? []).map(([v, label]) => ({ v, label }));
      const defaults = new Set(group?.filter(([, , on]) => on).map(([id]) => id));
      const rows: MenuOption[] = models.map(({ v, label }) => ({
        label: label.replace(/\s*\([^)]*context[^)]*\)/i, ""),
        detail: label.match(/\(([^)]*context[^)]*)\)/i)?.[1],
        value: active ? `model:${v}` : `other:${provider}:${v}`,
        checked: active && v === s.settings.model,
        default: defaults.has(v) || undefined,
        category,
        provider,
      }));
      if (!rows.length && !active)
        rows.push({ label: `Use ${category}`, category, value: `provider:${provider}`, stays: true });
      if (active && native.current.findingModels && !s.catalog.models.some(([id]) => id !== s.settings.model))
        rows.push({ label: "Finding models…", category, value: "", informational: true });
      return rows;
    });
  const modelSearch = (s: Snapshot) => s.catalog.models.length > 12;
  /** The model menu's request, or the chooser's with the Powermove harness. */
  const modelRequest = (s: Snapshot) => {
    if (!harnessMode(s))
      return { picker: "model" as const, search: modelSearch(s), placeholder: "Search models", options: modelRows(s) };
    return { picker: "chooser" as const, placeholder: "Search models", ...chooserRequest(s) };
  };
  const modelMenu = (
    anchor: number,
    update: boolean,
    epoch = menuEpoch.current,
  ) =>
    void requestModelMenu({
      anchor,
      ...modelRequest(latest.current),
      ...(update ? { update } : {}),
    }).then((choice) => {
      if (menuEpoch.current !== epoch) return;
      if (typeof choice !== "string") {
        setOpenPicker(null);
        return;
      }
      const at = choice.indexOf(":");
      const [kind, value] = [choice.slice(0, at), choice.slice(at + 1)];
      const now = latest.current;
      if (kind === "subscribe") {
        setOpenPicker(null);
        send({ type: "subscribe" });
      } else if (kind === "account") {
        setOpenPicker(null);
        send({ type: "openSettings", section: "account" });
      } else if (kind === "providers") {
        setOpenPicker(null);
        send({ type: "openSettings" });
      } else if (kind === "retry") {
        setOpenPicker(null);
        send({ type: "retryConnection" });
      } else if (kind === "signInPage") {
        setOpenPicker(null);
        send({ type: "openSignInPage" });
      } else if (kind === "signInCode") {
        setOpenPicker(null);
        send({ type: "enterSignInCode" });
      } else if (kind === "provider") {
        if (value === now.settings.provider) return modelMenu(anchor, true);
        awaiting.current = { anchor, provider: value, epoch };
        send({ type: "setProvider", provider: value });
        // A switch the model refused: the open menu keeps working.
        setTimeout(() => {
          const pending = awaiting.current;
          if (
            pending?.provider !== value ||
            pending.epoch !== epoch ||
            menuEpoch.current !== epoch
          )
            return;
          awaiting.current = null;
          modelMenu(pending.anchor, true);
        }, 1000);
      }
      // The effort shown goes along: the new model keeps it when it
      // takes it, else runs at its own default.
      else if (kind === "model") {
        setOpenPicker(null);
        send({
          type: "setModel",
          model: value,
          effort: now.settings.effort,
        });
      } else if (kind === "other") {
        const colon = value.indexOf(":");
        setOpenPicker(null);
        send({ type: "setProvider", provider: value.slice(0, colon), model: value.slice(colon + 1) });
      }
    });
  const openModels = (anchor: number) => {
    menuEpoch.current++;
    awaiting.current = null;
    setOpenPicker("model");
    modelMenu(anchor, false);
  };
  useLayoutEffect(() => {
    const pending = awaiting.current;
    if (!pending || s.settings.provider !== pending.provider) return;
    awaiting.current = null;
    modelMenu(pending.anchor, true);
  }, [s.settings.provider, s.catalog.models]);
  useLayoutEffect(() => {
    const open = openModelMenu.current;
    if (!open) return;
    const options = modelRows(s);
    const rows = JSON.stringify(options);
    if (rows === open.rows) return;
    open.rows = rows;
    void menu?.({
      anchor: open.anchor,
      ...modelRequest(s),
      update: true,
      refresh: true,
    });
  }, [
    s.settings.provider,
    s.settings.model,
    s.settings.effort,
    s.catalog.efforts,
    s.catalog.providers,
    s.catalog.models,
    n.connection,
    n.signedOut,
    n.findingModels,
    n.modelGroups,
    n.connectedModelName,
  ]);
  // The shortcuts menu hangs from the composer, once per draft that asks
  // for it (the window's searchable menu); closing it unchosen leaves the
  // draft as typed.
  const composerNode = useRef<number | null>(null);
  const seen = useRef(s.draft.text);
  /** Writes in the draft for the person, the caret after what was written. */
  const put = (text: string, base: string, caret = text.length) =>
    send({
      type: "draft",
      text,
      selection: [caret, caret],
      base,
      put: true,
      ...(s.draft.sent === undefined ? {} : { composerEpoch: s.draft.sent }),
    });
  // "@" at the start of a word names something in the project: the menu
  // lists it, and the name chosen goes after the "@".
  const mention = (before: string, text: string) => {
    // The first letter after a send, or after words put here, follows the
    // draft the host has.
    const at = Math.max(mentionAt(before, text), mentionAt(s.draft.text, text));
    if (at < 0 || !menu || composerNode.current === null) return;
    void menu({
      anchor: composerNode.current,
      typed: "names",
      placeholder: "Search layers and media",
      options: [],
    }).then((name) => {
      if (typeof name !== "string") return;
      const until = at + 1 + name.length + 1;
      put(`${text.slice(0, at + 1)}${name} ${text.slice(at + 1).trimStart()}`, text, until);
    });
  };
  const edit = (event: SurfaceEvent) => {
    composerNode.current = Number(event.currentTarget);
    const text = event.value;
    if (optimistic !== undefined || event.composing || typeof text !== "string") return;
    const before = seen.current;
    seen.current = text;
    if (event.type === "change" && text === s.draft.text) return;
    const composerEpoch = event.composerEpoch ?? s.draft.sent;
    send({
      type: "draft",
      text,
      selection: event.selection ?? [text.length, text.length],
      base: s.draft.text,
      ...(composerEpoch === undefined ? {} : { composerEpoch }),
    });
    mention(before, text);
  };
  const focused = useRef(false);
  const opened = useRef<string | null>(null);
  const slashDraft =
    s.slash.visible && s.slash.choices.length ? s.draft.text : null;
  useLayoutEffect(() => {
    if (slashDraft === null) {
      opened.current = null;
      return;
    }
    if (!menu || opened.current === slashDraft || composerNode.current === null)
      return;
    opened.current = slashDraft;
    void menu({
      anchor: composerNode.current,
      typed: "commands",
      placeholder: "Search commands",
      options: s.slash.choices.map((c) => {
        const copy = n.slashCopy[c.id] ?? slashCopy(c.id, c.value, s);
        return { label: `${copy.label} — ${copy.description}`, value: c.id };
      }),
    }).then((id) => {
      if (typeof id === "string") send({ type: "chooseSlash", id });
    });
  }, [slashDraft]);
  // The "+" menu: what can go with the draft (files).
  const full = s.attachments.length >= 6;
  const canAttach = !disabled;
  const approvalsInRow = fit === "wide";
  const canApprove = !!menu && !working && !s.composerDisabled;
  const openAdd = (anchor: number) => {
    awaiting.current = null;
    const epoch = ++menuEpoch.current;
    setOpenPicker("add");
    const options: MenuOption[] = [];
    if (canAttach && full)
      options.push({ label: "A message can carry six attachments", value: "", informational: true });
    else if (canAttach)
      // Capturing the window has its own button in the bar (after Approvals).
      options.push({ label: "Add Files…", value: "attach" });
    // Approvals has its own button where the row has room for it.
    if (canApprove && !approvalsInRow)
      options.push({ label: `Approvals: ${ACCESS[s.settings.access].label}…`, value: "access" });
    void menu?.({ anchor, picker: "add", search: false, placeholder: "", options }).then((choice) => {
      if (menuEpoch.current !== epoch) return;
      setOpenPicker(null);
      if (choice === "attach") send({ type: "attach" });
      if (choice === "access") openAccess(anchor);
    });
  };
  // Approvals / access mode: how far the agent may go on its own.
  const openAccess = (anchor: number) => {
    awaiting.current = null;
    const epoch = ++menuEpoch.current;
    setOpenPicker("access");
    void menu?.({
      anchor,
      picker: "access",
      search: false,
      placeholder: "",
      options: (Object.keys(ACCESS) as Access[]).map((value) => ({
        label: ACCESS[value].label,
        detail: ACCESS[value].detail,
        value,
        checked: value === s.settings.access,
      })),
    }).then((choice) => {
      if (menuEpoch.current !== epoch) return;
      setOpenPicker(null);
      if (typeof choice === "string" && choice in ACCESS && choice !== s.settings.access)
        send({ type: "setAccess", access: choice as Access });
    });
  };
  // The pill's effort part opens the reasoning menu: the model's levels in
  // order, ✓ on the one in use, on the model picker's card and rows.
  // Choosing one closes it and the pill reads the new level at once.
  const openEffort = (anchor: number) => {
    awaiting.current = null;
    const epoch = ++menuEpoch.current;
    setOpenPicker("effort");
    void menu?.({
      anchor,
      picker: "chooser",
      menu: "effort",
      placeholder: "",
      options: efforts.map((value) => ({
        kind: "effort",
        label: effortLabel(value),
        value,
        checked: value === effortNow,
      })),
    }).then((choice) => {
      if (menuEpoch.current !== epoch) return;
      setOpenPicker(null);
      if (typeof choice !== "string" || choice === effortNow) return;
      setPicked(choice);
      send({ type: "setModel", model: latest.current.settings.model, effort: choice });
    });
  };
  const ready = !disabled && !submitting && s.sendable;
  // Send and Stop are one circle at the row's end: a dim disc while there
  // is nothing to send, the text ink once there is (or while a run can be
  // stopped). With a draft during a run, Stop steps back beside Send.
  // Send and Stop are rounded rectangles of the pill's highlight box (its
  // height and corner), so the row reads as one family (no circles).
  function sendFace(lit: boolean): Style {
    return {
    ...row,
    justifyContent: "center",
    width: t("metrics.hit"),
    height: t("metrics.hit"),
    borderRadius: t("metrics.inner_radius"),
    background: t(lit ? "colors.text" : "colors.composer_send_idle"),
    color: t(lit ? (n.presentation === "popover" ? "colors.raised" : "colors.floating") : "colors.muted"),
    symbolSize: t("metrics.composer_symbol"),
    };
  }
  const hitBox: Style = {
    ...target,
    ...row,
    justifyContent: "center",
    flexShrink: 0,
    width: t("metrics.hit"),
    height: t("metrics.hit"),
    borderRadius: t("metrics.hit"),
  };
  const dockMetadata = n.presentation === "docked" ? { docked: true } : undefined;
  const composer = (
    <div
      id="agent-composer"
      role="group"
      label="Message composer"
      // The chooser stands clear of the composer: its bounds are measured.
      metadata={{ menuAnchor: true, dropMedia: true, ...dockMetadata }}
      state={{ dropTarget }}
      data-pm-drop="files"
      onDragOver={() => {
        if (acceptsFiles) setDragging(true);
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={(e) => {
        setDragging(false);
        if (acceptsFiles)
          send({
            type: "attachInput",
            paths: (e.drag?.data["public.file-url"] ?? []) as string[],
            ...(e.drag?.types.includes("app.powermove.media") ? { media: true as const } : {}),
          });
      }}
      // One surface: the draft written straight on it, then under it one
      // row: "+", the model chooser, and Send at the end. Its corner follows
      // the panel's (or the popover's) corner it sits `text_padding` inside.
      style={{
        ...column,
        flexShrink: 0,
        background: surface,
        borderRadius: t(
          n.presentation === "popover"
            ? "metrics.composer_popover_radius"
            : "metrics.composer_radius",
        ),
        borderWidth: t("metrics.border"),
        borderColor: t("colors.hairline"),
        marginLeft: t("metrics.text_padding"),
        marginRight: t("metrics.text_padding"),
        marginBottom: t("metrics.text_padding"),
      }}
    >
      <UpNext s={s} n={n} send={send} />
      {(s.attachments.length > 0 || dropTarget || (s.draft.citations?.length ?? 0) > 0) && (
        <div
          style={{
            ...column,
            gap: t("metrics.gap"),
            paddingTop: t("space.md"),
            paddingLeft: t("space.md"),
            paddingRight: t("space.md"),
          }}
        >
          {s.attachments.length > 0 && (
            <div
              style={{
                ...row,
                alignItems: "start",
                flexWrap: "wrap",
                gap: t("metrics.gap"),
              }}
            >
              {s.attachments.map((a) => (
                <AttachmentTile
                  key={a.id}
                  a={a}
                  armed={s.draft.armed === a.id}
                  send={send}
                />
              ))}
            </div>
          )}
          <CitationChips key={s.threadId} s={s} send={send} />
          {dropTarget && (
            <text style={{ ...quiet, color: t("colors.accent_text") }}>
              Drop to attach
            </text>
          )}
        </div>
      )}
      <Field
        // Keep the same editor throughout a send. A thread change or a
        // new showing starts with that thread’s own draft.
        key={`${s.threadId}:composer-${shown}`}
        multiline
        id="agent-composer-text"
        label="Message Powermove agent"
        title={here(
          "Return to send · Shift-Return for a new line · @ for layers and media · / for shortcuts",
          "Enter to send · Shift+Enter for a new line · @ for layers and media · / for shortcuts",
        )}
        value={s.draft.text}
        disabled={fieldDisabled}
        metadata={{
          placeholder,
          submitOnReturn: true,
          ...(s.draft.put ? { hostValue: s.draft.put, hostCaret: s.draft.selection[1] } : {}),
          ...(s.draft.sent === undefined ? {} : { composerEpoch: s.draft.sent }),
          ...(optimistic === undefined ? {} : { composerSending: optimistic }),
          attachmentProject: s.projectId,
          attachmentThread: s.threadId,
        }}
        state={{ keyboardFocus: n.keyboardFocus === "composer" }}
        tabIndex={0}
        onInput={(event) => {
          edit(event);
          if (!focused.current) {
            focused.current = true;
            send({ type: "focus", focused: true });
          }
        }}
        onChange={edit}
        onKeyDown={(event) => {
          event.stopPropagation();
          const action = composerKey(event, s.draft.sent);
          if (event.key === "ArrowUp") {
            // Up in an empty composer brings the last message back to edit.
            const said = messages(s).findLast((m) => m.role === "user" && str(m.value.text).trim());
            const text = said && str(said.value.text);
            if (text && !hasDraft && !s.queue?.length && optimistic === undefined)
              put(text, s.draft.text);
          } else if (working && event.metaKey && event.key === "." && !event.repeat) {
            if (!s.stopping) stop();
          } else if (
            working && event.metaKey && event.key === "Enter" && !event.shiftKey &&
            !event.composing && !s.queue?.some((q) => q.editing)
          ) {
            if (!event.repeat && !disabled && hasDraft)
              submit({
                type: "submit",
                ...(typeof event.value === "string" ? { text: event.value } : {}),
                queue: true,
                ...(s.draft.sent === undefined ? {} : { composerEpoch: s.draft.sent }),
              });
          } else if (event.key === "Enter" && !event.shiftKey && !event.composing) {
            if (!event.repeat && !disabled) submit(action);
          } else {
            send(action);
          }
        }}
        style={{
          fontSize: t("typography.body"),
          color: t("colors.text"),
          background: surface,
          minWidth: t("metrics.hit"),
        }}
      />
      <div
        id="agent-options"
        metadata={dockMetadata}
        style={{
          ...row,
          height: t("metrics.hit"),
          marginTop: t("space.xl"),
          marginBottom: t("space.md"),
          paddingLeft: t("space.sm"),
          paddingRight: t("space.md"),
          gap: t("space.xs"),
        }}
      >
        <button
          id="agent-add"
          role="button"
          tabIndex={0}
          label="Add"
          title={approvalsInRow || working ? "Add files" : "Add files, Approvals"}
          disabled={!menu || (!canAttach && !(canApprove && !approvalsInRow))}
          open={openPicker === "add"}
          aria-haspopup="menu"
          aria-expanded={openPicker === "add"}
          metadata={{ menuAnchor: true, symbol: "composer.add" }}
          preventDefault={{ keydown: ["Enter", " "] }}
          onClick={(e) => openAdd(Number(e.currentTarget))}
          onKeyDown={(e) => {
            if (e.repeat || e.metaKey || e.ctrlKey || e.altKey) return;
            if (e.key === "Enter" || e.key === " ") openAdd(Number(e.currentTarget));
          }}
          style={{
            ...hitBox,
            ...(openPicker === "add" ? { background: t("colors.selected_fill") } : {}),
            color: t("colors.secondary"),
            symbolSize: t("metrics.composer_add_symbol"),
          }}
        />
        <ModelChooser
          docked={n.presentation === "docked"}
          mark={
            signedOut
              ? s.settings.provider === "aero" && !n.aeroAway
                ? "powermove"
                : null
              : harness
                ? providerMark(s.settings.provider, providerGroup(s.settings.provider, shownModel))
                : s.settings.provider
          }
          model={
            signedOut
              ? s.settings.provider === "aero" && !n.aeroAway
                ? "Sign in to Powermove"
                : "Connect a provider"
              : harness
                ? chooserName(
                    s.catalog.models,
                    shownModel,
                    modelNamed(s.catalog.models, shownModel, named(s.catalog.providers, s.settings.provider)),
                  )
                : modelName
          }
          effort={
            !signedOut &&
            efforts.length > 0 &&
            !(width !== null && width < TIGHTEST)
              ? effortName
              : null
          }
          effortText={!signedOut && efforts.length > 0 ? (fit === "narrowest" && effortNow ? effortShort(effortNow) : effortName) : null}
          disabled={!menu || choicesLocked}
          opened={openPicker}
          openModels={openModels}
          openEffort={openEffort}
          signedOut={signedOut}
          narrowest={fit === "narrowest"}
        />
        {/* Approvals can't change while a turn runs: it steps out of the
            row then, so the model's name keeps its room. In a narrow panel
            it is in the "+" menu, and Full access still shows as its shield. */}
        {!working && (approvalsInRow || s.settings.access === "full") && <button
          id="agent-access"
          role="button"
          tabIndex={0}
          label={`Approvals, ${ACCESS[s.settings.access].label}`}
          title={`Approvals: ${ACCESS[s.settings.access].label}`}
          disabled={!canApprove}
          open={openPicker === "access"}
          aria-haspopup="menu"
          aria-expanded={openPicker === "access"}
          metadata={{ menuAnchor: true }}
          preventDefault={{ keydown: ["Enter", " "] }}
          onClick={(e) => {
            if (canApprove) openAccess(Number(e.currentTarget));
          }}
          onKeyDown={(e) => {
            if (!canApprove || e.repeat || e.metaKey || e.ctrlKey || e.altKey) return;
            if (e.key === "Enter" || e.key === " ") openAccess(Number(e.currentTarget));
          }}
          style={{
            ...target,
            ...row,
            ...shrink,
            flexShrink: 8,
            height: t("metrics.hit"),
            paddingLeft: t("space.sm"),
            paddingRight: t("space.sm"),
            borderRadius: t("metrics.inner_radius"),
            ...(openPicker === "access" ? { background: t("colors.selected_fill") } : {}),
          }}
        >
          {approvalsInRow ? <>
          <text
            style={{
              ...shrink,
              fontSize: t("typography.body"),
              color: t(
                !canApprove
                  ? "colors.faint"
                  : s.settings.access === "full"
                    ? "colors.warning"
                    : "colors.muted",
              ),
              whiteSpace: "nowrap",
              textOverflow: "ellipsis",
            }}
          >
            {ACCESS[s.settings.access].label}
          </text>
          <div
            metadata={{ symbol: "composer.chevron", turn: openPicker === "access" }}
            style={{
              flexShrink: 0,
              width: t("metrics.composer_symbol"),
              height: t("metrics.composer_symbol"),
              symbolSize: t("metrics.composer_symbol"),
              marginLeft: t("space.xs"),
              color: t(
                !canApprove
                  ? "colors.faint"
                  : s.settings.access === "full"
                    ? "colors.warning"
                    : "colors.muted",
              ),
            }}
          />
          </> : (
            <div
              metadata={{ symbol: "shield.fill" }}
              style={{ color: t(canApprove ? "colors.warning" : "colors.faint"), symbolSize: t("metrics.composer_symbol") }}
            />
          )}
        </button>}
        {n.presentation === "docked" && <div style={{ flexGrow: 1, minWidth: t("space.xs") }} />}
        {/* Comments belong to the project. The Agent panel stays usable
            while the tool is on, including when no agent is signed in. */}
        <button
          id="agent-comment"
          role="button"
          tabIndex={0}
          label="Comment"
          title={
            n.commenting
              ? n.presentation === "docked"
                ? here("Click to turn off Comments. Option-click to comment on the Agent panel.", "Click to turn off Comments. Alt-click to comment on the Agent panel.")
                : "Click to turn off Comments"
              : here("Click or drag anything to comment, draw or record (⇧C)", "Click or drag anything to comment, draw or record (Shift+C)")
          }
          aria-pressed={n.commenting === true}
          preventDefault={{ keydown: ["Enter", " "] }}
          onClick={() => send({ type: "comment" })}
          onKeyDown={(e) => {
            if (e.repeat || e.metaKey || e.ctrlKey || e.altKey) return;
            if (e.key === "Enter" || e.key === " ") send({ type: "comment" });
          }}
          metadata={{ symbol: "composer.comment" }}
          style={{
            ...hitBox,
            flexShrink: 0,
            // On, it is filled with the accent of the comment pins.
            ...(n.commenting ? { background: t("colors.accent_text") } : {}),
            color: t(n.commenting ? "colors.floating" : "colors.muted"),
            symbolSize: t("metrics.composer_symbol"),
          }}
        />
        {aeroNeedsPlan(s, n) && needsPlanAction(n.aero) && (
          // Aero on Free: Checkout straight from the composer, a compact
          // accent pill beside the model's (the plan the backend offers).
          <button
            id="agent-subscribe"
            role="button"
            tabIndex={0}
            label={needsPlanAction(n.aero)!}
            title={n.aero?.team ? `Choose a plan for ${n.aero.team.name}` : "Subscribe to Aerolite in your browser"}
            onClick={() => send({ type: "subscribe" })}
            style={{
              ...target,
              ...row,
              flexShrink: 0,
              height: t("metrics.hit"),
              paddingLeft: t("space.md"),
              paddingRight: t("space.md"),
              borderRadius: t("metrics.inner_radius"),
              background: t("colors.accent_text"),
              color: t("colors.floating"),
            }}
          >
            <text style={{ ...strong, color: t("colors.floating") }}>{needsPlanAction(n.aero)}</text>
          </button>
        )}
        {n.presentation !== "docked" && <div style={{ flexGrow: 1, minWidth: t("space.xs") }} />}
        {/* One slot, one size: Stop while a turn runs, and with words
            written, what Return does with them. */}
        {working && !hasDraft && !editingQueue ? (
          <button
            id="agent-stop"
            metadata={dockMetadata}
            role="button"
            label="Stop current run"
            title={here("Stop · ⌘.", "Stop · Ctrl+.")}
            tabIndex={0}
            disabled={s.stopping}
            onClick={stop}
            style={hitBox}
          >
            <div
              id={dockMetadata ? "agent-send-face" : undefined}
              metadata={{ symbol: "composer.stop", ...dockMetadata, lit: !s.stopping }}
              style={sendFace(!s.stopping)}
            />
          </button>
        ) : (
          <button
            id="agent-send"
            metadata={dockMetadata}
            role="button"
            label={sending.label}
            title={sending.title}
            tabIndex={0}
            disabled={disabled || submitting || !s.sendable}
            onClick={(event) => {
              const text = event.value;
              const composerEpoch = event.composerEpoch ?? s.draft.sent;
              const queue = sending.does === "queue" || (sending.does === "steer" && event.metaKey === true);
              if (!event.composing && !disabled && s.sendable)
                submit({
                  type: "submit",
                  ...(typeof text === "string" ? { text } : {}),
                  ...(queue ? { queue: true } : {}),
                  ...(composerEpoch === undefined ? {} : { composerEpoch }),
                });
            }}
            style={hitBox}
          >
            <div
              id={dockMetadata ? "agent-send-face" : undefined}
              metadata={{
                symbol: SEND_SYMBOL[sending.does],
                ...dockMetadata,
                lit: ready,
              }}
              style={sendFace(ready)}
            />
          </button>
        )}
      </div>
    </div>
  );
  return composer;
}

// ── The panel ────────────────────────────────────────────────────────────

type LocalSend = { thread: string; row: Row; baseDraft: string; failed: boolean };

/** What the transcript keeps clear above a sent turn and under it. */
const TURN_INSET = 20;

export function AgentView({
  publication: { snapshot: published, native: n },
  send,
  menu,
}: {
  publication: Publication;
  send: Send;
  /** The window's field menu (threads, run choices, access, shortcuts). */
  menu?: Menu;
}) {
  const pending = useRef(false);
  const [holds, setHolds] = useState(0);
  const requestedStop = useRef<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [submission, setSubmission] = useState<LocalSend>();
  const [stopPending, setStopPending] = useState(false);
  const localSend =
    submission?.thread === published.threadId &&
    published.runId === null &&
    !published.rows.items.some((row) => row.id === submission.row.id)
      ? submission
      : undefined;
  const optimistic = localSend !== undefined && !localSend.failed;
  let s = published;
  if (localSend) {
    s = {
      ...published,
      rows: {
        count: published.rows.count + 1,
        range: [published.rows.range[0], published.rows.range[1] + 1],
        items: [...published.rows.items, localSend.row],
      },
    };
    if (optimistic) {
      s.runId = localSend.row.id;
      s.draft = { ...published.draft, text: "", selection: [0, 0], armed: null, citations: [] };
      s.attachments = [];
      s.sendable = false;
      s.stopping = stopPending;
    } else if (localSend.baseDraft === published.draft.text) {
      const text = str(localSend.row.value.text);
      s.draft = { ...published.draft, text, selection: [text.length, text.length] };
    }
  }
  const waiting = optimistic || published.starting === true;
  const [delayed, setDelayed] = useState(false);
  useLayoutEffect(() => {
    setDelayed(false);
    if (waiting) {
      const timer = setTimeout(() => setDelayed(true), 300);
      return () => clearTimeout(timer);
    }
  }, [waiting, published.threadId]);
  useLayoutEffect(() => {
    if (requestedStop.current === published.threadId && published.runId !== null) {
      requestedStop.current = null;
      setStopPending(false);
      send({ type: "stop" });
    }
  }, [published.runId, published.threadId, send]);
  const stop = () => {
    if (s.stopping) return;
    if (optimistic) {
      requestedStop.current = published.threadId;
      setStopPending(true);
    } else {
      send({ type: "stop" });
    }
  };
  const submit = (action: Action) => {
    if (pending.current) return;
    const authored = action.type === "submit" ? action.text
      : action.type === "key" ? action.key.value : undefined;
    const text = typeof authored === "string" ? authored : published.draft.text;
    if (!text.trim() && published.attachments.length === 0) return;
    pending.current = true;
    requestedStop.current = null;
    setStopPending(false);
    setSubmitting(true);
    const id = published.nextMessageId ?? `history:message-${published.rows.count}`;
    // A queued message being edited is saved in place: no new turn starts.
    const editing = published.queue?.some((q) => q.editing) === true;
    const start = published.runId === null && !n.needsAnswer && !editing ? {
      thread: published.threadId,
      baseDraft: published.draft.text,
      row: { id, commandId: id, value: obj(json({
        role: "user", text, attachments: published.attachments,
        citations: published.draft.citations ?? [],
      })), chosen: {}, open: false },
      failed: false,
    } : undefined;
    setSubmission(start);
    const settle = (failed: boolean) => {
      pending.current = false;
      setSubmitting(false);
      if (failed) {
        requestedStop.current = null;
        setStopPending(false);
      }
      setSubmission(failed && start ? {
        ...start,
        failed: true,
        row: { ...start.row, value: { ...start.row.value, delivery: "failed" } },
      } : undefined);
    };
    try {
      void Promise.resolve(send(action)).then(() => settle(false), () => settle(true));
    } catch {
      settle(true);
    }
  };
  const [jump, setJump] = useState<
    (Citation & { nonce: number }) | undefined
  >();
  const jumpSerial = useRef(0);
  const jumpTimer = useRef<ReturnType<typeof setTimeout> | undefined>(
    undefined,
  );
  useLayoutEffect(() => {
    setJump(undefined);
    return () => {
      if (jumpTimer.current !== undefined) clearTimeout(jumpTimer.current);
    };
  }, [s.threadId]);
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const [typed, setTyped] = useState<Record<string, string>>({});
  const [away, setAway] = useState(false);
  const [compactWelcome, setCompactWelcome] = useState(false);
  const [panelWidth, setPanelWidth] = useState<number | null>(null);
  const [panelHeight, setPanelHeight] = useState<number | null>(null);
  useLayoutEffect(() => setAway(false), [s.threadId]);
  const [jumps, setJumps] = useState(0);
  const newestUser = s.rows.items.reduce<string | undefined>(
    (last, item) => (item.value.role === "user" ? item.id : last),
    undefined,
  );
  const followed = useRef({ thread: s.threadId, user: newestUser, sends: 0 });
  if (followed.current.thread !== s.threadId) {
    followed.current = { thread: s.threadId, user: newestUser, sends: 0 };
  } else if (
    s.draft.sent === undefined &&
    s.rows.range[1] === s.rows.count &&
    newestUser &&
    followed.current.user !== newestUser
  ) {
    followed.current.user = newestUser;
    followed.current.sends++;
  }
  // A turn sent here gets the panel's height to itself: its message stands
  // at the top and the answer grows under it, following only once it
  // outgrows the view. A thread opened again shows its end as it is.
  const prompt = s.rows.items.findLast(
    (item) => item.value.role === "user" && item.value.steering !== true && item.value.delivery !== "queued",
  )?.id;
  const sentHere = useRef({ thread: s.threadId, prompt, fresh: false });
  if (sentHere.current.thread !== s.threadId)
    sentHere.current = { thread: s.threadId, prompt, fresh: false };
  else if (prompt !== sentHere.current.prompt)
    sentHere.current = { ...sentHere.current, prompt, fresh: s.runId !== null };
  // Each change of where the panel is shown (the popover opening, a dock)
  // counts as a new showing.
  const presentation = useRef({ at: n.presentation, count: 0 });
  if (presentation.current.at !== n.presentation)
    presentation.current = {
      at: n.presentation,
      count: presentation.current.count + 1,
    };
  // Stream updates must not republish historical prose through context.
  // Stable callbacks read current draft/rows at the moment of the action.
  const latestCitationState = useRef({ s, send, open });
  latestCitationState.current = { s, send, open };
  const citationContext = useMemo(() => ({
    threadId: s.threadId,
    cite: (q: Citation) => {
      const { s, send } = latestCitationState.current;
      send({ type: "citations", citations: [...(s.draft.citations ?? []), q] });
    },
    jump,
    reveal: (q: Citation) => {
      const { s, open } = latestCitationState.current;
      const expanded = { ...open };
      for (const entry of entries(s)) {
        const items =
          entry.kind === "work"
            ? entry.items
            : entry.kind === "message"
              ? [entry.message]
              : [];
        for (const message of items) {
          if (
            entry.kind === "work" &&
            (message.rowId === q.messageId ||
              message.steps.some((row) => row.id === q.messageId))
          )
            expanded[entry.key] = true;
          if (message.rowId === q.messageId) expanded[`said-${message.rowId}`] = true;
          for (const part of activity(message.steps))
            if (part.kind === "tools") {
              part.details.forEach((detail, i) => {
                if (detail.sourceId === q.messageId) {
                  expanded[part.key] = true;
                  expanded[`${part.key}:${detail.id}-${i}`] = true;
                  if (entry.kind === "work") expanded[entry.key] = true;
                }
              });
            }
        }
      }
      setOpen(expanded);
      setJump({ ...q, nonce: ++jumpSerial.current });
      if (jumpTimer.current !== undefined) clearTimeout(jumpTimer.current);
      jumpTimer.current = setTimeout(() => setJump(undefined), 1200);
    },
  }), [s.threadId, jump]);
  if (!n.visible) return null;
  const local: Local = {
    open,
    toggle: (key, value) => {
      // Opening something to read holds the transcript where it is: the
      // end no longer pulls it down as the opened rows grow it.
      if (value) setHolds((n) => n + 1);
      setOpen({ ...open, [key]: value });
    },
    typed,
    type: (key, text) => setTyped({ ...typed, [key]: text }),
  };
  const working = s.runId !== null;
  const connected = n.connection === "connected";
  const empty = s.rows.count === 0 && !working;
  // While the connection is still being checked, what was shown stays
  // (the original keeps setup and composer from flashing).
  const gate = !connected && !working && n.connection !== "checking";
  // With the Powermove harness the panel keeps its normal empty state and
  // composer: signing in is the chooser's (Settings › Providers); only a
  // fault is reported here.
  const harness = harnessMode(s);
  const fault =
    gate && harness && n.connection === "unavailable" && !n.signedOut && !aeroNeedsPlan(s, n);
  // Nothing to keep yet: the connection is the whole panel.
  const setup = gate && !harness && empty && !s.draft.text && !s.attachments.length;
  const popover = n.presentation === "popover";
  const welcome = empty && !setup;
  const cannotRun = gate && !harness ? (
    <Gate s={s} n={n} send={send} compact={!setup} />
  ) : fault && (
    <ErrorNotice
      raw={n.reason || `${named(s.catalog.providers, s.settings.provider)} couldn’t start.`}
      fallbackTitle={`${named(s.catalog.providers, s.settings.provider)} couldn’t start`}
      retry={() => send({ type: "retryConnection" })}
      id="agent-connect-error"
    />
  );
  const after = (
    <>
            {/* By the newest message, where the person writes. */}
            {!setup && !empty && cannotRun}
            {!setup && s.runId === null && s.interruptedRun && (
              <InterruptedNotice run={s.interruptedRun} send={send} />
            )}
            {/* Any agent's cuts, this panel's runs or one connected from
                outside (an empty thread), wait here for review. */}
            {!setup && s.runId === null && s.cutReview && s.cutReview.cuts.length > 0 && (
              <CutReview cuts={s.cutReview.cuts} send={send} local={local} />
            )}
            {s.stopError && (
              <div
                role="status"
                label="Couldn’t stop this task."
                style={{
                  ...row,
                  gap: t("metrics.gap"),
                  paddingLeft: t("metrics.agent_gap"),
                  paddingRight: t("metrics.agent_gap"),
                  paddingBottom: t("metrics.gap"),
                }}
              >
                <div
                  metadata={{ symbol: "exclamationmark.triangle.fill" }}
                  style={{
                    color: t("colors.danger"),
                    symbolSize: t("metrics.symbol_inline"),
                    flexShrink: 0,
                  }}
                />
                <text
                  style={{ ...quiet, ...shrink, color: t("colors.danger") }}
                >
                  Couldn’t stop this task.
                </text>
              </div>
            )}
            {!setup && <PlanPreview s={s} send={send} />}
    </>
  );
  const content = (
    <div
      id="agent-panel"
      role="group"
      label="Powermove agent"
      metadata={{ presentation: n.presentation }}
      style={{
        ...column,
        flexGrow: 1,
        ...(popover ? { width: t("metrics.agent_width") } : {}),
        background: t(popover ? "colors.floating" : "colors.panel"),
      }}
    >
      <Header s={s} n={n} send={send} menu={menu} />
      <div
        style={{
          ...column,
          overflow: "hidden",
          flexGrow: 1,
          flexShrink: 1,
          position: "relative",
        }}
      >
        <div
          id="agent-conversation"
          role="group"
          label={setup ? "Agent setup" : "Agent conversation"}
          tabIndex={0}
          onScroll={(e) => {
            const { away, compact, top, bottom, width, height } = obj(e.value);
            if (typeof away === "boolean") setAway(away);
            if (typeof compact === "boolean") setCompactWelcome(compact);
            if (typeof width === "number") setPanelWidth(width);
            if (typeof height === "number") setPanelHeight(height);
            if (top === true && s.rows.range[0] > 0)
              send({ type: "loadRows", direction: "earlier" });
            if (bottom === true && s.rows.range[1] < s.rows.count)
              send({ type: "loadRows", direction: "later" });
          }}
          metadata={{
            count: s.rows.count,
            range: s.rows.range as unknown as Json,
            // The host reports the scroller's real size: the composer's row
            // fits its width (`fit`), a sent turn stands in its height.
            scrollReportSize: true,
            ...(welcome
              ? {
                  scrollAnchor: "start",
                  scrollToken: s.threadId,
                  // The whole welcome (heading, line, three suggestions)
                  // needs about this much; below it, the compact welcome.
                  scrollCompactBelow: 148,
                }
              : {
                  scrollAnchor: "end",
                  scrollToken: `${s.threadId}:${jumps + (s.draft.sent === undefined ? followed.current.sends : s.draft.sent + Number(optimistic))}`,
                  ...(holds ? { scrollHold: holds } : {}),
                }),
          }}
          style={{
            ...column,
            ...target,
            overflow: "scroll",
            gap: t("metrics.agent_gap"),
            // The welcome's rows are washed past their words, which start
            // where a reply's do.
            paddingLeft: t(welcome ? "metrics.text_padding" : "metrics.agent_gap"),
            paddingRight: t(welcome ? "metrics.text_padding" : "metrics.agent_gap"),
          }}
        >
          <div
            id="agent-conversation-content"
            style={{
              ...column,
              flexShrink: 0,
              gap: t("metrics.agent_gap"),
              ...(welcome
                ? {}
                : {
                    paddingTop: t("metrics.gap"),
                    paddingBottom: t("metrics.inset"),
                  }),
            }}
          >
            <SubthreadBar s={s} send={send} />
            {s.saveError && (
              <div
                role="status"
                label="Thread history couldn’t be saved. Keep this window open."
                style={{
                  ...row,
                  gap: t("metrics.gap"),
                  paddingLeft: t("metrics.inset"),
                  paddingRight: t("metrics.inset"),
                  paddingBottom: t("metrics.gap"),
                }}
              >
                <div
                  metadata={{ symbol: "exclamationmark.triangle.fill" }}
                  style={{
                    color: t("colors.warning"),
                    symbolSize: t("metrics.symbol_inline"),
                    flexShrink: 0,
                  }}
                />
                <text
                  style={{ ...quiet, ...shrink, color: t("colors.warning") }}
                >
                  Thread history couldn’t be saved. Keep this window open.
                </text>
              </div>
            )}
            {(setup || empty) && cannotRun}
            {!setup &&
              (n.loadingHistory ? (
                <UI.ProgressRow label="Loading earlier messages…" />
              ) : null)}
            {!setup &&
              (empty ? (
                <Welcome s={s} n={n} send={send} compact={compactWelcome} />
              ) : (
                <Conversation
                  s={s}
                  n={n}
                  send={send}
                  local={local}
                  starting={waiting ? delayed ? "delayed" : "waiting" : null}
                  resend={
                    published.draft.text.trim() === "" && published.attachments.length === 0
                      ? (from, text) =>
                          submit({
                            type: "submit",
                            from,
                            text,
                            ...(published.runId === null ? {} : { queue: true }),
                            ...(published.draft.sent === undefined ? {} : { composerEpoch: published.draft.sent }),
                          })
                      : undefined
                  }
                  resume={
                    published.draft.text.trim() === "" && published.attachments.length === 0
                      ? (text) =>
                          submit({
                            type: "submit",
                            text,
                            ...(published.draft.sent === undefined ? {} : { composerEpoch: published.draft.sent }),
                          })
                      : undefined
                  }
                  retryLocal={localSend?.failed ? {
                    id: localSend.row.id,
                    run: () => submit({
                      type: "submit",
                      text: published.draft.text || str(localSend.row.value.text),
                      ...(published.draft.sent === undefined ? {} : { composerEpoch: published.draft.sent }),
                    }),
                  } : undefined}
                  room={sentHere.current.fresh && panelHeight !== null ? Math.max(0, panelHeight - TURN_INSET) : null}
                >
                  {after}
                </Conversation>
              ))}
            {(setup || empty) && after}
          </div>
        </div>
        {!setup && (
          <StatusPill
            away={!empty && away}
            onLatest={() => {
              if (s.rows.range[1] < s.rows.count)
                send({ type: "loadRows", direction: "latest" });
              setAway(false);
              setJumps(jumps + 1);
            }}
          />
        )}
      </div>
      {!setup &&
        harness &&
        s.settings.provider === "aero" &&
        !aeroNeedsPlan(s, n) &&
        !n.aero?.outOfCredits &&
        n.aero?.lowCredits && (
          <div
            id="agent-low-credits"
            role="status"
            label={aeroLowCreditsCopy(n.aero.lowCredits, n.aero.team?.name)}
            style={{
              ...row,
              flexShrink: 0,
              gap: t("metrics.gap"),
              paddingLeft: t("metrics.agent_gap"),
              paddingRight: t("metrics.agent_gap"),
              paddingBottom: t("space.xs"),
            }}
          >
            <div
              metadata={{ symbol: "exclamationmark.triangle.fill" }}
              style={{
                color: t(n.aero.lowCredits.level === "critical" ? "colors.danger" : "colors.warning"),
                symbolSize: t("metrics.symbol_inline"),
                flexShrink: 0,
              }}
            />
            <text
              style={{
                ...quiet,
                ...shrink,
                color: t(n.aero.lowCredits.level === "critical" ? "colors.danger" : "colors.warning"),
              }}
            >
              {aeroLowCreditsCopy(n.aero.lowCredits, n.aero.team?.name)}
            </text>
          </div>
        )}
      {!setup && (
        <Composer
          key={s.threadId}
          s={s}
          n={n}
          send={send}
          submit={submit}
          stop={stop}
          submitting={submitting}
          optimistic={optimistic && localSend ? str(localSend.row.value.text) : undefined}
          menu={menu}
          shown={presentation.current.count}
          width={panelWidth}
        />
      )}
    </div>
  );
  return (
    <GroundContext.Provider value={popover ? "colors.floating" : "colors.panel"}>
      <ProseSendContext.Provider value={send}>
        <CitationContext.Provider value={citationContext}>
          {content}
        </CitationContext.Provider>
      </ProseSendContext.Provider>
    </GroundContext.Provider>
  );
}
/** Mounted extension; onError is required so rejected work is never silently lost. */
export function AgentPanel({
  model,
  onError,
  menu,
}: {
  model: AgentModel;
  onError: (error: unknown) => void;
  menu?: Menu;
}) {
  const [publication, setPublication] = useState(() => model.inspect());
  useLayoutEffect(() => {
    const update = () => {
      try {
        setPublication(model.inspect());
      } catch (error) {
        onError(error);
      }
    };
    const stop = model.subscribe(update);
    update();
    return stop;
  }, [model, onError]);
  return (
    <AgentView
      publication={publication}
      menu={menu}
      send={(action) => {
        const dispatch = model.dispatch(action);
        void dispatch.catch(onError);
        return dispatch;
      }}
    />
  );
}
const namedKeys: Record<string, string> = {
  backspace: "Backspace",
  delete: "Delete",
  tab: "Tab",
};
export function composerKey(event: SurfaceEvent, currentEpoch?: number): Action {
  const { key, metaKey, ctrlKey, shiftKey, altKey, repeat, composing, value } = event;
  const composerEpoch = event.composerEpoch ?? currentEpoch;
  return {
    type: "key",
    ...(composerEpoch === undefined ? {} : { composerEpoch }),
    key: {
      ...(typeof value === "string" ? { value } : {}),
      key: namedKeys[key ?? ""] ?? key,
      metaKey,
      ctrlKey,
      shiftKey,
      altKey,
      repeat,
      composing,
    },
  };
}
