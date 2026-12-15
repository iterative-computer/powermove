import type { DrawOp } from "powermove/schemas";
import {
  baseURL,
  sample,
  main,
  original,
  props,
  branchChange,
  changedKeys,
  combined,
  conflicts,
  overview,
  statusOf,
  type Change,
  type Status,
  type Action,
  type Key,
  type Cut,
  type Branch,
  roles,
  type Page,
  type Role,
} from "./aero";
import { useDemo, localCut } from "./connection";
import { useState, useEffect, useLayoutEffect, useRef } from "preact/hooks";
import type { ComponentChildren } from "preact";
import { PopoverAnchor, TextField, token as t } from "powermove/components";
import type { BuiltinEnv, SlotName } from "powermove/builtin";
import {
  initialNotes,
  checkAttachments,
  attachmentLimit,
  matches,
  mentionQuery,
  agentReference,
  referenceLabel,
  timecode,
  type Note,
  type Project,
  type Reference,
} from "./review";

const column = { display: "flex", flexDirection: "column" };
const row = { display: "flex", flexDirection: "row", alignItems: "center" };
// Match the Store and Home spacing scale, keeping the Agent composer's own metrics.
const panelInset = 12;
const popoverInset = 16;
const fill = { flexGrow: 1, flexShrink: 1, minWidth: 0, overflow: "hidden" };
const text = {
  fontSize: t("typography.body"),
  color: t("colors.text"),
  lineHeight: 18,
};
const meta = {
  fontSize: t("typography.minimum"),
  color: t("colors.secondary"),
  lineHeight: 16,
};
const strong = { ...text, fontWeight: t("typography.semibold_weight") };
const accent = t("colors.accent_text"),
  surface = t("colors.fill"),
  hairline = t("colors.hairline");
// Like Agent, the prompt owns its draft instead of binding to a project property.
const PromptField = TextField as (
  props: Omit<Parameters<typeof TextField>[0], "binding">,
) => ReturnType<typeof TextField>;
const composerHit = {
  ...row,
  justifyContent: "center",
  flexShrink: 0,
  minWidth: t("metrics.hit"),
  minHeight: t("metrics.hit"),
  width: t("metrics.hit"),
  height: t("metrics.hit"),
  borderRadius: t("metrics.hit"),
};
const composerSurface = t("colors.floating");
const pillHover = { hoverGroup: true, hoverStyle: { background: "#514D49" } };
const rule = { height: 1, flexShrink: 0, background: hairline };
const shareText = { ...text, fontSize: 13, lineHeight: 16, color: "#F5F5F4" };
const shareMuted = { ...shareText, fontSize: 12, color: "#9C9B99" };
function symbol(name: string, size: number, color = "#9C9B99") {
  return (
    <div
      metadata={{ symbol: name }}
      style={{
        width: size,
        height: size,
        symbolSize: size,
        color,
        flexShrink: 0,
      }}
    />
  );
}
function Artwork({ chrome }: { chrome: boolean }) {
  const [size, setSize] = useState({ width: 260, height: 144 });
  const { width: w, height: h } = size;
  const sizeEvents = {
    onResize: (e: { value?: unknown }) => {
      const s = e.value as typeof size;
      if (s?.width > 0 && s.height > 0 && (s.width !== w || s.height !== h))
        setSize(s);
    },
  };
  const ops: DrawOp[] = [];
  if (chrome) {
    ops.push({ t: "rect", x: 0, y: 0, w, h, fill: "#101117" });
    for (let i = 0; i < 25; i++) {
      const inset = i * 2;
      ops.push({
        t: "rect",
        x: inset,
        y: i,
        w: w - 2 * inset,
        h: h - i * 2,
        radius: 30,
        fill: "#6A7FBC05",
      });
    }
    const lettering = Math.min(w, h * 2.3);
    const words = {
      t: "text" as const,
      x: 0,
      w,
      y: h * 0.5 - lettering * 0.149,
      text: "Flow",
      weight: 820,
      size: lettering * 0.23,
      align: "center" as const,
    };
    ops.push({ ...words, color: "#FBEFDD" });
    const bands = [
      "#B2C7D9",
      "#E3F0FE",
      "#FFFFFF",
      "#DAE0E7",
      "#BFCBD6",
      "#96AABD",
      "#8198AD",
      "#8490A5",
      "#454E61",
      "#616776",
      "#D1B5A9",
      "#F7DCC3",
      "#FFF5E8",
      "#A8B2BF",
    ];
    const bh = lettering * 0.018;
    bands.forEach((color, i) => {
      const y = h * 0.5 - lettering * 0.127 + bh * i;
      ops.push({
        t: "group",
        x: 0,
        y,
        w,
        h: bh + 0.2,
        clip: true,
        ops: [{ ...words, y: words.y - y, color }],
      });
    });
  } else {
    ops.push({ t: "rect", x: 0, y: 0, w, h, fill: "#061D1B" });
    for (let i = 0; i < Math.floor(w / 3); i++) {
      const x = i * 3,
        a =
          (0.1 + 0.75 * Math.pow(Math.cos((i - 7) * 0.105), 2)) *
          (0.15 +
            0.85 * Math.abs(Math.sin(i * 32.1 + 0.5) * Math.cos(i * 2.3)));
      ops.push({
        t: "rect",
        x,
        y: h * (0.5 - a * 0.47),
        w: 1.8,
        h: a * 0.94 * h,
        radius: 1,
        fill: i % 3 ? "#2BBA95" : "#76F1C2",
      });
    }
    for (const at of [0.15, 0.4, 0.65, 0.9]) {
      const x = at * w;
      ops.push(
        { t: "rect", x, y: 14, w: 1, h: h - 28, fill: "#F69A3DCC" },
        {
          t: "path",
          points: [
            [x - 4, 11],
            [x + 4, 11],
            [x + 4, 17],
            [x, 21],
            [x - 4, 17],
          ],
          closed: true,
          fill: "#FF9B3A",
        },
      );
    }
  }
  return (
    <canvas
      label={chrome ? "Chrome lettering" : "Audio beat markers"}
      {...sizeEvents}
      style={{ ...fill, width: "100%", height: "100%" }}
      ops={ops}
    />
  );
}
type ViewMode =
  | "Original"
  | "Revised"
  | "Side by Side"
  | "Swipe"
  | "Difference";
type CompareProps = {
  key?: string;
  base: Cut;
  other: Cut;
  poster: string;
  left: string;
  right: string;
  /** A revision opens on its result, and switches like the site. */
  review?: boolean;
  close: () => void;
  branch: () => void;
};
function CompareViewer({
  base,
  other,
  poster,
  left,
  right,
  review = false,
  close,
  branch,
}: CompareProps) {
  const [mode, setMode] = useState<ViewMode>(
    review ? "Revised" : "Side by Side",
  );
  const [wipe, setWipe] = useState(0.5);
  const [zoom, zoomIn] = useState(false);
  const [area, measure] = useState({ width: 826, height: 468 });
  const both = mode === "Side by Side";
  const compact = area.width < 600;
  const narrow = area.width < 530;
  const frameW = Math.max(
    1,
    Math.floor(
      Math.min(
        (area.width - 32 - (both ? 16 : 0)) / (both ? 2 : 1),
        ((area.height - 50) * 16) / 9,
      ),
    ),
  );
  const frameH = Math.round((frameW * 9) / 16);
  const top = Math.max(0, Math.round((area.height - frameH - 30) / 2) - 4);
  const start = Math.round(
    (area.width - frameW * (both ? 2 : 1) - (both ? 16 : 0)) / 2,
  );
  const factor = zoom ? 1.5 : 1;
  const w = frameW * factor,
    h = frameH * factor;
  const x = (frameW - w) / 2,
    y = (frameH - h) / 2;
  const image: DrawOp = {
    t: "image",
    resource: poster,
    x,
    y,
    w,
    h,
    fit: "cover",
  };
  function titles(c: Cut, color?: string): DrawOp[] {
    const size = (c.size * h) / 1080,
      cy = y + (c.position * h) / 1080;
    const result: DrawOp[] = [];
    if (
      !color ||
      base.position !== other.position ||
      base.title !== other.title ||
      base.size !== other.size
    )
      result.push({
        t: "text",
        x,
        y: cy - size * 0.63,
        w,
        text: c.title,
        align: "center",
        size,
        weight: 750,
        color: color ?? "#FFF6EC",
      });
    if (
      !color ||
      base.position !== other.position ||
      base.kicker !== other.kicker
    )
      result.push({
        t: "text",
        x,
        y: cy - h * 0.107,
        w,
        text: c.kicker,
        align: "center",
        size: h * 0.025,
        weight: 550,
        color: color ?? "#FFAE80",
      });
    return result;
  }
  const frame = (at: number, ops: DrawOp[]): DrawOp => ({
    t: "group",
    x: at,
    y: top,
    w: frameW,
    h: frameH,
    clip: true,
    ops,
  });
  const ops: DrawOp[] = [];
  const split = Math.round(frameW * wipe);
  if (both) {
    ops.push(
      frame(start, [image, ...titles(base)]),
      frame(start + frameW + 16, [image, ...titles(other)]),
    );
  } else if (mode === "Original" || mode === "Revised") {
    ops.push(
      frame(start, [image, ...titles(mode === "Revised" ? other : base)]),
    );
  } else if (mode === "Swipe") {
    ops.push(
      frame(start, [
        image,
        ...titles(other),
        {
          t: "group",
          x: 0,
          y: 0,
          w: split,
          h: frameH,
          clip: true,
          ops: [image, ...titles(base)],
        },
        { t: "rect", x: split - 1, y: 0, w: 2, h: frameH, fill: "#FFFFFF" },
        {
          t: "rect",
          x: split - 13,
          y: frameH / 2 - 13,
          w: 26,
          h: 26,
          radius: 13,
          fill: "#FFFFFF",
        },
        {
          t: "text",
          x: split - 13,
          y: frameH / 2 - 10,
          w: 26,
          text: "↔",
          size: 16,
          weight: 700,
          color: "#191815",
          align: "center",
        },
      ]),
    );
  } else {
    // The artwork is identical in this demo. Isolate only the changed type.
    ops.push(
      frame(start, [
        { t: "rect", x: 0, y: 0, w: frameW, h: frameH, fill: "#090908" },
        ...titles(base, "#F36357B8"),
        ...titles(other, "#40CF8ECC"),
      ]),
    );
  }
  const caption = (
    pos: number,
    captionWidth: number,
    label: string,
    isEdit: boolean,
  ) => {
    const color =
      mode === "Difference" ? (isEdit ? "#40CF8E" : "#F36357") : "#F5F5F4";
    const cy = top + frameH + 10;
    for (const d of [6, 3, 0])
      ops.push({
        t: "path",
        points: [
          [pos, cy + 5 + d],
          [pos + 7, cy + 1 + d],
          [pos + 14, cy + 5 + d],
          [pos + 7, cy + 9 + d],
        ],
        fill: color,
        stroke: "#191815",
        width: 1,
        closed: true,
      });
    ops.push({
      t: "text",
      text: captionWidth < 200 ? label.split(" · ")[0] : label,
      x: pos + 21,
      y: cy,
      w: captionWidth - 22,
      size: 13,
      color,
      weight: 500,
    });
  };
  const labelW = both ? frameW : (frameW - 16) / 2;
  if (mode === "Original") caption(start, frameW, left, false);
  else if (mode === "Revised") caption(start, frameW, right, true);
  else {
    caption(start, labelW, left, false);
    caption(start + labelW + 16, labelW, right, true);
  }
  function move(e: { value?: unknown }) {
    const point = e.value as { x: number };
    if (mode === "Swipe" && Number.isFinite(point?.x))
      setWipe(Math.min(0.99, Math.max(0.01, (point.x - start) / frameW)));
  }
  const sizeEvents = {
    onResize: (e: { value?: unknown }) => {
      const s = e.value as typeof area;
      if (
        s?.width > 0 &&
        s.height > 0 &&
        (s.width !== area.width || s.height !== area.height)
      )
        measure(s);
    },
  };
  return (
    <div
      style={{
        ...column,
        ...fill,
        position: "relative",
        background: "#191815",
      }}
    >
      <div
        style={{
          ...row,
          height: 48,
          paddingLeft: compact ? 8 : 16,
          paddingRight: compact ? 8 : 16,
          gap: 8,
          flexShrink: 0,
        }}
      >
        <div style={{ ...row, ...fill }}>
          {!review && (
            <button
              label="Branch from here"
              title="Branch from here"
              id="branch-menu"
              metadata={pillHover}
              onClick={branch}
              style={{
                ...row,
                gap: 7,
                background: "#363332",
                height: 28,
                paddingLeft: 10,
                paddingRight: 10,
                borderRadius: 8,
              }}
            >
              {symbol("point.3.connected.trianglepath.dotted", 15, "#F5F5F4")}
              {area.width >= 590 && (
                <text style={{ ...shareText, fontWeight: 500 }}>
                  Branch from here
                </text>
              )}
            </button>
          )}
        </div>
        <div
          style={{
            ...row,
            background: "#2E2D2B",
            padding: 2,
            borderRadius: 15,
          }}
        >
          {(
            [
              ...(review ? (["Original", "Revised"] as const) : []),
              "Side by Side",
              "Swipe",
              "Difference",
            ] as const
          ).map((m) => (
            <button
              label={m}
              title={m}
              id={"mode-" + m}
              key={m}
              onClick={() => {
                setMode(m);
              }}
              style={{
                ...row,
                height: 26,
                borderRadius: 13,
                paddingLeft: compact ? 8 : 12,
                paddingRight: compact ? 8 : 12,
                background: mode === m ? "#464441" : "transparent",
              }}
            >
              {m !== "Original" && m !== "Revised" && (narrow || review) ? (
                symbol(
                  m === "Side by Side"
                    ? "rectangle.split.2x1"
                    : m === "Swipe"
                      ? "arrow.left.and.right"
                      : "circle.lefthalf.filled",
                  15,
                  mode === m ? "#F5F5F4" : "#B4B3B2",
                )
              ) : (
                <text
                  style={{
                    ...shareText,
                    color: mode === m ? "#F5F5F4" : "#B4B3B2",
                  }}
                >
                  {m}
                </text>
              )}
            </button>
          ))}
        </div>
        <div
          style={{
            ...row,
            ...fill,
            justifyContent: "flex-end",
            gap: compact ? 6 : 12,
          }}
        >
          {area.width >= 345 && (
            <button
              label="Toggle zoom"
              id="fit"
              onClick={() => zoomIn(!zoom)}
              style={{ ...row, gap: 4, height: 28 }}
            >
              {area.width < 650 ? (
                symbol(
                  zoom ? "minus.magnifyingglass" : "plus.magnifyingglass",
                  16,
                )
              ) : (
                <text style={shareText}>
                  {(zoom ? "Zoom" : "Fit") + " (" + Math.round(w / 19.2) + "%)"}
                </text>
              )}
            </button>
          )}
          <button
            id="close-compare"
            label="Done"
            onClick={close}
            style={{
              ...row,
              width: 62,
              height: 28,
              borderRadius: 14,
              justifyContent: "center",
              background: "#2E2D2B",
            }}
          >
            <text style={shareText}>Done</text>
          </button>
        </div>
      </div>
      <canvas
        id="comparison-frames"
        label={mode}
        {...sizeEvents}
        style={{ ...fill, minHeight: 0 }}
        ops={ops}
        onPointerDown={(e) => {
          move(e);
        }}
        onPointerMove={move}
      />
    </div>
  );
}
// Each person has one colour, the same as on the review site.
function person(author: string) {
  if (author === "Dana") return { color: "#1187ED", ink: accent };
  if (author === "Rui") return { color: "#24B688", ink: t("colors.success") };
  return { color: "#DB5918", ink: accent };
}
// A faint tint behind a label. Fills here are solid, so the tint is its own
// layer, and it follows the theme's colour.
function Wash({ color, radius }: { color: typeof accent; radius: number }) {
  return (
    <div
      style={{
        position: "absolute",
        left: 0,
        right: 0,
        top: 0,
        bottom: 0,
        borderRadius: radius,
        background: color,
        opacity: 0.13,
      }}
    />
  );
}
function Avatar({ name, size }: { name: string; size: number }) {
  return (
    <div
      style={{
        ...row,
        justifyContent: "center",
        flexShrink: 0,
        width: size,
        height: size,
        borderRadius: size / 2,
        background: person(name).color,
      }}
    >
      <text
        style={{
          ...strong,
          fontSize: size / 2,
          lineHeight: size,
          color: "#FFFFFF",
        }}
      >
        {name[0]}
      </text>
    </div>
  );
}
// One message in a conversation.
function Entry({
  name,
  text: said,
  at,
}: {
  key?: string | number;
  name: string;
  text: string;
  at?: string;
}) {
  return (
    <div style={{ ...row, alignItems: "start", gap: 8, flexShrink: 0 }}>
      <Avatar name={name} size={18} />
      <div style={{ ...column, ...fill, gap: 1 }}>
        <div style={{ ...row, gap: 6 }}>
          <text style={{ ...strong, fontSize: 12 }}>{name}</text>
          {at && <text style={meta}>{at}</text>}
        </div>
        <text style={text}>{said}</text>
      </div>
    </div>
  );
}
// The quiet buttons along the bottom of a comment card.
function Act({
  id,
  label,
  title,
  symbol: name,
  click,
  tone = "plain",
  open = false,
  disabled = false,
}: {
  id: string;
  label?: string;
  title?: string;
  symbol?: string;
  click: () => void;
  tone?: "plain" | "good";
  open?: boolean;
  disabled?: boolean;
}) {
  const good = tone === "good",
    color = good ? t("colors.success") : t("colors.secondary");
  return (
    <button
      id={id}
      label={title ?? label}
      title={title ?? label}
      tabIndex={0}
      disabled={disabled}
      onClick={click}
      metadata={{
        hoverGroup: true,
        hoverStyle: { background: t("colors.hover") },
      }}
      style={{
        ...row,
        position: "relative",
        justifyContent: "center",
        flexShrink: 0,
        gap: 5,
        height: 28,
        paddingLeft: 8,
        paddingRight: 8,
        borderRadius: 7,
        background: open ? t("colors.hover") : "transparent",
        opacity: disabled ? 0.45 : 1,
      }}
    >
      {good && <Wash color={color} radius={7} />}
      {name && (
        <div
          metadata={{ symbol: name }}
          style={{ width: 14, height: 14, symbolSize: 12, color }}
        />
      )}
      {label && (
        <text style={{ ...meta, fontSize: 12, color, whiteSpace: "nowrap" }}>
          {label}
        </text>
      )}
    </button>
  );
}
const keyNames = {
  title: "Title",
  kicker: "Text above title",
  position: "Position",
  size: "Size",
};
// The host animates the height and respects Reduce Motion. Keep the content
// mounted through the closing spring, then remove its keyboard targets.
function LayerDetails({
  open,
  height,
  children,
}: {
  open: boolean;
  height: number;
  children: ComponentChildren;
}) {
  const [visible, setVisible] = useState(open);
  useLayoutEffect(() => {
    if (open) {
      setVisible(true);
      return;
    }
    if (!visible) return;
    const timer = setTimeout(() => setVisible(false), 220);
    return () => clearTimeout(timer);
  }, [open, visible]);
  return (
    <div
      metadata={{ pmKit: { disclosure: { open, height } } }}
      style={{ ...column, flexShrink: 0, overflow: "hidden" }}
    >
      {(open || visible) && (
        <div style={{ ...column, flexShrink: 0, gap: 12, paddingTop: 12 }}>
          {children}
        </div>
      )}
    </div>
  );
}

function Button({
  id,
  label,
  click,
  kind = "plain",
  disabled = false,
}: {
  key?: string;
  id: string;
  label: string;
  click: () => void;
  kind?: "plain" | "primary" | "subtle" | "accent" | "chip";
  disabled?: boolean;
}) {
  return (
    <button
      id={id}
      label={label}
      metadata={kind === "subtle" ? pillHover : undefined}
      disabled={disabled}
      onClick={click}
      style={{
        ...row,
        justifyContent: "center",
        flexShrink: 0,
        ...(id === "back" || id === "request"
          ? { flexGrow: 1, flexBasis: 0, minWidth: 0 }
          : {}),
        height: kind === "chip" ? 24 : 28,
        paddingLeft: kind === "plain" || kind === "accent" ? 0 : 10,
        paddingRight: kind === "plain" || kind === "accent" ? 0 : 10,
        borderRadius: 7,
        background:
          kind === "primary"
            ? t("colors.accent")
            : id === "back" || id === "request"
              ? "#393532"
              : kind === "subtle" || kind === "chip"
                ? surface
                : "transparent",
        opacity: disabled ? 0.45 : 1,
      }}
    >
      <text
        style={{
          ...meta,
          fontSize: 12,
          color:
            kind === "primary"
              ? "#FFFFFF"
              : kind === "plain"
                ? meta.color
                : kind === "chip" || kind === "accent"
                  ? accent
                  : text.color,
        }}
      >
        {label}
      </text>
    </button>
  );
}
function Field({
  id,
  value,
  update,
  placeholder,
  lines = false,
}: {
  id: string;
  value: string;
  update: (v: string) => void;
  placeholder: string;
  lines?: boolean;
}) {
  return (
    <PromptField
      multiline={lines}
      id={id}
      label={placeholder}
      value={value}
      metadata={{ placeholder, bare: id === "filter" || id === "branch-reply" }}
      tabIndex={0}
      onInput={(e) => update(String(e.value ?? ""))}
      onChange={(e) => update(String(e.value ?? ""))}
      style={{
        ...text,
        ...fill,
        minHeight: lines ? 52 : 28,
        height: lines ? 52 : 28,
        borderRadius: 7,
        padding: 7,
        background:
          id === "filter"
            ? "transparent"
            : id === "invite-name"
              ? "#1F1D1B"
              : lines
                ? t("colors.panel")
                : surface,
        ...(id === "invite-name"
          ? { borderColor: "#403C3A", borderWidth: 1, paddingLeft: 10 }
          : {}),
      }}
    />
  );
}
// Comments and revisions are one list. A revision is a comment that carries a
// change, or a branch someone submitted.
type Item = Note & { branch?: Branch; number?: number };
const filters = [
  ["open", "Open"],
  ["resolved", "Resolved"],
  ["denied", "Denied"],
  ["all", "All"],
  ["comments", "Comments"],
  ["revisions", "Revisions"],
] as const;
type Filter = (typeof filters)[number][0];
const itemStatus = (n: Item) => statusOf(n.branch ?? n);
const inFilter = (n: Item, f: Filter) =>
  f === "all" ||
  (f === "comments"
    ? !n.change
    : f === "revisions"
      ? !!n.change
      : itemStatus(n) === f);
type Props = {
  key?: string;
  env: BuiltinEnv;
  p: Project;
  initial: Note[];
  storageKey: string;
};
// A slot is its own native view. Keep the view mounted across edits so that
// a re-render of the Comments panel never resets text focus or scroll position.
function useSurface(
  env: BuiltinEnv,
  slot: SlotName,
  child: ReturnType<typeof Button> | null,
) {
  const content = useRef(child);
  const refresh = useRef<(() => void) | undefined>(undefined);
  content.current = child;
  const mounted = child !== null;
  useEffect(() => {
    if (!mounted || !env.slots) return;
    const remove = env.slots.contribute(slot, function Surface() {
      const [, redraw] = useState(0);
      refresh.current = () => redraw((n) => n + 1);
      return content.current;
    });
    return () => {
      refresh.current = undefined;
      remove();
    };
  }, [env, slot, mounted]);
  useEffect(() => {
    refresh.current?.();
  }, [child]);
}
function Review({ env, p, initial, storageKey }: Props) {
  const branchComposition = (b: Branch) => "aero-private-" + b.id;
  const inPrivate = p.composition.id.startsWith("aero-private-");
  const shared =
    p.project === sample && (p.composition.id === main || inPrivate);
  const { demo, online, send } = useDemo(env, shared);
  // The demo has one local background asset. Use its registered thumbnail
  // instead of putting a path or any image bytes into the panel tree.
  const [poster, setPoster] = useState("");
  useEffect(() => {
    if (!shared || !env.fs) return;
    const fs = env.fs;
    void fs
      .homeDir()
      .then((home) =>
        fs.listDir(
          home +
            "/Library/Application Support/Powermove Aero Studio/media-cache/media-thumbnails",
        ),
      )
      .then((dir) => {
        const files = dir.entries.filter((e) =>
          /^[0-9a-f]{32}\.png$/.test(e.name),
        );
        files.sort((a, b) => (b.modifiedMs ?? 0) - (a.modifiedMs ?? 0));
        if (files.length) setPoster("thumb/" + files[0].name.slice(0, -4));
      })
      .catch(() => {});
  }, [shared, env]);
  const [local, setNotes] = useState(initial),
    [filter, setFilter] = useState<Filter>("open"),
    [searching, setSearching] = useState(false),
    [filtering, setFiltering] = useState(false),
    // Too narrow for a card's preview and button names beside its values.
    [narrow, setNarrow] = useState(false),
    [search, searchFor] = useState(""),
    [error, warn] = useState("");
  // Only a canvas is told its size, so an empty one measures the panel.
  const widthEvents = {
    onResize: (e: { value?: unknown }) => {
      const width = (e.value as { width?: number } | undefined)?.width ?? 0;
      if (width > 0) setNarrow(width < 264);
    },
  };
  const measure = (
    <canvas
      id="panel-width"
      {...widthEvents}
      ops={[]}
      style={{ position: "absolute", left: 0, right: 0, top: 0, height: 1 }}
    />
  );
  const notes = inPrivate
    ? local
    : (demo?.notes ?? local).filter((n) => !n.branchId);
  const [tab, view] = useState<"Comments" | "History" | "Share">("Comments");
  const [draftCut, setCut] = useState<Cut>();

  const [tool, setTool] = useState("");
  const [shareAnchor, setShareAnchor] = useState(0);
  const [recipient, recipientName] = useState("");
  const [syncAnchor, showDetails] = useState<number | null>(null);
  const [section, setSection] = useState(0),
    [opened, setOpened] = useState<Record<string, boolean>>({});
  // The comment whose replies are open, and the reply typed for each one.
  const [thread, openThread] = useState<string>();
  const [unsent, setUnsent] = useState<Record<string, string>>({});
  const [queued, setQueued] = useState<Note[]>([]);
  const privateKey = storageKey + "-branch-comments";
  useEffect(() => {
    void env.storage?.get<Note[]>(privateKey).then((n) => {
      if (n) setQueued(n);
    });
  }, [env, privateKey]);
  async function saveQueued(n: Note[]) {
    await env.storage?.set(privateKey, n);
    setQueued(n);
  }
  function discuss(n: Note) {
    select(n.id);
    openThread(thread === n.id ? undefined : n.id);
    if (thread !== n.id)
      setTimeout(
        () => void env.platform?.("focus", "branch-reply").catch(() => {}),
        60,
      );
  }
  function postReply(n: Note, inComparison: boolean, typed?: string) {
    const text = (typed ?? unsent[n.id] ?? "").trim();
    if (!text) return;
    void perform(async () => {
      if (inComparison) await send({ type: "reply", id: n.id, text });
      else if (
        !(await save(
          notes.map((c) =>
            c.id === n.id ? { ...c, replies: [...(c.replies ?? []), text] } : c,
          ),
        ))
      )
        throw Error("Could not save your reply. Try again.");
      setUnsent((all) => ({ ...all, [n.id]: "" }));
    });
  }
  const [forkCut, setForkCut] = useState<Cut>();
  function startFrom(cut: Cut) {
    navigate("History");
    setForkCut(cut);
    expand("fork");
  }
  function resetInspector() {
    setSection(0);
    searchFor("");

    setOpened({});
    openThread(undefined);
  }

  const currentRoute = useRef((action: string) => {});

  const [expanded, expand] = useState("");
  const [choices, choose] = useState<Partial<Record<Key, boolean>>>({});
  const [pending, busy] = useState(false);
  const [message, writeMessage] = useState("");
  // No comment is chosen until the person picks one; rows light on hover.
  const [active, select] = useState<string>();
  // Moving between a branch and Main must never retarget an unsent comment.
  type Draft = {
    text: string;
    refs: Reference[];
    files: { path: string; size: number; name: string }[];
  };
  const scope =
    expanded.startsWith("compare-") || expanded.startsWith("edit-")
      ? expanded
      : "main";
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const empty: Draft = { text: "", refs: [], files: [] };
  const { text: draft, refs, files } = drafts[scope] ?? empty;
  const updateDraft = (changes: Partial<Draft>) =>
    setDrafts((previous) => ({
      ...previous,
      [scope]: { ...(previous[scope] ?? empty), ...changes },
    }));
  const attach = (files: Draft["files"]) => updateDraft({ files });
  const type = (text: string) => updateDraft({ text });
  const tag = (refs: Reference[]) => updateDraft({ refs });
  const reviews = demo?.branches.filter((b) => b.status === "In review") ?? [];
  const latestNotes = useRef(notes);

  // Agent asks for the open comments when its prompt ends in "@". Saying
  // "ready" lets it ask again if it asked before this panel had loaded.
  useEffect(() => {
    const stop = env.messages?.on("aero-review:mention", (data) => {
      const [project, composition, request] = Array.isArray(data) ? data : [];
      if (
        project !== p.project ||
        composition !== p.composition.id ||
        typeof request !== "string"
      )
        return;
      return env.workspace?.runCommand("extension.v4:agent:reviewItems", [
        p.project,
        request,
        latestNotes.current
          .filter((n) => !n.resolved)
          .map((n) =>
            agentReference(
              { kind: "comment", id: n.id },
              p,
              latestNotes.current,
            ),
          ),
      ]);
    });
    void env.messages?.send("aero-review:ready");
    return stop;
  }, [env, p.project, p.composition.id]);
  useEffect(() => {
    if (!shared) return;
    const remove = env.toolbar?.contribute({
      id: "aero-launch",
      zone: "leading",
      label: inPrivate ? "My edits" : "Main",
      badge: !inPrivate && reviews.length ? String(reviews.length) : undefined,
      icon: "point.3.connected.trianglepath.dotted",
      tooltip: inPrivate ? "Return to Main" : "History and sharing",
      onClick: () => currentRoute.current(inPrivate ? "main" : "toggle"),
    });
    const stop = env.commands?.register(
      { id: "versions", title: "Show version history" },
      () => currentRoute.current("toggle"),
    );
    const listen = env.events?.on("command", (payload) => {
      if (!payload || typeof payload !== "object" || Array.isArray(payload))
        return;
      if (
        [
          "dismissToolbarPopover",
          "cancel",
          "home",
          "projects",
          "store",
        ].includes(String(payload.name))
      )
        currentRoute.current("dismiss");
    });
    return () => {
      remove?.();
      stop?.();
      listen?.();
    };
  }, [shared, env, inPrivate, reviews.length]);
  const fps = p.composition.fps;
  const save = async (next: Note[]) => {
    try {
      if (shared && !inPrivate) {
        const added = next.find((n) => !notes.some((x) => x.id === n.id));
        const edited = next.find((n) => notes.find((x) => x.id === n.id) !== n);
        if (added) await send({ type: "comment", note: added });
        else if (edited) {
          const prior = notes.find((n) => n.id === edited.id)!;
          if (prior.resolved !== edited.resolved)
            await send({
              type: "resolve",
              id: edited.id,
              resolved: !!edited.resolved,
            });
          else
            await send({
              type: "reply",
              id: edited.id,
              text: edited.replies!.at(-1)!,
            });
        }
        warn("");
        return true;
      }
      if (!env.storage) throw Error("Storage unavailable");
      await env.storage.set(storageKey, next);
      setNotes(next);
      warn("");
      return true;
    } catch {
      warn("Could not save your changes. Try again.");
      return false;
    }
  };
  async function pickFiles() {
    if (!env.dialogs || !env.fs) throw Error("File picker unavailable.");
    const paths = await env.dialogs.openFiles({
      title: "Attach files",
      multiple: true,
      showHidden: false,
    });
    if (!paths?.length) return;
    const next = [...files];
    for (const path of paths) {
      if (next.some((f) => f.path === path)) continue;
      const stat = await env.fs.stat(path);
      if (!stat?.isFile) throw Error("Choose a file.");
      next.push({ path, size: stat.size, name: stat.name });
    }
    checkAttachments(next);
    attach(next);
  }
  // A comment's place, set when it is started: scrubbing on or opening a
  // branch afterwards never moves it.
  type Start = {
    id: string;
    project: string;
    composition: string;
    place: string;
    time: string;
    frame: number;
    scope: string;
    branchId?: string;
    author: string;
  };
  async function startComment(): Promise<Start> {
    const project = (await env.host.query("project")).value as Project;
    if (
      project.project !== p.project ||
      project.composition.id !== p.composition.id
    )
      throw Error("Reopen the original composition.");
    const frame = Math.round(project.time * fps);
    return {
      id: "local-" + Date.now(),
      project: p.project,
      composition: p.composition.id,
      place,
      time: timecode(Math.floor(frame / fps) * fps, fps),
      frame,
      scope,
      ...(inDiscussion && activeBranch ? { branchId: activeBranch.id } : {}),
      author: "You",
    };
  }
  async function postComment(
    message: string,
    from?: Start,
    tagged: Reference[] = refs,
  ) {
    let start = from ?? (await startComment());
    if (start.project !== p.project || start.composition !== p.composition.id)
      throw Error(
        `This comment was started on ${start.place}. Go back there to post it.`,
      );
    const attached = drafts[start.scope]?.files ?? [];
    if (!message.trim() && !tagged.length && !attached.length) return;
    // A retry after a slow answer finds the comment already there.
    const before = [...(demo?.notes ?? []), ...local].find(
      (n) => n.id === start.id,
    );
    if (before) start = { ...start, id: "local-" + Date.now() };
    const selection = (await env.host.query("selection")).value as {
      primary?: string;
    };
    const layer =
      tagged.find((r) => r.kind === "layer")?.id ??
      p.layers.find((l) => l.id === selection?.primary)?.id;
    const tags = tagged.map((r) => {
      const label = referenceLabel(r, p, visibleNotes);
      if (!label) throw Error("Remove unavailable tags to post this comment.");
      return "@" + label;
    });
    const text =
      [...tags, message.trim()].filter(Boolean).join(" ") ||
      "See attached files.";
    if (before?.text === text) return;
    const note: Note = {
      id: start.id,
      ...(start.branchId ? { branchId: start.branchId } : {}),
      frame: start.frame,
      ...(layer ? { layer } : {}),
      author: start.author,
      source: "In app",
      text,
    };
    if (shared && !inPrivate) {
      const uploads = [];
      for (const file of attached) {
        if (!env.fs) throw Error("File unavailable.");
        const data = await env.fs.readBytes(file.path, {
          maxBytes: attachmentLimit,
        });
        uploads.push({ name: file.name, data });
      }
      await send({ type: "comment", note }, uploads);
    } else {
      // Private comments only reference the selected local files.
      if (attached.length)
        note.files = attached.map((f) => ({ id: f.path, name: f.name }));
      if (!(await save([note, ...notes])))
        throw Error("Could not save your comment. Try again.");
    }
    select(note.id);
    setFilter("open");
    searchFor("");
    const used = start.scope;
    setDrafts((previous) => ({ ...previous, [used]: empty }));
  }
  async function jump(n: Note) {
    select(n.id);
    try {
      await env.host.command("panel.timeline", {
        type: "seek",
        time: n.frame / fps,
      });

      warn("");
    } catch {
      warn("Could not jump to this frame.");
    }
  }
  async function capture() {
    if (files.length >= 6) throw Error("Remove an attachment first.");
    const file = await env.platform("ext.workspace.pickCommentRegion");
    if (!file) return;
    const next = [...files, file];
    checkAttachments(next);
    attach(next);
  }
  async function transfer(ref: Reference, threads = notes) {
    try {
      const value = agentReference(ref, p, threads);
      if (!value) return;
      if (!env.workspace) throw Error("Agent unavailable");
      warn("");
      await env.workspace.openPanel("agent");
      await env.workspace.runCommand("extension.v4:agent:reviewDraft", [
        { project: p.project, reference: value },
      ]);
    } catch (e) {
      warn(String(e));
    }
  }
  async function perform(task: () => Promise<unknown>) {
    if (pending) return;
    busy(true);
    warn("");
    try {
      await task();
    } catch (e) {
      warn(String(e).replace(/^Error: /, ""));
    } finally {
      busy(false);
    }
  }
  const run = (a: Action) =>
    perform(async () => {
      await send(a);
      if (a.type === "edit" || a.type === "suggest" || a.type === "request")
        navigate("Comments");
      expand("");
      writeMessage("");
    });
  const web = (path: string) =>
    void perform(async () => {
      if (!(await env.shell?.openUrl(baseURL + path)))
        throw Error("Could not open the preview.");
    });
  const btn = (
    id: string,
    label: string,
    click: () => unknown,
    kind: "plain" | "subtle" | "accent" | "primary" = "subtle",
    disabled = false,
  ) => (
    <Button
      key={id}
      id={id}
      label={label}
      kind={kind}
      disabled={disabled || pending}
      click={() => void click()}
    />
  );
  const line = { ...row, gap: 8, flexWrap: "wrap" };
  const heading = (label: string) => (
    <text style={{ ...strong, fontSize: 15, lineHeight: 22 }}>{label}</text>
  );
  const field = (placeholder: string) => (
    <Field
      id="details"
      placeholder={placeholder}
      value={message}
      update={writeMessage}
    />
  );
  // Change Main, then record it. The Mac's own unsaved edits are kept as a
  // version first, and a failed save puts Main back.
  async function applyCut(
    patch: Partial<Cut>,
    record: (before: Cut) => Action,
  ) {
    const previous = await localCut(env, main, patch);
    try {
      return await send({ ...record(previous), backup: previous } as Action);
    } catch (e) {
      await localCut(env, main, previous);
      throw e;
    }
  }
  function applyVersion(a: Action, cut: Cut) {
    void perform(async () => {
      await applyCut(cut, () => a);
      expand("");
      choose({});
      navigate("Comments");
    });
  }
  function still(cut: Cut, height: number) {
    if (!poster) return null;
    return (
      <div
        style={{
          ...column,
          position: "relative",
          height,
          flexGrow: height === 83 ? 1 : 0,
          flexShrink: 0,
          borderRadius: 10,
          overflow: "hidden",
          background: surface,
        }}
      >
        <img
          resource={poster}
          alt="Launch Film"
          style={{ position: "absolute", inset: "fill", borderRadius: 10 }}
        />
        <div
          style={{
            ...column,
            alignItems: "center",
            position: "absolute",
            left: 0,
            right: 0,
            top: Math.max(2, (height * cut.position) / 1080 - height * 0.07),
          }}
        >
          {height > 100 && (
            <text
              style={{
                ...strong,
                position: "absolute",
                top: -height * 0.08,
                fontSize: Math.max(5, height * 0.04),
                lineHeight: height * 0.07,
                color: "#FFCE9D",
              }}
            >
              {cut.kicker}
            </text>
          )}
          <text
            style={{
              ...strong,
              fontSize: Math.max(4, (cut.size * height) / 1100),
              color: "#FFF5EA",
              lineHeight: Math.max(5, height * 0.13),
            }}
          >
            {cut.title}
          </text>
        </div>
      </div>
    );
  }
  function navigate(next: typeof tab) {
    view(next);

    resetInspector();
    expand("");
    choose({});
    writeMessage("");
    warn("");
  }
  // A native NSPopover owns the transient UI. The project and its edits
  // stay here so the native and web clients share one revision history.
  const activePrivate = demo?.branches.find(
    (b) => branchComposition(b) === p.composition.id && b.status !== "Merged",
  );
  const switchComposition = (id: string) =>
    env.workspace?.runCommand("openProjectComposition", [sample, id]);
  async function openPrivate(branch: Branch) {
    const id = branchComposition(branch);
    await localCut(env, id, branch.cut, branch.name);
    navigate("Comments");
    await switchComposition(id);
    await env.workspace?.openPanel("inspector");
  }
  async function inspectPrivate(branch: Branch) {
    const cut = await localCut(env, p.composition.id);
    setCut(cut);
    resetInspector();

    view("History");
    expand("edit-" + branch.id);
  }
  const comparing = demo?.branches.find(
    (b) => expanded === "compare-" + b.id && b.submitted,
  );
  const reviewedNote = demo?.notes.find(
    (n) => expanded === "note-" + n.id && n.change,
  );
  const editing = demo?.branches.find(
    (b) => expanded === "edit-" + b.id && b.status !== "Merged",
  );
  const version = demo?.history.find((v) => expanded === "diff-" + v.id);
  const previewBranch = demo?.branches.find(
    (b) => expanded === "preview-" + b.id,
  );
  const sync = demo?.projectSync;
  const latest = demo?.history[0];
  const onMac = demo?.history.find((v) => !v.remote) ?? latest;
  const remote = demo?.history.filter((v) => v.remote) ?? [];
  const review = (b: Branch) => {
    navigate("History");
    expand("compare-" + b.id);
  };
  const reviewing = !!(comparing || reviewedNote);
  const inspecting = reviewing || !!(editing || version || previewBranch);
  useEffect(() => {
    if (!inspecting || !env.panelHeader) return;
    void env.workspace?.openPanel("aero-review");
    return env.panelHeader.modify("viewer", { hidden: true });
  }, [env, inspecting]);
  const popoverOpen = shared && tab !== "Comments" && !inspecting;

  currentRoute.current = (action) => {
    if (action === "submit" && activePrivate)
      void perform(() => inspectPrivate(activePrivate));
    else if (action === "main") void switchComposition(main);
    else if (action === "comments") {
      if (inDiscussion || reviewing) navigate("Comments");
      else if (inspecting && activeBranch)
        setSection(tabOptions.indexOf("Comments"));
      else if (inspecting) navigate("Comments");
      else {
        if (popoverOpen) navigate("Comments");
        void env.workspace?.togglePanel("aero-review");
      }
    } else if (action === "toggle")
      navigate(popoverOpen ? "Comments" : "History");
    else if (popoverOpen) navigate("Comments");
  };
  useEffect(() => {
    if (!shared || !env.toolbar) return;
    if (activePrivate)
      return env.toolbar.contribute({
        id: "aero-submit",
        zone: "trailing",
        label: "Submit branch…",
        icon: "square.and.arrow.up",
        tooltip: "Check your changes before submitting",
        onClick: () => currentRoute.current("submit"),
      });
  }, [env, shared, activePrivate?.id]);
  // Comments is a glass button on the right. Its dot marks comments from
  // others that arrived since Comments was last opened.
  const readKey = storageKey + "-read";
  const [read, setRead] = useState<string[] | null>(null);
  useEffect(() => {
    void env.storage
      ?.get<string[]>(readKey)
      .then((ids) => setRead(ids ?? []))
      .catch(() => setRead([]));
  }, [env, readKey]);
  const unread =
    read !== null &&
    notes.some(
      (n) => !n.resolved && n.author !== "You" && !read.includes(n.id),
    );
  const markRead = useRef(() => {});
  markRead.current = () => {
    if (!unread) return;
    const ids = notes.map((n) => n.id);
    setRead(ids);
    void env.storage?.set(readKey, ids);
  };
  useEffect(
    () =>
      env.toolbar?.contribute({
        id: "aero-comments",
        icon: "bubble.left",
        zone: "trailing",
        group: "aero-comments",
        badge: unread ? "new" : undefined,
        tooltip: unread ? "Comments · New comments" : "Comments",
        onClick: () => {
          markRead.current();
          currentRoute.current("comments");
        },
      }),
    [env, unread],
  );
  function handleVersions(value: unknown) {
    if (typeof value !== "string" || !demo || !latest) return;
    const [action, id, arg] = JSON.parse(value) as string[];
    const branch = demo.branches.find((b) => b.id === id);
    const item = demo.history.find((v) => v.id === id);
    switch (action) {
      case "dismiss":
        navigate("Comments");
        break;
      case "tab":
        navigate(id === "Share" ? "Share" : "History");
        break;
      case "branch":
        if (branch?.status === "In review") review(branch);
        else if (branch) void perform(() => openPrivate(branch));
        break;
      case "compareBranch":
        if (branch?.status === "In review") review(branch);
        else if (branch) expand("preview-" + id);
        break;
      case "compare":
        if (item) expand("diff-" + id);
        break;
      case "restore":
        if (item) applyVersion({ type: "restore", id }, item.cut);
        break;
      case "sync":
        applyVersion({ type: "sync" }, latest.cut);
        break;
      case "invite":
        if (arg === "Remove" || roles.includes(arg as Role))
          void run({ type: "invite", name: id, role: arg as Role | "Remove" });
        break;
      case "access":
        if (id === "Restricted" || roles.includes(id as Role))
          void run({ type: "access", role: id as Role | "Restricted" });
        break;
      case "page":
        void run({ type: "publish", page: JSON.parse(id) as Page });
        break;
      case "open":
        web("/launch-film");
        break;
      case "copy":
        void perform(async () => {
          if (!env.clipboard) throw Error("Clipboard unavailable.");
          await env.clipboard.writeText(baseURL + "/launch-film");
          await env.workspace?.notify("Local preview link copied.");
        });
        break;
      case "save":
        void perform(async () => {
          const cut = await localCut(env, main);
          await send({ type: "save", name: arg, author: "You · Mac", cut });
        });
        break;
      case "create":
        void perform(async () => {
          const cut =
            item?.cut ??
            (expanded === "fork" ? forkCut : undefined) ??
            (await localCut(env, main));
          const uid = "b" + Date.now();
          const next = await send({ type: "branch", id: uid, name: arg, cut });
          await openPrivate(next.branches.find((b) => b.id === uid)!);
        });
        break;
    }
  }
  const auxiliary =
    demo && online ? (
      <button
        id="versions"
        label="History and sharing"
        onClick={(e) => handleVersions(e.value)}
        metadata={{
          versionsPopover: JSON.stringify({
            history: demo.history.map(({ id, name, author, remote }) => ({
              id,
              name: name.replace(/^Headline in /, "Title in "),
              author,
              remote,
            })),
            branches: demo.branches.map(
              ({ id, name, status, submitted, base }) => ({
                id,
                name,
                status,
                comment: demo.notes.find(
                  (n) => n.branchId === id && !n.resolved,
                )?.text,
                changes: submitted
                  ? Number(
                      submitted.size !== base.size ||
                        submitted.position !== base.position ||
                        submitted.title !== base.title,
                    ) +
                    Number(
                      submitted.kicker !== base.kicker ||
                        submitted.position !== base.position,
                    )
                  : 0,
              }),
            ),
            people: demo.people,
            access: demo.access,
            page: demo.page,
            tab,
            pending,
            error,
            fork: expanded === "fork",
          }),
        }}
      >
        <text style={shareText}>History and sharing</text>
      </button>
    ) : (
      <text style={meta}>Connecting to the local Aero preview…</text>
    );
  const proposal: Change | undefined =
    reviewedNote?.change ??
    (comparing && latest ? branchChange(comparing, latest.cut) : undefined);
  const settled = reviewedNote?.applied ?? comparing?.applied;
  const base = editing
    ? (editing.submitted ?? latest?.cut)
    : proposal && latest
      ? { ...latest.cut, ...(settled ?? proposal.from) }
      : onMac?.cut;
  const other =
    version?.cut ??
    previewBranch?.cut ??
    (editing
      ? draftCut
      : proposal && base
        ? { ...base, ...proposal.to }
        : undefined);
  const activeBranch = editing ?? comparing;
  const otherLabel =
    version?.name ??
    previewBranch?.name ??
    activeBranch?.name ??
    (proposal ? overview(proposal)[0]!.title : "Edit");
  const changed = props.filter((k) => base && other && base[k] !== other[k]);
  const conflictsHere =
    comparing?.status === "In review" && latest
      ? conflicts(comparing, latest.cut)
      : [];
  const privateNotes = editing
    ? [
        ...queued.filter((n) => n.branchId === editing.id),
        ...local.filter((n) => !n.resolved),
      ]
    : [];
  const discussion =
    activeBranch && demo
      ? demo.notes.filter((n) => n.branchId === activeBranch.id && !n.resolved)
      : [];
  const detailsFor = (k: Key) => {
    if (!base || !other) return "";
    if (k === "position")
      return (
        "Moved " +
        (other.position < base.position ? "up " : "down ") +
        Math.abs(other.position - base.position) +
        " px"
      );
    if (k === "size") return base.size + " → " + other.size + " pt";
    return "Text changed";
  };
  const changes: { id: string; name: string; keys: Key[] }[] = [
    { id: "title", name: "Title", keys: changed.filter((k) => k !== "kicker") },
    {
      id: "subtitle",
      name: "Text above title",
      keys: changed.filter((k) => k === "kicker" || k === "position"),
    },
  ].filter((c) => c.keys.length);
  const mark = "#F59E0A";
  const sectionText = { ...shareMuted, color: "#B4B3B2" };
  const tabOptions = editing
    ? ["Submit branch", "Comments"]
    : ["Changes", "Properties"];
  const inDiscussion = !!activeBranch && tabOptions[section] === "Comments";
  const visibleNotes = activeBranch
    ? [
        ...privateNotes,
        ...(demo?.notes.filter((n) => n.branchId === activeBranch?.id) ?? []),
      ]
    : notes;
  latestNotes.current = visibleNotes;
  const query = mentionQuery(draft);
  const choosing = query !== undefined;
  // While the Agent's prompt is on screen it is the one box, for comments and
  // requests alike. Without it, Comments shows its own.
  const place = activeBranch?.name ?? (inPrivate ? "My edits" : "Main");
  const people = [
    ...new Set(
      [
        ...(demo?.people.map((x) => x.name) ?? []),
        ...visibleNotes.map((n) => n.author),
      ]
        .map((name) => name.split(" ")[0]!)
        .filter((name) => name && name !== "You" && name !== "Owner"),
    ),
  ];
  const target = JSON.stringify({
    project: p.project,
    composition: p.composition.id,
    place,
    people,
    files: files.map(({ name, path }) => ({ name, path })),
  });
  const box = useRef({
    target,
    start: startComment,
    post: postComment,
    file: async (_action: string, _path: string) => {},
  });
  box.current = {
    target,
    start: startComment,
    post: postComment,
    file: async (action, path) => {
      if (action === "remove") attach(files.filter((f) => f.path !== path));
      else await (action === "capture" ? capture() : pickFiles());
    },
  };
  const [agentBox, setAgentBox] = useState(false);
  const wanted = useRef(0);
  useEffect(() => {
    if (agentBox)
      void env.messages?.send("aero-review:target", JSON.parse(target));
  }, [env, agentBox, target]);
  useEffect(() => {
    const m = env.messages;
    if (!m) return;
    const failed = (e: unknown) => warn(String(e).replace(/^Error: /, ""));
    const stops = [
      m.on("agent:comment-box", (project) => {
        if (project !== p.project) return;
        setAgentBox(true);
        void m.send("aero-review:target", JSON.parse(box.current.target));
        if (Date.now() - wanted.current < 8000) {
          wanted.current = 0;
          void m.send("aero-review:compose", p.project);
        }
      }),
      m.on("agent:comment-start", (project) => {
        if (project === p.project)
          void box.current
            .start()
            .then((start) => m.send("aero-review:started", start))
            .catch(failed);
      }),
      m.on("agent:comment-file", (data) => {
        const d = data as { project: string; action: string; path: string };
        if (d?.project === p.project)
          void box.current.file(d.action, d.path).catch(failed);
      }),
      m.on("agent:comment", (data) => {
        const d = data as {
          key: string;
          project: string;
          text: string;
          refs: Reference[];
          start: Start | null;
        };
        if (d?.project !== p.project) return;
        void box.current
          .post(d.text, d.start ?? undefined, d.refs)
          .then(async () => {
            await m.send("aero-review:posted", { key: d.key });
            // Show where it went, even if Comments was closed.
            await env.workspace?.openPanel("aero-review");
          })
          .catch((e) =>
            m.send("aero-review:posted", {
              key: d.key,
              error: String(e).replace(/^Error: /, ""),
            }),
          );
      }),
    ];
    return () => {
      stops.forEach((stop) => stop());
      void m.send("aero-review:target", null);
    };
  }, [env, p.project, p.composition.id]);
  // Which panels are on screen decides whose box shows.
  const [agentShown, setAgentShown] = useState(false);
  useEffect(() => {
    const look = () =>
      void env.workspace
        ?.getLayout?.()
        .then((l) => setAgentShown(l.shownPanels.includes("agent")))
        .catch(() => setAgentShown(false));
    look();
    const stop = env.events?.on("layout", look);
    return () => stop?.();
  }, [env, agentBox]);
  const boxInAgent = agentBox && agentShown;
  // Both panels load at once when the app opens, so the Agent can miss the
  // first hello. Say it again until it answers.
  useEffect(() => {
    if (agentBox || !env.messages) return;
    const m = env.messages;
    let left = 30;
    const again = setInterval(() => {
      if (left-- > 0) void m.send("aero-review:ready").catch(() => {});
      else clearInterval(again);
    }, 500);
    return () => clearInterval(again);
  }, [env, agentShown, agentBox]);
  useEffect(
    () =>
      env.commands?.register(
        { id: "comment", title: "Add a comment at the playhead", key: "c" },
        async () => {
          // A closed Agent hears this only once it has loaded.
          wanted.current = Date.now();
          await env.workspace?.openPanel("agent");
          await env.messages?.send("aero-review:compose", p.project);
        },
      ),
    [env, p.project],
  );
  const canPost =
    !pending &&
    !choosing &&
    (files.length > 0 || refs.length > 0 || draft.trim().length > 0);
  const results: Reference[] = [
    ...p.layers.map((l) => ({ kind: "layer" as const, id: l.id })),
    ...visibleNotes.map((n) => ({ kind: "comment" as const, id: n.id })),
  ].filter(
    (r) =>
      !refs.some((t) => matches(t, r)) &&
      [
        referenceLabel(r, p, visibleNotes),
        r.kind === "comment"
          ? visibleNotes.find((n) => n.id === r.id)?.text
          : "",
      ]
        .join(" ")
        .toLowerCase()
        .includes(query?.toLowerCase() ?? ""),
  );
  function toggle(r: Reference) {
    tag(
      refs.some((a) => matches(a, r))
        ? refs.filter((a) => !matches(a, r))
        : [...refs, r],
    );
    if (query !== undefined) type(draft.slice(0, -query.length - 1));

    warn("");
  }
  const submitted =
    (!inPrivate && demo?.branches.filter((b) => b.submitted)) || [];
  // Oldest first, so a revision keeps its number as more arrive.
  const numbered = [
    ...notes.filter((n) => n.change).reverse(),
    ...submitted.slice().reverse(),
  ];
  const numberOf = (n: Note | Branch) => numbered.indexOf(n) + 1;
  const branchItem = (b: Branch): Item => ({
    id: "branch:" + b.id,
    branch: b,
    author: "You",
    source: "In app",
    frame: 0,
    text: b.name,
    change: branchChange(b, latest!.cut),
    number: numberOf(b),
  });
  const items: Item[] =
    activeBranch && !reviewing
      ? visibleNotes
      : [
          ...submitted.map(branchItem),
          ...notes.map((n) => (n.change ? { ...n, number: numberOf(n) } : n)),
        ];
  const filtered = items.filter(
    (n) =>
      inFilter(n, filter) &&
      [n.author, n.text, ...(n.replies ?? []), timecode(n.frame, fps)]
        .join(" ")
        .toLowerCase()
        .includes(search.toLowerCase()),
  );
  const reviewed = items.find(
    (n) =>
      (reviewedNote && n.id === reviewedNote.id) ||
      (comparing && n.branch?.id === comparing.id),
  );
  // Previous and next stay in the filter the review was opened from.
  const queue = items.filter(
    (n) => n.change && (n === reviewed || inFilter(n, filter)),
  );
  const step = (n: Item | undefined, by: number) =>
    queue[queue.findIndex((x) => x.id === n?.id) + by];
  function openRevision(n: Item) {
    navigate("Comments");
    expand(n.branch ? "compare-" + n.branch.id : "note-" + n.id);
    select(n.id);
    void jump(n);
  }
  const [toast, setToast] = useState<{ text: string; undo?: () => void }>();
  useEffect(() => {
    if (!toast) return;
    const timer = setTimeout(() => setToast(undefined), 6000);
    return () => clearTimeout(timer);
  }, [toast]);
  // Resolving a revision makes its change in Main; denying leaves Main alone.
  // Reopening a resolved one puts Main back.
  function decide(n: Item, status: Status) {
    const was = itemStatus(n);
    if (
      n.branch &&
      status === "resolved" &&
      conflicts(n.branch, latest!.cut).some((k) => choices[k] === undefined)
    ) {
      if (reviewed?.id !== n.id) openRevision(n);
      setToast({ text: "Both versions changed this. Choose one first." });
      return;
    }
    const following =
      reviewed && status !== "open" && filter === "open"
        ? (step(n, 1) ?? step(n, -1))
        : undefined;
    void perform(async () => {
      const record = {
        type: "decide" as const,
        id: n.branch?.id ?? n.id,
        branch: !!n.branch,
        status,
      };
      if (!shared || inPrivate) {
        const saved = await save(
          notes.map((c) =>
            c.id === n.id
              ? {
                  ...c,
                  resolved: status !== "open",
                  denied: status === "denied",
                }
              : c,
          ),
        );
        if (!saved) return;
      } else if (n.branch && status === "resolved") {
        const next = combined(n.branch, latest!.cut, choices);
        const patch = Object.fromEntries(
          props
            .filter((k) => next[k] !== latest!.cut[k])
            .map((k) => [k, next[k]]),
        );
        await applyCut(patch, () => ({
          type: "merge",
          id: n.branch!.id,
          choices,
        }));
      } else if (n.change && (status === "resolved" || was === "resolved")) {
        const patch =
          status === "resolved"
            ? n.change.to
            : (n.applied ?? n.branch?.applied ?? n.change.from);
        await applyCut(patch, (before) => ({
          ...record,
          cut: { ...before, ...patch },
        }));
      } else await send(record);
      setToast({
        text:
          (n.change ? overview(n.change)[0]!.title : "Comment") +
          " · " +
          (status === "open"
            ? "Reopened"
            : status === "denied"
              ? "Denied"
              : "Resolved"),
        undo: status === "open" ? undefined : () => undo.current(n.id),
      });
      if (following) openRevision(following);
      else if (reviewed && status !== "open") navigate("Comments");
    });
  }
  // Undo reads the item as it is now, after the decision was saved.
  const undo = useRef((_id: string) => {});
  undo.current = (id) => {
    setToast(undefined);
    const n = items.find((x) => x.id === id);
    if (n) decide(n, "open");
  };
  const origin = editing?.submitted ? "Last submitted" : "Main";
  function primary(
    id: string,
    label: string,
    click: () => void,
    disabled = false,
  ) {
    return (
      <button
        id={id}
        label={label}
        disabled={pending || disabled}
        onClick={click}
        style={{
          ...row,
          justifyContent: "center",
          flexGrow: 1,
          height: 30,
          borderRadius: 7,
          background: "#FA6310",
          opacity: pending || disabled ? 0.45 : 1,
        }}
      >
        <text style={{ ...shareText, fontWeight: 500, color: "#FFFFFF" }}>
          {label}
        </text>
      </button>
    );
  }
  function writeReply(id: string, text: string) {
    setUnsent((all) => ({ ...all, [id]: text }));
  }
  // Files sit in a recessed tile, as a proposed change does on the site.
  function attachment(
    id: string,
    icon: string,
    label: string,
    click: () => void,
    key = id,
  ) {
    return (
      <button
        key={key}
        id={id}
        label={label}
        metadata={{ userGestureOnly: true }}
        onClick={click}
        style={{
          ...row,
          gap: 8,
          height: 30,
          paddingLeft: 10,
          paddingRight: 10,
          borderRadius: t("metrics.inner_radius"),
          background: t("colors.panel"),
        }}
      >
        <div
          metadata={{ symbol: icon }}
          style={{
            width: 14,
            height: 14,
            symbolSize: 12,
            color: t("colors.secondary"),
          }}
        />
        <text
          style={{
            ...meta,
            ...fill,
            fontSize: 12,
            color: t("colors.text"),
            whiteSpace: "nowrap",
            textOverflow: "ellipsis",
          }}
        >
          {label}
        </text>
      </button>
    );
  }
  function values(d: ReturnType<typeof overview>[number], more = 0) {
    const quiet = {
      ...meta,
      flexShrink: 0,
      fontSize: 12,
      whiteSpace: "nowrap",
    };
    // A title can be longer than the card, so either value may shorten.
    const value = {
      ...quiet,
      flexShrink: 1,
      minWidth: 0,
      overflow: "hidden",
      textOverflow: "ellipsis",
    };
    return (
      <div style={{ ...row, gap: 6, minWidth: 0 }}>
        <text style={value}>{d.from}</text>
        <text style={{ ...quiet, color: t("colors.faint") }}>→</text>
        <text style={{ ...value, color: accent }}>{d.to}</text>
        {more > 0 && <text style={quiet}>{"+" + more}</text>}
      </div>
    );
  }
  // Every card, and the open review, is decided the same way.
  function decisions(n: Item) {
    const closed = itemStatus(n) !== "open";
    if (closed)
      return (
        <Act
          id={"reopen-" + n.id}
          label="Reopen"
          title={
            n.change && itemStatus(n) === "resolved"
              ? "Reopen and put Main back"
              : "Reopen"
          }
          disabled={pending}
          click={() => decide(n, "open")}
        />
      );
    return (
      <>
        {n.change && (
          <Act
            id={"deny-" + n.id}
            label="Deny"
            title="Deny this change"
            disabled={pending}
            click={() => decide(n, "denied")}
          />
        )}
        <Act
          id={"resolve-" + n.id}
          label="Resolve"
          title={n.change ? "Make this change in Main" : "Resolve"}
          tone="good"
          disabled={pending}
          click={() => decide(n, "resolved")}
        />
      </>
    );
  }
  function replyBox(
    id: string,
    placeholder: string,
    post: (text: string) => void,
  ) {
    const typed = unsent[id] ?? "",
      ready = !!typed.trim() && !pending;
    return (
      <div
        style={{
          ...row,
          flexShrink: 0,
          gap: 6,
          padding: 4,
          borderRadius: t("metrics.inner_radius"),
          background: reviewing ? surface : t("colors.panel"),
        }}
      >
        <PromptField
          key={id}
          id="branch-reply"
          label={placeholder}
          multiline
          metadata={{ placeholder, submitOnReturn: true, bare: true }}
          disabled={pending}
          value={typed}
          tabIndex={0}
          onInput={(e) => writeReply(id, String(e.value ?? ""))}
          onChange={(e) => writeReply(id, String(e.value ?? ""))}
          onKeyDown={(e) => {
            e.stopPropagation();
            if (e.key === "Escape") {
              if (reviewing) navigate("Comments");
              else openThread(undefined);
            }
            if (e.key === "Enter" && !e.shiftKey && !e.composing && !e.repeat)
              post(typeof e.value === "string" ? e.value : typed);
          }}
          style={{
            ...text,
            ...fill,
            background: reviewing ? surface : t("colors.panel"),
          }}
        />
        <button
          id="post-reply"
          label="Post reply"
          title="Post reply"
          tabIndex={0}
          disabled={!ready}
          onClick={() => post(typed)}
          metadata={{ symbol: "composer.send" }}
          style={{
            ...row,
            justifyContent: "center",
            flexShrink: 0,
            width: 26,
            height: 26,
            borderRadius: 13,
            symbolSize: 13,
            background: ready ? t("colors.accent") : t("colors.hover"),
            color: ready ? "#FFFFFF" : t("colors.muted"),
          }}
        />
      </div>
    );
  }
  function commentCard(n: Item, inComparison = false) {
    const ref: Reference = { kind: "comment", id: n.id },
      selected = active === n.id,
      who = person(n.author),
      replies = n.replies ?? [],
      status = itemStatus(n),
      change = n.change && overview(n.change),
      // A branch's discussion is in its review, not in the card.
      count = n.branch
        ? (demo?.notes.filter((c) => c.branchId === n.branch!.id).length ?? 0)
        : replies.length,
      open = !n.branch && thread === n.id;
    const isPrivate = inComparison && privateNotes.includes(n);
    return (
      <div
        key={n.id}
        id={"card-" + n.id}
        metadata={
          selected
            ? undefined
            : {
                hoverGroup: true,
                hoverStyle: { background: t("colors.hover") },
              }
        }
        style={{
          ...column,
          flexShrink: 0,
          padding: panelInset,
          paddingBottom: 8,
          borderRadius: t("metrics.composer_radius"),
          background: selected ? t("colors.selected_fill") : surface,
        }}
      >
        <div style={{ ...row, gap: 7, minHeight: 20 }}>
          <Avatar name={n.author} size={20} />
          <text style={{ ...strong, whiteSpace: "nowrap" }}>{n.author}</text>
          <button
            id={"jump-" + n.id}
            label={"Go to " + timecode(n.frame, fps)}
            onClick={() => jump(n)}
            style={{
              ...row,
              flexShrink: 0,
              height: 19,
              paddingLeft: 6,
              paddingRight: 6,
              borderRadius: 6,
              position: "relative",
            }}
          >
            <Wash color={who.ink} radius={6} />
            <text style={{ ...meta, color: who.ink }}>
              {timecode(n.frame, fps)}
            </text>
          </button>
          <text
            style={{
              ...meta,
              ...fill,
              whiteSpace: "nowrap",
              textOverflow: "ellipsis",
            }}
          >
            {n.number && !(narrow && status !== "open")
              ? "Revision " + String(n.number).padStart(2, "0")
              : isPrivate
                ? "Private"
                : inComparison
                  ? n.source
                  : ""}
          </text>
          {status !== "open" && (
            <text
              style={{
                ...meta,
                flexShrink: 0,
                color: t(
                  status === "denied" ? "colors.danger" : "colors.success",
                ),
              }}
            >
              {status === "denied" ? "Denied" : "Resolved"}
            </text>
          )}
        </div>
        <button
          id={"go-" + n.id}
          label={
            (n.change ? "Review revision by " : "Go to comment by ") +
            n.author +
            ": " +
            n.text
          }
          onClick={() => (n.change ? openRevision(n) : void jump(n))}
          style={{ ...column, alignItems: "stretch", marginTop: 7 }}
        >
          <text
            style={{
              ...text,
              lineHeight: 19,
              opacity: status === "open" ? 1 : 0.62,
            }}
          >
            {n.text}
          </text>
          {change && n.change && (
            <div
              style={{
                ...row,
                gap: 10,
                marginTop: 8,
                padding: 5,
                paddingLeft: narrow ? 8 : 5,
                borderRadius: t("metrics.inner_radius"),
                background: t("colors.panel"),
                opacity: status === "open" ? 1 : 0.62,
              }}
            >
              {!narrow && (
                <div
                  style={{
                    width: 64,
                    height: 36,
                    flexShrink: 0,
                    borderRadius: 5,
                    overflow: "hidden",
                  }}
                >
                  {still({ ...(latest?.cut ?? original), ...n.change.to }, 36)}
                </div>
              )}
              <div style={{ ...column, ...fill, gap: 1 }}>
                <text
                  style={{
                    ...strong,
                    overflow: "hidden",
                    whiteSpace: "nowrap",
                    textOverflow: "ellipsis",
                  }}
                >
                  {change[0]!.title}
                </text>
                {values(change[0]!, change.length - 1)}
              </div>
            </div>
          )}
        </button>
        {(n.image || !!n.files?.length) && (
          <div style={{ ...column, gap: 4, marginTop: 8 }}>
            {n.image &&
              attachment("capture-" + n.id, "photo", "View capture", () =>
                web("/image/" + encodeURIComponent(n.image!)),
              )}
            {n.files?.map((file, i) =>
              attachment(
                "file-" + n.id + "-" + i,
                "paperclip",
                file.name,
                () =>
                  shared && !isPrivate && (!inPrivate || inComparison)
                    ? web("/file/" + encodeURIComponent(file.id))
                    : void env.shell?.revealInFinder(file.id),
                file.id,
              ),
            )}
          </div>
        )}
        {isPrivate ? (
          <div style={{ ...row, justifyContent: "end", marginTop: 8 }}>
            <Act
              id={"remove-" + n.id}
              label="Remove"
              disabled={pending}
              click={() =>
                void perform(() =>
                  local.includes(n)
                    ? save(local.filter((d) => d.id !== n.id))
                    : saveQueued(queued.filter((d) => d.id !== n.id)),
                )
              }
            />
          </div>
        ) : (
          <div
            style={{
              ...row,
              gap: narrow ? 0 : 4,
              marginTop: 8,
              marginLeft: -6,
              marginRight: -4,
            }}
          >
            <Act
              id={"reply-" + n.id}
              symbol="bubble.left"
              label={
                narrow
                  ? count
                    ? String(count)
                    : undefined
                  : count
                    ? count + (count === 1 ? " reply" : " replies")
                    : "Reply"
              }
              title={open ? "Hide replies" : "Reply"}
              open={open}
              click={() => (n.branch ? openRevision(n) : discuss(n))}
            />
            {!n.branch && (
              <Act
                id={"tag-" + n.id}
                symbol="at"
                title="Add to the Agent prompt"
                click={() => {
                  select(n.id);
                  void transfer(ref, [n]);
                }}
              />
            )}
            <div style={fill} />
            {decisions(n)}
          </div>
        )}
        {open && !isPrivate && (
          <div style={{ ...column, gap: 10, paddingTop: 10, paddingBottom: 4 }}>
            {replies.map((text, i) => (
              <Entry key={i} name="You" text={text} />
            ))}
            {replyBox(n.id, "Reply…", (text) =>
              postReply(n, inComparison, text),
            )}
          </div>
        )}
      </div>
    );
  }
  const comparisonTabs = (
    <div
      style={{
        ...row,
        gap: 4,
        paddingLeft: panelInset,
        paddingRight: panelInset,
        height: 48,
        flexShrink: 0,
      }}
    >
      {tabOptions.map((name, i) => (
        <button
          key={i}
          id={"inspect-" + i}
          label={name}
          onClick={() => setSection(i)}
          style={{
            ...row,
            gap: 5,
            paddingLeft: 10,
            paddingRight: 10,
            borderRadius: 7,
            height: 28,
            background: section === i ? "#363332" : "transparent",
          }}
        >
          <text
            style={{
              ...shareText,
              color: section === i ? "#F5F5F4" : "#B4B3B2",
            }}
          >
            {name}
          </text>
          {name === "Comments" &&
            !!(privateNotes.length + discussion.length) && (
              <text style={{ ...shareMuted, color: accent }}>
                {String(privateNotes.length + discussion.length)}
              </text>
            )}
        </button>
      ))}
    </div>
  );
  const changesHere = proposal ? overview(proposal) : [];
  // The review window from the site: the change, the decision, then the talk.
  // The editor's viewer takes the place of the site's player.
  function reviewPanel(n: Item) {
    const said = n.branch
      ? (demo?.notes ?? [])
          .filter((c) => c.branchId === n.branch!.id)
          .reverse()
          .flatMap((c) => [
            c,
            ...(c.replies ?? []).map((text) => ({ ...c, author: "You", text })),
          ])
      : (n.replies ?? []).map((text) => ({ ...n, author: "You", text }));
    const open = itemStatus(n) === "open";
    function say(typed: string) {
      const text = typed.trim();
      if (!text) return;
      if (!n.branch) return postReply(n, true, text);
      void perform(async () => {
        await send({
          type: "comment",
          note: {
            id: "local-" + Date.now(),
            branchId: n.branch!.id,
            frame: Math.round(p.time * fps),
            author: "You",
            source: "In app",
            text,
          },
        });
        writeReply(n.id, "");
      });
    }
    const arrow = (id: string, icon: string, title: string, by: number) => (
      <button
        id={id}
        label={title}
        title={title}
        tabIndex={0}
        metadata={{ symbol: icon }}
        disabled={!step(n, by)}
        onClick={() => openRevision(step(n, by)!)}
        style={{
          ...composerHit,
          symbolSize: 11,
          color: t("colors.secondary"),
          opacity: step(n, by) ? 1 : 0.35,
        }}
      />
    );
    return (
      <div
        id="revision"
        tabIndex={0}
        onKeyDown={(e) => {
          if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey || e.repeat)
            return;
          const key = e.key?.toLowerCase();
          const go =
            key === "arrowdown"
              ? step(n, 1)
              : key === "arrowup"
                ? step(n, -1)
                : undefined;
          if (go) openRevision(go);
          else if (key === "escape") navigate("Comments");
          else if (open && !pending && (key === "r" || key === "d"))
            decide(n, key === "r" ? "resolved" : "denied");
          else return;
          e.stopPropagation();
        }}
        style={{
          ...column,
          ...fill,
          position: "relative",
          background: t("colors.panel"),
        }}
      >
        {measure}
        <div
          style={{
            ...row,
            flexShrink: 0,
            gap: 4,
            paddingLeft: panelInset,
            paddingRight: 6,
            paddingTop: 8,
          }}
        >
          <text style={{ ...meta, ...fill, fontSize: 12 }}>
            {"Revision " + String(n.number).padStart(2, "0")}
          </text>
          {arrow("previous-revision", "chevron.up", "Previous revision", -1)}
          {arrow("next-revision", "chevron.down", "Next revision", 1)}
          <button
            id="close-revision"
            label="Close"
            title="Close"
            tabIndex={0}
            metadata={{ symbol: "xmark" }}
            onClick={() => navigate("Comments")}
            style={{
              ...composerHit,
              symbolSize: 11,
              color: t("colors.secondary"),
            }}
          />
        </div>
        <text
          style={{
            ...strong,
            flexShrink: 0,
            fontSize: 15,
            lineHeight: 22,
            paddingLeft: panelInset,
            paddingRight: panelInset,
            paddingBottom: 10,
          }}
        >
          {changesHere[0]?.title ?? n.text}
        </text>
        <div
          key={n.id}
          style={{
            ...column,
            ...fill,
            overflow: "scroll",
            flexBasis: 0,
            gap: 12,
            paddingLeft: panelInset,
            paddingRight: panelInset,
          }}
        >
          <div
            style={{
              ...column,
              flexShrink: 0,
              gap: 8,
              padding: panelInset,
              borderRadius: t("metrics.composer_radius"),
              background: surface,
            }}
          >
            <text style={{ ...meta, fontSize: 12 }}>Proposed change</text>
            {changesHere.map((d) => {
              const clash = conflictsHere.includes(d.key);
              return (
                <div key={d.key} style={{ ...column, gap: 6 }}>
                  <div
                    style={narrow ? { ...column, gap: 2 } : { ...row, gap: 8 }}
                  >
                    <text style={narrow ? text : { ...text, ...fill }}>
                      {d.title}
                    </text>
                    {!clash && values(d)}
                  </div>
                  {clash && (
                    <>
                      <text style={{ ...meta, color: t("colors.warning") }}>
                        Main changed this too. Choose one.
                      </text>
                      <div style={{ ...row, gap: 6 }}>
                        {[false, true].map((use) => {
                          const on = choices[d.key] === use;
                          return (
                            <button
                              key={String(use)}
                              id={"take-" + d.key + "-" + use}
                              label={
                                (use ? "Revised " : "Main ") +
                                (use ? d.to : d.from)
                              }
                              aria-pressed={on}
                              tabIndex={0}
                              onClick={() =>
                                choose({ ...choices, [d.key]: use })
                              }
                              metadata={{
                                hoverGroup: true,
                                hoverStyle: {
                                  background: t("colors.selected_fill"),
                                },
                              }}
                              style={{
                                ...column,
                                ...fill,
                                flexBasis: 0,
                                padding: 8,
                                borderRadius: t("metrics.inner_radius"),
                                background: on
                                  ? t("colors.selected_fill")
                                  : t("colors.panel"),
                              }}
                            >
                              <text style={meta}>
                                {(on ? "✓ " : "") + (use ? "Revised" : "Main")}
                              </text>
                              <text
                                style={{
                                  ...text,
                                  color: on ? accent : text.color,
                                }}
                              >
                                {use ? d.to : d.from}
                              </text>
                            </button>
                          );
                        })}
                      </div>
                    </>
                  )}
                </div>
              );
            })}
            <div
              style={{
                ...row,
                gap: 4,
                justifyContent: "flex-end",
                marginRight: -4,
              }}
            >
              {!open && (
                <text style={{ ...meta, ...fill, fontSize: 12 }}>
                  {itemStatus(n) === "denied" ? "Denied" : "Resolved"}
                </text>
              )}
              {decisions(n)}
            </div>
          </div>
          <div style={{ ...row, gap: 6, flexShrink: 0 }}>
            <text style={strong}>Comments</text>
            <text style={meta}>{String(said.length + 1)}</text>
          </div>
          <Entry name={n.author} text={n.text} at={timecode(n.frame, fps)} />
          {said.map((c, i) => (
            <Entry key={i} name={c.author} text={c.text} />
          ))}
          <div style={{ height: 1, flexShrink: 0 }} />
        </div>
        {!!error && (
          <text style={{ ...meta, padding: panelInset }}>{error}</text>
        )}
        {notice}
        <div
          style={{
            ...column,
            flexShrink: 0,
            padding: t("metrics.text_padding"),
          }}
        >
          {replyBox(n.id, "Add a comment…", say)}
        </div>
      </div>
    );
  }
  const notice = toast && (
    <div
      style={{
        ...row,
        flexShrink: 0,
        gap: 8,
        marginLeft: t("metrics.text_padding"),
        marginRight: t("metrics.text_padding"),
        marginTop: 8,
        marginBottom: 4,
        paddingLeft: panelInset,
        paddingRight: 4,
        paddingTop: 3,
        paddingBottom: 3,
        minHeight: 34,
        borderRadius: t("metrics.composer_radius"),
        background: t("colors.floating"),
      }}
    >
      <text style={{ ...text, ...fill }}>{toast.text}</text>
      {toast.undo && (
        <Act
          id="undo-decision"
          label="Undo"
          click={toast.undo}
          disabled={pending}
        />
      )}
    </div>
  );
  const revisionPanel = reviewed ? (
    reviewPanel(reviewed)
  ) : !inDiscussion && inspecting && base && other && demo ? (
    <div style={{ ...column, ...fill, background: "#191815" }}>
      {comparisonTabs}
      <div
        style={{
          ...column,
          ...fill,
          overflow: "scroll",
          padding: panelInset,
          paddingTop: 8,
          gap: 12,
        }}
        key={expanded + section}
      >
        {section === 1 && !editing ? (
          <>
            <text style={strong}>Title properties</text>
            {props.map((k) => (
              <div style={{ ...column, gap: 5 }} key={k}>
                <text style={sectionText}>{keyNames[k]}</text>
                <text style={text}>
                  {String(base[k]) +
                    (base[k] !== other[k] ? "  →  " + other[k] : "")}
                </text>
              </div>
            ))}
          </>
        ) : (
          <>
            <div style={{ ...column, gap: 10 }}>
              {[otherLabel, origin].map((label, i) => (
                <div key={i} style={{ ...row, gap: 7 }}>
                  <text style={{ ...shareMuted, width: 38 }}>
                    {i ? "Into" : "From"}
                  </text>
                  {symbol(
                    i || version
                      ? "square.3.layers.3d"
                      : "point.3.connected.trianglepath.dotted",
                    15,
                    "#F5F5F4",
                  )}
                  <text style={{ ...shareText, ...fill, fontWeight: 500 }}>
                    {i ? "Main" : label}
                  </text>
                  <text style={shareMuted}>
                    {i
                      ? version
                        ? "This Mac"
                        : latest?.author
                      : editing
                        ? "Private"
                        : version?.author}
                  </text>
                </div>
              ))}
            </div>
            <div style={rule} />
            <text style={sectionText}>
              {changes.length === 1
                ? "1 layer changed"
                : changes.length + " layers changed"}
            </text>
            {changes.map(({ id, name, keys }) => {
              const open = !!opened[id];
              return (
                <div key={id} style={{ ...column, flexShrink: 0 }}>
                  <button
                    label={name}
                    id={"layer-" + name}
                    aria-expanded={open}
                    metadata={{
                      hoverGroup: true,
                      hoverStyle: { background: "#282522" },
                    }}
                    onClick={() =>
                      setOpened((prev) => ({ ...prev, [id]: !prev[id] }))
                    }
                    style={{
                      ...row,
                      gap: 8,
                      paddingTop: 5,
                      paddingBottom: 5,
                      borderRadius: 6,
                    }}
                  >
                    <div
                      style={{
                        width: 3,
                        height: 26,
                        background: mark,
                        borderRadius: 2,
                      }}
                    />
                    <div style={{ ...column, ...fill, gap: 2 }}>
                      <text style={shareText}>{name}</text>
                      <text
                        style={{
                          ...sectionText,
                          fontSize: 11,
                          lineHeight: 14,
                        }}
                      >
                        {keys.map(detailsFor).join(" · ")}
                      </text>
                    </div>
                    <div
                      metadata={{ symbol: "chevron.right", disclose: open }}
                      style={{
                        width: 12,
                        height: 12,
                        symbolSize: 10,
                        color: meta.color,
                      }}
                    />
                  </button>
                  <LayerDetails open={open} height={keys.length * 51}>
                    {keys.map((k) => (
                      <div key={k} style={{ ...column, gap: 5 }}>
                        <text style={sectionText}>{keyNames[k]}</text>
                        <text style={shareText}>
                          {base[k] + " → " + other[k]}
                        </text>
                      </div>
                    ))}
                  </LayerDetails>
                </div>
              );
            })}
            {activeBranch && discussion.length > 0 && (
              <div style={{ ...column, flexShrink: 0 }}>
                {commentCard(
                  discussion.find((n) => n.id === thread) ?? discussion[0],
                  true,
                )}
                {discussion.length > 1 &&
                  btn(
                    "view-discussion",
                    "View all " + discussion.length + " comments",
                    () => setSection(tabOptions.indexOf("Comments")),
                    "plain",
                  )}
              </div>
            )}
            {!!privateNotes.length && (
              <text style={sectionText}>
                {privateNotes.length === 1
                  ? "Includes 1 frame comment"
                  : "Includes " + privateNotes.length + " frame comments"}
              </text>
            )}
          </>
        )}
      </div>
      {!!error && <text style={{ ...meta, padding: 10 }}>{error}</text>}
      <div style={{ ...column, padding: panelInset, flexShrink: 0, gap: 12 }}>
        {editing && draftCut ? (
          <>
            <text style={sectionText}>
              The owner can review this branch and merge it into Main.
            </text>
            <div style={{ ...row, gap: 10 }}>
              {btn("keep-editing", "Keep editing", () => {
                navigate("Comments");
                void env.workspace?.openPanel("inspector");
              })}
              {primary(
                "submit-branch",
                editing.submitted ? "Submit update" : "Submit branch",
                () =>
                  perform(async () => {
                    if (
                      draft.trim() ||
                      files.length ||
                      refs.length ||
                      discussion.some((n) => unsent[n.id]?.trim())
                    ) {
                      setSection(tabOptions.indexOf("Comments"));
                      throw Error("Post or clear your draft comment first.");
                    }
                    const uploads = [];
                    for (const n of privateNotes)
                      for (const f of n.files ?? []) {
                        if (!env.fs) throw Error("File unavailable.");
                        const data = await env.fs.readBytes(f.id, {
                          maxBytes: attachmentLimit,
                        });
                        uploads.push({ name: f.name, data, commentId: n.id });
                      }
                    await send(
                      {
                        type: "suggest",
                        id: editing.id,
                        cut: draftCut,
                        comments: privateNotes.map(({ id, text, frame }) => ({
                          id,
                          text,
                          frame,
                        })),
                      },
                      uploads,
                    );
                    await saveQueued(
                      queued.filter((n) => n.branchId !== editing.id),
                    );
                    if (local.length)
                      await save(
                        local.filter((n) => !privateNotes.includes(n)),
                      );
                    navigate("Comments");
                    await switchComposition(main);
                  }),
                !changed.length ||
                  !props.some(
                    (k) =>
                      draftCut[k] !== (editing.submitted ?? editing.base)[k],
                  ),
              )}
            </div>
          </>
        ) : (
          version && (
            <div style={row}>
              {btn("version-restore", "Show version history", () => {
                navigate("History");
              })}
            </div>
          )
        )}
      </div>
    </div>
  ) : null;

  const duration = Math.round(p.composition.duration) + " s";
  const comparisonView =
    shared && inspecting && base && other ? (
      <CompareViewer
        key={expanded}
        poster={poster}
        base={base}
        other={other}
        left={
          origin +
          " · " +
          duration +
          " · " +
          (editing?.submitted
            ? editing.name
            : version || !latest?.remote
              ? "This Mac"
              : latest.author)
        }
        right={
          otherLabel +
          " · " +
          duration +
          " · " +
          (editing || previewBranch
            ? "Private"
            : (version?.author ?? reviewedNote?.author ?? "You"))
        }
        review={reviewing}
        close={() => navigate("Comments")}
        branch={() => startFrom(other)}
      />
    ) : null;
  // In comparison, the timeline names what the orange outlines mean where
  // its composition tab sits; leaving comparison puts the tab back.
  const changedNote = !!(
    shared &&
    inspecting &&
    base &&
    other &&
    changes.length
  );
  useEffect(() => {
    if (!env.timeline) return;
    env.timeline.chrome({
      tabsNote: changedNote ? { text: "Changed layers", color: mark } : null,
    });
  }, [env, changedNote]);
  const affected = changes
    .map(
      (c) =>
        p.layers.find(
          (l) => l.name === (c.name === "Title" ? "Headline" : "Kicker"),
        )?.id,
    )
    .filter(Boolean)
    .join(",");
  useEffect(() => {
    if (!inspecting || !affected || !env.timeline) return;
    const ids = new Set(affected.split(","));
    return env.timeline.paint((clips) => {
      const result: Record<string, unknown[]> = {};
      for (const c of clips) {
        const {
          id,
          width: w,
          height: h,
        } = c as { id: string; width: number; height: number };
        if (!ids.has(id)) continue;
        result[id] = [
          [3, 0, w - 6, 1.5],
          [3, h - 1.5, w - 6, 1.5],
          [0, 3, 1.5, h - 6],
          [w - 1.5, 3, 1.5, h - 6],
        ].map((rect) => ({ rect, color: "#F59E0A" }));
      }
      return result;
    });
  }, [env, inspecting, affected]);
  const count = remote.length + reviews.length;
  const statusLabel = count
    ? count + (count === 1 ? " update" : " updates")
    : !sync?.enabled
      ? "Sync paused"
      : sync.status;
  const closeUpdates = () => showDetails(null);
  const statusButton =
    shared && sync ? (
      <div
        style={{
          ...row,
          gap: 10,
          height: 42,
          paddingLeft: 2,
          paddingRight: 2,
        }}
      >
        {symbol(
          count ? "point.3.connected.trianglepath.dotted" : "icloud",
          16,
          count ? "#5AA8FF" : "#AAA8A7",
        )}
        <text
          style={{
            ...shareText,
            ...fill,
            flexGrow: 0,
            whiteSpace: "nowrap",
            textOverflow: "ellipsis",
          }}
        >
          {remote.length
            ? "Launch Film has " +
              remote.length +
              (remote.length === 1 ? " new version" : " new versions") +
              " on another device"
            : reviews.length === 1
              ? "Launch Film · " + reviews[0].name + " is ready to view"
              : reviews.length
                ? "Launch Film · " + reviews.length + " suggested branches"
                : "Launch Film · " + statusLabel}
        </text>
        {!!remote.length && latest && (
          <>
            {btn("see-version", "Compare", () => {
              void env.workspace?.runCommand("leaveHome");
              navigate("History");
              expand("diff-" + remote[0].id);
            })}
            {btn(
              "get-version",
              "Get latest",
              () => applyVersion({ type: "sync" }, latest.cut),
              "primary",
            )}
          </>
        )}
        {!remote.length &&
          !!reviews.length &&
          btn(
            "see-edits",
            reviews.length === 1 ? "View edits" : "Suggestions",
            () => {
              if (reviews.length > 1) {
                showDetails(null);
                navigate("History");
              } else review(reviews[0]);
              void env.workspace?.runCommand("leaveHome");
            },
          )}

        <button
          id="show-sync"
          label="Project sync options"
          title="Project sync options"
          metadata={pillHover}
          onClick={(e) =>
            showDetails(syncAnchor === null ? e.currentTarget : null)
          }
          style={{
            ...row,
            justifyContent: "center",
            height: 28,
            width: 28,
            borderRadius: 7,
            background: syncAnchor !== null ? "#514D49" : "transparent",
          }}
        >
          {symbol("ellipsis", 15, "#CAC8C6")}
        </button>
        {syncAnchor !== null && (
          <PopoverAnchor
            id="project-updates"
            anchor={syncAnchor}
            label="Project updates"
            open
            onClose={closeUpdates}
            style={{
              ...column,
              width: 342,
              padding: 12,
              gap: 12,
              borderWidth: 1,
              borderColor: "#FFFFFF20",
              background: "#292524",
              borderRadius: 14,
            }}
          >
            <div style={{ ...row, gap: 8 }}>
              <text style={{ ...strong, ...fill }}>Launch Film</text>
              <text style={shareMuted}>
                {!sync.enabled
                  ? "Sync paused"
                  : count
                    ? statusLabel
                    : sync.status}
              </text>
              <button
                label="Close"
                id="close-sync"
                metadata={{ ...pillHover, symbol: "xmark" }}
                style={{ ...composerHit, color: meta.color, symbolSize: 11 }}
                onClick={closeUpdates}
              />
            </div>
            {!!count && <div style={rule} />}
            {!!remote.length && latest && (
              <div style={{ ...column, gap: 8 }}>
                <text style={shareMuted}>
                  {remote.length === 1
                    ? "New version on another device"
                    : remote.length + " versions on other devices"}
                </text>
                <div style={{ ...row, gap: 10 }}>
                  <div
                    style={{
                      width: 66,
                      height: 37,
                      borderRadius: 6,
                      overflow: "hidden",
                    }}
                  >
                    {still(remote[0].cut, 37)}
                  </div>
                  <div style={{ ...column, ...fill, gap: 2 }}>
                    <text style={strong}>{remote[0].name}</text>
                    <text style={shareMuted}>{remote[0].author}</text>
                  </div>
                </div>
                <div style={{ ...row, gap: 8, justifyContent: "flex-end" }}>
                  {btn("review-remote", "See changes", () => {
                    closeUpdates();
                    void env.workspace?.runCommand("leaveHome");
                    navigate("History");
                    expand("diff-" + remote[0].id);
                  })}
                  {btn(
                    "latest",
                    "Get latest",
                    () => applyVersion({ type: "sync" }, latest.cut),
                    "primary",
                  )}
                </div>
              </div>
            )}
            {!!reviews.length && (
              <div style={{ ...column, gap: 8 }}>
                {!!remote.length && <div style={rule} />}
                <text style={shareMuted}>
                  {reviews.length === 1
                    ? "Suggested branch"
                    : "Suggested branches"}
                </text>
                <div
                  style={{
                    ...column,
                    gap: 6,
                    maxHeight: 144,
                    overflow: "scroll",
                  }}
                >
                  {reviews.map((b) => (
                    <div key={b.id} style={{ ...row, gap: 8 }}>
                      {symbol(
                        "point.3.connected.trianglepath.dotted",
                        16,
                        "#D6D4D1",
                      )}
                      <text style={{ ...shareText, ...fill }}>{b.name}</text>
                      {btn("view-" + b.id, "View edits", () => {
                        closeUpdates();
                        void env.workspace?.runCommand("leaveHome");
                        review(b);
                      })}
                    </div>
                  ))}
                </div>
              </div>
            )}
            {!count && (
              <text style={shareMuted}>
                {sync.enabled
                  ? "No new versions or suggestions."
                  : "Resume syncing to keep this project up to date."}
              </text>
            )}
            <div style={rule} />
            <div style={{ ...row, justifyContent: "space-between" }}>
              {btn(
                "devices",
                "Manage devices…",
                () => {
                  closeUpdates();
                  web("/owner#devices");
                },
                "plain",
              )}
              {btn(
                "pause",
                sync.enabled ? "Pause sync" : "Resume sync",
                () =>
                  perform(() =>
                    send({ type: "projectSync", enabled: !sync.enabled }),
                  ),
                "plain",
              )}
            </div>
            {!!error && <text style={meta}>{error}</text>}
          </PopoverAnchor>
        )}
      </div>
    ) : null;
  const tools = [
    {
      name: "Beat Markers",
      path: "/x/beat-markers",
      kind: "Panel",
      version: "1.3",
    },
    {
      name: "Liquid Chrome",
      path: "/x/liquid-chrome",
      kind: "Effect",
      version: "2.1",
    },
  ];
  function shelf(page: "made" | "featured" | "shared") {
    if (!shared || !demo) return null;
    const listed = tools.filter(
      (t) => page !== "shared" || demo.shared.some((i) => i.tool === t.name),
    );
    return (
      <div style={{ ...column, gap: 12, paddingBottom: 32 }}>
        {page !== "shared" && (
          <text style={{ ...strong, fontSize: 13 }}>
            {page === "featured" ? "Featured" : "Available to share"}
          </text>
        )}
        {!listed.length && (
          <div
            style={{ ...column, alignItems: "center", gap: 10, padding: 36 }}
          >
            {symbol("person.2", 34)}
            <text style={strong}>No shared extensions yet</text>
            <text style={sectionText}>
              Share an extension from Yours to see it here.
            </text>
          </div>
        )}
        <div style={{ ...row, gap: 16, flexWrap: "wrap" }}>
          {listed.map(({ name, path, kind, version }) => {
            const invites = demo.shared.filter((i) => i.tool === name).length;
            return (
              <div
                key={name}
                style={{
                  ...column,
                  gap: 8,
                  width: page === "featured" ? 308 : 264,
                  flexGrow: page === "featured" ? 1 : 0,
                  ...(page === "featured" ? {} : { maxWidth: 264 }),
                  flexShrink: 1,
                  minWidth: 190,
                }}
              >
                <button
                  label={"Preview " + name}
                  id={"preview-" + kind}
                  onClick={() => web(path)}
                  style={{
                    height: page === "featured" ? 248 : 148,
                    borderRadius: 12,
                    overflow: "hidden",
                    background: "#101416",
                    borderWidth: 2,
                    borderColor:
                      tool === name && page !== "featured"
                        ? "#FA6310"
                        : "#34322F",
                  }}
                >
                  <Artwork chrome={kind === "Effect"} />
                </button>
                <div style={{ ...row, gap: 8 }}>
                  <div style={{ ...column, ...fill, gap: 2 }}>
                    <text
                      style={{
                        ...shareText,
                        fontSize: page === "featured" ? 14 : 13,
                        fontWeight: 600,
                        lineHeight: 18,
                      }}
                    >
                      {name}
                    </text>
                    <text style={shareMuted}>
                      {kind +
                        " · v" +
                        version +
                        (invites
                          ? " · Shared with " + invites
                          : demo.installed.includes(name)
                            ? " · Enabled"
                            : "")}
                    </text>
                  </div>
                  <button
                    label={
                      page === "featured" ? "Open " + name : "Share " + name
                    }
                    id={"share-" + kind}
                    metadata={pillHover}
                    onClick={(event) => {
                      if (page === "featured") web(path);
                      else {
                        setShareAnchor(event.currentTarget);
                        setTool(tool === name ? "" : name);
                        recipientName("");
                      }
                    }}
                    style={{
                      ...row,
                      height: 28,
                      paddingLeft: 12,
                      paddingRight: 12,
                      gap: 6,
                      background: "#373430",
                      borderRadius: 14,
                    }}
                  >
                    {symbol(
                      page === "featured"
                        ? "arrow.up.right"
                        : "square.and.arrow.up",
                      13,
                      "#F5F5F4",
                    )}
                    <text style={{ ...shareText, fontSize: 12 }}>
                      {page === "featured" ? "Preview" : "Share"}
                    </text>
                  </button>
                </div>
              </div>
            );
          })}
        </div>
        {page !== "featured" && listed.some((i) => i.name === tool) && (
          <PopoverAnchor
            anchor={shareAnchor}
            open
            label={"Share " + tool}
            onClose={() => setTool("")}
            style={{
              ...column,
              gap: 12,
              width: 352,
              padding: 16,
              background: "#2C2827",
              borderRadius: 16,
            }}
          >
            <div style={line}>
              <text style={{ ...strong, ...fill }}>{"Share " + tool}</text>
              {btn("dismiss-private", "Done", () => setTool(""), "plain")}
            </div>
            <div style={{ ...row, height: 30, gap: 8 }}>
              <Field
                id="private-recipient"
                placeholder="Name or email"
                value={recipient}
                update={recipientName}
              />
              {btn(
                "invite-private",
                "Invite",
                () =>
                  perform(async () => {
                    await send({ type: "share", tool, name: recipient });
                    recipientName("");
                  }),
                "primary",
                !recipient.trim(),
              )}
            </div>
            {demo.shared
              .filter((item) => item.tool === tool)
              .map((item) => (
                <text style={text} key={item.name}>
                  {item.name + "  ·  Invited"}
                </text>
              ))}
            <text style={meta}>
              Preview only. Invitations stay on this Mac.
            </text>
            <div style={line}>
              {btn(
                "preview-private",
                "Preview",
                () =>
                  web(
                    tool === "Beat Markers"
                      ? "/x/beat-markers"
                      : "/x/liquid-chrome",
                  ),
                "accent",
              )}
              {primary("copy-private", "Copy link", () =>
                perform(async () => {
                  await env.clipboard?.writeText(
                    baseURL +
                      (tool === "Beat Markers"
                        ? "/x/beat-markers"
                        : "/x/liquid-chrome"),
                  );
                  await env.workspace?.notify("Local preview link copied.");
                }),
              )}
            </div>
            {!!error && <text style={meta}>{error}</text>}
          </PopoverAnchor>
        )}
      </div>
    );
  }
  const filterName = filters.find(([id]) => id === filter)![1];
  useEffect(
    () =>
      env.panelHeader?.modify("aero-review", {
        title: "Review",
        badge: String(filtered.length),
        // An open revision has its own title, arrows and close button.
        hidden: inspecting,
      }),
    [env, filtered.length, inspecting],
  );
  useEffect(() => {
    if (inspecting) return;
    const stops = [
      env.panelHeader?.contribute("aero-review", {
        id: "search",
        icon: "magnifyingglass",
        tooltip: "Search comments and revisions",
        active: searching,
        onClick: () => {
          searchFor("");
          setSearching(!searching);
          if (!searching)
            setTimeout(
              () => void env.platform?.("focus", "filter").catch(() => {}),
              60,
            );
        },
      }),
      env.panelHeader?.contribute("aero-review", {
        id: "state",
        label: narrow ? undefined : filterName,
        icon: "line.3.horizontal.decrease",
        tooltip: "Showing " + filterName.toLowerCase(),
        // Without its name, the button still says the list is filtered.
        active: filtering || (narrow && filter !== "open"),
        onClick: () => setFiltering(!filtering),
      }),
    ];
    return () => stops.forEach((stop) => stop?.());
  }, [env, searching, filtering, filterName, inspecting, narrow]);
  useSurface(env, "home.recents", statusButton);
  useSurface(env, "store.madeByYou", shelf("made"));
  useSurface(env, "store.featured", shelf("featured"));
  useSurface(env, "store.shared", shelf("shared"));
  useSurface(env, "toolbar.popover", popoverOpen ? auxiliary : null);
  useSurface(env, "viewer.comparison", comparisonView);
  if (revisionPanel) return revisionPanel;
  return (
    <div
      style={{
        ...column,
        ...fill,
        position: "relative",
        background: t("colors.panel"),
      }}
    >
      {measure}
      {inDiscussion && comparisonTabs}
      {searching && (
        <div
          style={{
            ...row,
            flexShrink: 0,
            height: 30,
            gap: 6,
            marginLeft: t("metrics.text_padding"),
            marginRight: t("metrics.text_padding"),
            marginBottom: 8,
            borderRadius: t("metrics.inner_radius"),
            paddingLeft: 10,
            paddingRight: 8,
            background: surface,
          }}
        >
          <div
            metadata={{ symbol: "magnifyingglass" }}
            style={{ width: 13, height: 13, symbolSize: 12, color: meta.color }}
          />
          <Field
            id="filter"
            placeholder="Search"
            value={search}
            update={searchFor}
          />
        </div>
      )}
      <div
        style={{
          ...column,
          ...fill,
          overflow: "scroll",
          flexBasis: 0,
          gap: 8,
          paddingLeft: t("metrics.text_padding"),
          paddingRight: t("metrics.text_padding"),
          paddingBottom: t("metrics.text_padding"),
        }}
      >
        {!filtered.length && (
          <text style={{ ...meta, padding: 14 }}>
            {search
              ? "Nothing matches"
              : "No " +
                (filter === "all"
                  ? "comments yet"
                  : filter === "comments" || filter === "revisions"
                    ? filter
                    : filter + " comments or revisions")}
          </text>
        )}
        {filtered.map((n) => commentCard(n, inDiscussion))}
        {/* Space under the last card, inside the scrolling area. */}
        <div style={{ height: 1, flexShrink: 0 }} />
      </div>
      {filtering && (
        <>
          {/* A click anywhere else in the panel closes the menu. */}
          <button
            id="filter-close"
            label="Close menu"
            onClick={() => setFiltering(false)}
            style={{
              position: "absolute",
              left: 0,
              right: 0,
              top: 0,
              bottom: 0,
            }}
          />
          <div
            style={{
              ...column,
              position: "absolute",
              top: 0,
              right: panelInset,
              width: 168,
              padding: 5,
              borderRadius: 12,
              background: t("colors.floating"),
              borderWidth: t("metrics.border"),
              // Cards behind the menu are nearly its colour.
              borderColor: "#4A4643",
            }}
          >
            {filters.map(([id, label]) => (
              <button
                key={id}
                id={"filter-" + id}
                label={label}
                aria-pressed={filter === id}
                tabIndex={0}
                onClick={() => {
                  setFilter(id);
                  setFiltering(false);
                }}
                metadata={{
                  hoverGroup: true,
                  hoverStyle: { background: t("colors.hover") },
                }}
                style={{
                  ...row,
                  height: 28,
                  gap: 7,
                  paddingLeft: 7,
                  paddingRight: 8,
                  borderRadius: 7,
                }}
              >
                <div
                  metadata={filter === id ? { symbol: "checkmark" } : undefined}
                  style={{
                    width: 14,
                    height: 14,
                    symbolSize: 11,
                    color: text.color,
                  }}
                />
                <text style={{ ...text, ...fill }}>{label}</text>
                <text style={meta}>
                  {String(items.filter((n) => inFilter(n, id)).length)}
                </text>
              </button>
            ))}
          </div>
        </>
      )}
      {!boxInAgent && (
        <div
          key={scope}
          style={{
            ...column,
            position: "relative",
            padding: t("metrics.text_padding"),
            gap: t("space.md"),
            flexShrink: 0,
          }}
        >
          {/* The menu floats over the comments above the composer, so typing
              @ never moves the composer or the panels below it. */}
          {choosing && (
            <div
              style={{
                ...column,
                position: "absolute",
                left: t("metrics.text_padding"),
                right: t("metrics.text_padding"),
                bottom: "100%",
                background: t("colors.floating"),
                borderRadius: 10,
                maxHeight: 204,
                overflow: "scroll",
                padding: 8,
              }}
            >
              {!results.length && <text style={meta}>No matches</text>}
              {(["layer", "comment"] as const).map((kind) => {
                const items = results.filter((r) => r.kind === kind);
                return (
                  !!items.length && (
                    <div key={kind} style={{ ...column, flexShrink: 0 }}>
                      <text style={{ ...meta, padding: 4 }}>
                        {kind === "layer" ? "Layers" : "Comments"}
                      </text>
                      {items.map((r) => (
                        <button
                          key={r.id}
                          id={"pick-" + r.kind + "-" + r.id}
                          label={referenceLabel(r, p, visibleNotes)}
                          onClick={() => toggle(r)}
                          style={{ ...row, padding: 5, gap: 10 }}
                        >
                          <text style={text}>
                            {referenceLabel(r, p, visibleNotes)}
                          </text>
                          <text
                            style={{
                              ...meta,
                              ...fill,
                              whiteSpace: "nowrap",
                              textOverflow: "ellipsis",
                            }}
                          >
                            {kind === "layer"
                              ? p.layers.find((l) => l.id === r.id)?.type
                              : visibleNotes.find((n) => n.id === r.id)?.text}
                          </text>
                        </button>
                      ))}
                    </div>
                  )
                );
              })}
            </div>
          )}
          <div
            style={{
              ...column,
              flexShrink: 0,
              background: composerSurface,
              borderWidth: t("metrics.border"),
              borderColor: hairline,
              borderRadius: t("metrics.composer_radius"),
            }}
          >
            {files.map((f, i) => (
              <div
                key={f.path}
                style={{
                  ...row,
                  gap: 6,
                  paddingLeft: 10,
                  paddingRight: 8,
                  paddingTop: 4,
                }}
              >
                <div
                  metadata={{ symbol: "paperclip" }}
                  style={{
                    width: 14,
                    height: 14,
                    symbolSize: 12,
                    color: meta.color,
                  }}
                />
                <text
                  style={{
                    ...meta,
                    ...fill,
                    whiteSpace: "nowrap",
                    textOverflow: "ellipsis",
                  }}
                >
                  {f.name}
                </text>
                <button
                  id={"remove-file-" + i}
                  label={"Remove " + f.name}
                  disabled={pending}
                  onClick={() => attach(files.filter((a) => a.path !== f.path))}
                  metadata={{ symbol: "xmark.circle.fill" }}
                  style={{
                    ...composerHit,
                    symbolSize: 13,
                    color: meta.color,
                  }}
                />
              </div>
            ))}
            {!!refs.length && (
              <div
                style={{
                  ...row,
                  paddingTop: t("space.md"),
                  paddingLeft: t("space.md"),
                  paddingRight: t("space.md"),
                  gap: t("metrics.gap"),
                  flexWrap: "wrap",
                  maxHeight: 90,
                  overflow: "scroll",
                }}
              >
                {refs.map((r) => (
                  <Button
                    key={r.kind + r.id}
                    id={"remove-" + r.kind + r.id}
                    kind="chip"
                    label={
                      "@" +
                      (referenceLabel(r, p, visibleNotes) ?? "Unavailable") +
                      "  ×"
                    }
                    click={() => toggle(r)}
                  />
                ))}
              </div>
            )}
            <PromptField
              id="draft"
              disabled={pending}
              label="Leave a comment"
              multiline
              metadata={{
                placeholder: "Leave a comment",
                submitOnReturn: true,
              }}
              value={draft}
              tabIndex={0}
              onInput={(e) => type(String(e.value ?? ""))}
              onChange={(e) => type(String(e.value ?? ""))}
              onKeyDown={(e) => {
                e.stopPropagation();
                if (
                  e.key === "Enter" &&
                  !e.shiftKey &&
                  !e.composing &&
                  !e.repeat &&
                  canPost
                )
                  void perform(() =>
                    postComment(typeof e.value === "string" ? e.value : draft),
                  );
              }}
              style={{
                fontSize: t("typography.body"),
                color: t("colors.text"),
                background: composerSurface,
                minWidth: t("metrics.hit"),
              }}
            />
            <div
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
                id="attach"
                role="button"
                tabIndex={0}
                label="Attach files"
                title="Attach files"
                disabled={pending}
                metadata={{ symbol: "composer.add", userGestureOnly: true }}
                style={{
                  ...composerHit,
                  color: t("colors.secondary"),
                  symbolSize: t("metrics.composer_add_symbol"),
                }}
                preventDefault={{ keydown: ["Enter", " "] }}
                onClick={() => void perform(pickFiles)}
                onKeyDown={(e) => {
                  if (!e.repeat && (e.key === "Enter" || e.key === " "))
                    void perform(pickFiles);
                }}
              />
              <button
                id="capture"
                role="button"
                label="Capture part of the window"
                title="Capture part of the window"
                tabIndex={0}
                metadata={{
                  symbol: "composer.capture",
                  userGestureOnly: true,
                }}
                preventDefault={{ keydown: ["Enter", " "] }}
                disabled={pending || files.length >= 6}
                onClick={() => void perform(capture)}
                onKeyDown={(e) => {
                  if (
                    !e.repeat &&
                    !e.metaKey &&
                    !e.ctrlKey &&
                    !e.altKey &&
                    (e.key === "Enter" || e.key === " ")
                  )
                    void perform(capture);
                }}
                style={{
                  ...composerHit,
                  color: t("colors.muted"),
                  symbolSize: t("metrics.composer_symbol"),
                }}
              />
              <div style={{ flexGrow: 1, minWidth: t("space.xs") }} />
              <button
                id="post-comment"
                role="button"
                tabIndex={0}
                label="Post comment"
                title="Post comment"
                disabled={!canPost}
                onClick={() => void perform(() => postComment(draft))}
                style={composerHit}
              >
                <div
                  metadata={{ symbol: "composer.send" }}
                  style={{
                    ...row,
                    justifyContent: "center",
                    width: t("metrics.hit"),
                    height: t("metrics.hit"),
                    borderRadius: t("metrics.inner_radius"),
                    background: t(
                      canPost ? "colors.text" : "colors.composer_send_idle",
                    ),
                    color: canPost ? composerSurface : t("colors.muted"),
                    symbolSize: t("metrics.composer_symbol"),
                  }}
                />
              </button>
            </div>
          </div>
        </div>
      )}
      {notice}
      {!!error && <text style={{ ...meta, padding: 8 }}>{error}</text>}
    </div>
  );
}
export async function mount(env: BuiltinEnv) {
  const root = env.root();
  let last = "";
  let initial: Note[] = [];
  const stop = await env.host.subscribe(
    "review-project",
    "project",
    async (raw) => {
      const p = raw as Project;
      const storageKey = "comments-" + p.project + "-" + p.composition.id;
      if (storageKey !== last) {
        initial =
          (await env.storage?.get<Note[]>(storageKey)) ??
          (p.composition.id.startsWith("aero-private-") ? [] : initialNotes(p));
        last = storageKey;
      }
      await root.render(
        <Review
          key={storageKey}
          env={env}
          p={p}
          storageKey={storageKey}
          initial={initial}
        />,
      );
    },
  );
  return {
    root,
    async dispose() {
      await stop();
      await root.dispose();
    },
  };
}
