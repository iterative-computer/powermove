import type { DrawOp } from "powermove/schemas";
import {
  baseURL,
  sample,
  main,
  props,
  combined,
  conflicts,
  type Action,
  type Key,
  type Cut,
  type Branch,
  roles,
  type Page,
  type Role,
} from "./aero";
import { useDemo, localCut } from "./connection";
import { useState, useEffect, useRef } from "preact/hooks";
import { TextField, token as t } from "powermove/components";
import type { BuiltinEnv, SlotName } from "powermove/builtin";
import {
  initialNotes,
  checkAttachments,
  attachmentLimit,
  matches,
  mentionQuery,
  prompt,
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
      style={{ ...fill }}
      ops={ops}
    />
  );
}
type ViewMode = "Side by Side" | "Swipe" | "Difference";
type CompareProps = {
  key?: string;
  base: Cut;
  other: Cut;
  poster: string;
  left: string;
  right: string;
  close: () => void;
  branch: () => void;
  restore?: () => void;
};
function CompareViewer({
  base,
  other,
  poster,
  left,
  right,
  close,
  branch,
  restore,
}: CompareProps) {
  const [mode, setMode] = useState<ViewMode>("Side by Side");
  const [wipe, setWipe] = useState(0.5);
  const [menu, showMenu] = useState(false);
  const [zoom, zoomIn] = useState(false);
  const [area, measure] = useState({ width: 826, height: 468 });
  const both = mode === "Side by Side";
  const compact = area.width < 510;
  const narrow = area.width < 400;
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
  caption(start, labelW, left, false);
  caption(start + labelW + 16, labelW, right, true);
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
          <button
            label="Compare menu"
            id="compare-actions"
            onClick={() => showMenu(!menu)}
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
            {compact ? (
              symbol("ellipsis", 15, "#F5F5F4")
            ) : (
              <>
                <text style={{ ...shareText, fontWeight: 500 }}>Compare</text>
                {symbol("chevron.down", 10, "#F5F5F4")}
              </>
            )}
          </button>
        </div>
        <div
          style={{
            ...row,
            background: "#2E2D2B",
            padding: 2,
            borderRadius: 15,
          }}
        >
          {(["Side by Side", "Swipe", "Difference"] as const).map((m) => (
            <button
              label={m}
              title={m}
              id={"mode-" + m}
              key={m}
              onClick={() => {
                setMode(m);
                showMenu(false);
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
              {narrow ? (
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
        <div style={{ ...row, ...fill, justifyContent: "flex-end", gap: 16 }}>
          {area.width >= 650 && (
            <button
              label="Toggle zoom"
              id="fit"
              onClick={() => zoomIn(!zoom)}
              style={{ ...row, gap: 4, height: 28 }}
            >
              <text style={shareText}>
                {(zoom ? "Zoom" : "Fit") + " (" + Math.round(w / 19.2) + "%)"}
              </text>
              {symbol("chevron.up.chevron.down", 10)}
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
          showMenu(false);
          move(e);
        }}
        onPointerMove={move}
      />
      {menu && (
        <div
          style={{
            ...column,
            position: "absolute",
            left: compact ? 8 : 16,
            top: 42,
            width: 182,
            padding: 5,
            gap: 4,
            background: "#302D2B",
            borderWidth: 1,
            borderColor: "#FFFFFF22",
            borderRadius: 10,
          }}
        >
          <button
            label="Branch from here"
            id="branch-menu"
            onClick={branch}
            style={{
              ...row,
              paddingLeft: 8,
              gap: 8,
              height: 28,
              borderRadius: 5,
            }}
          >
            {symbol("point.3.connected.trianglepath.dotted", 14, "#FFFFFF")}
            <text style={shareText}>Branch from here</text>
          </button>
          {area.width < 650 && (
            <button
              label="Toggle zoom"
              id="menu-zoom"
              onClick={() => {
                zoomIn(!zoom);
                showMenu(false);
              }}
              style={{ ...row, paddingLeft: 8, gap: 8, height: 28 }}
            >
              {symbol("magnifyingglass", 14, "#F5F5F4")}
              <text style={shareText}>
                {zoom ? "Fit to viewer" : "Zoom in"}
              </text>
            </button>
          )}
          {restore && (
            <>
              <div style={rule} />
              <button
                label="Restore…"
                id="restore-menu"
                onClick={restore}
                style={{ ...row, paddingLeft: 8, gap: 8, height: 28 }}
              >
                {symbol("arrow.counterclockwise", 14, "#F5F5F4")}
                <text style={shareText}>Restore…</text>
              </button>
            </>
          )}
        </div>
      )}
    </div>
  );
}
const keyNames = {
  title: "Headline",
  kicker: "Kicker",
  position: "Position",
  size: "Size",
};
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
      disabled={disabled}
      onClick={click}
      style={{
        ...row,
        justifyContent: "center",
        flexShrink: 0,
        height: kind === "chip" ? 24 : 28,
        paddingLeft: kind === "plain" || kind === "accent" ? 0 : 10,
        paddingRight: kind === "plain" || kind === "accent" ? 0 : 10,
        borderRadius: 7,
        background:
          kind === "primary"
            ? t("colors.accent")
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
      metadata={{ placeholder }}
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
          id === "invite-name"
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
  const shared = p.project === sample && p.composition.id === main;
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
    [resolved, showResolved] = useState(false),
    [search, searchFor] = useState(""),
    [error, warn] = useState("");
  const notes = demo?.notes ?? local;
  const [tab, view] = useState<"Comments" | "History" | "Share">("Comments");
  const [draftCut, setCut] = useState<Cut>();
  const [draftPage, setPage] = useState<Page>();
  const [role, setRole] = useState<Role>("Can comment");
  const [tool, setTool] = useState("");
  const [recipient, recipientName] = useState("");
  const [details, showDetails] = useState(false);
  const [section, setSection] = useState(0),
    [submitting, setSubmitting] = useState(false),
    [opened, setOpened] = useState(""),
    [requesting, setRequesting] = useState(false);
  const [branchDraft, writeBranchDraft] = useState(""),
    [queued, setQueued] = useState<Note[]>([]);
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
  async function postBranch(b: Branch) {
    const project = (await env.host.query("project")).value as Project;
    if (project.project !== p.project || project.composition.id !== main)
      throw Error("Reopen the sample.");
    const note: Note = {
      id: "branch-" + Date.now(),
      branchId: b.id,
      frame: Math.round(project.time * fps),
      text: branchDraft.trim(),
      author: editing ? "You" : "Owner",
      source: "In app",
    };
    if (!note.text || note.text.length > 4000)
      throw Error("Write a comment of up to 4,000 characters.");
    if (editing) await saveQueued([...queued, note]);
    else await send({ type: "comment", note });
    writeBranchDraft("");
  }
  function runComment(id: string) {
    void perform(async () => {
      await send({ type: "resolve", id, resolved: true });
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
    setSubmitting(false);
    setOpened("");
    setRequesting(false);
    writeBranchDraft("");
  }
  const [branchList, showBranches] = useState(false);
  const currentRoute = useRef((action: string) => {});

  const [expanded, expand] = useState("");
  const [choices, choose] = useState<Partial<Record<Key, boolean>>>({});
  const [pending, busy] = useState(false);
  const [message, writeMessage] = useState("");
  const [active, select] = useState(initial[0]?.id),
    [editor, compose] = useState<{
      frame: number;
      reply: string;
    }>(),
    [body, write] = useState("");
  const [refs, tag] = useState<Reference[]>([]),
    [draft, type] = useState(""),
    [files, attach] = useState<{ path: string; size: number; name: string }[]>(
      [],
    );
  const [agentQuery, forAgent] = useState<string>();
  useEffect(
    () =>
      env.commands?.register(
        { id: "mention", title: "Mention a layer or comment" },
        ([project, q]) => {
          if (project === p.project) {
            if (typeof q === "string") view("Comments");
            forAgent(typeof q === "string" ? q : undefined);
          }
        },
      ),
    [env, p.project],
  );
  useEffect(() => {
    if (!shared) return;
    const remove = env.toolbar?.contribute({
      id: "aero-launch",
      zone: "leading",
      label: "Main",
      icon: "point.3.connected.trianglepath.dotted",
      tooltip: "History and sharing",
      onClick: () => currentRoute.current("toggle"),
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
  }, [shared, env]);
  const fps = p.composition.fps;
  const openCount = notes.filter((n) => !n.resolved).length;
  const filterLabel = resolved
    ? `Resolved (${notes.length - openCount}) · Show open comments`
    : `Open (${openCount}) · Show resolved comments`;
  const filtered = notes.filter(
    (n) =>
      !!n.resolved === resolved &&
      [n.author, n.text, ...(n.replies ?? []), timecode(n.frame, fps)]
        .join(" ")
        .toLowerCase()
        .includes(search.toLowerCase()),
  );
  const save = async (next: Note[]) => {
    try {
      if (shared) {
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
  async function reply() {
    if (!editor?.reply || !body.trim()) return;
    const id = editor.reply;
    const next = notes.map((n) =>
      n.id === id ? { ...n, replies: [...(n.replies ?? []), body.trim()] } : n,
    );
    if (await save(next)) {
      select(id);
      compose(undefined);
      write("");
    }
  }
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
  async function postComment(message: string) {
    if (choosing || (!message.trim() && !refs.length && !files.length)) return;
    const project = (await env.host.query("project")).value as Project;
    if (
      project.project !== p.project ||
      project.composition.id !== p.composition.id
    )
      throw Error("Reopen the original composition.");
    const selection = (await env.host.query("selection")).value as {
      primary?: string;
    };
    const layer =
      refs.find((r) => r.kind === "layer")?.id ??
      project.layers.find((l) => l.id === selection?.primary)?.id;
    const tags = refs.map((r) => {
      const label = referenceLabel(r, p, notes);
      if (!label) throw Error("Remove unavailable tags to post this comment.");
      return "@" + label;
    });
    const note: Note = {
      id: "local-" + Date.now(),
      frame: Math.round(project.time * fps),
      ...(layer ? { layer } : {}),
      author: "You",
      source: "In app",
      text:
        [...tags, message.trim()].filter(Boolean).join(" ") ||
        "See attached files.",
    };
    if (shared) {
      const uploads = [];
      for (const file of files) {
        if (!env.fs) throw Error("File unavailable.");
        const data = await env.fs.readBytes(file.path, {
          maxBytes: attachmentLimit,
        });
        uploads.push({ name: file.name, data });
      }
      await send({ type: "comment", note }, uploads);
    } else {
      // Private comments only reference the selected local files.
      if (files.length)
        note.files = files.map((f) => ({ id: f.path, name: f.name }));
      if (!(await save([note, ...notes]))) return;
    }
    select(note.id);
    showResolved(false);
    searchFor("");
    type("");
    tag([]);
    attach([]);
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
  const query = agentQuery ?? mentionQuery(draft);
  const choosing = query !== undefined;
  const canPost =
    !pending &&
    !choosing &&
    (files.length > 0 || refs.length > 0 || draft.trim().length > 0);
  const results: Reference[] = [
    ...p.layers.map((l) => ({ kind: "layer" as const, id: l.id })),
    ...notes.map((n) => ({ kind: "comment" as const, id: n.id })),
  ].filter(
    (r) =>
      (agentQuery !== undefined || !refs.some((t) => matches(t, r))) &&
      [
        referenceLabel(r, p, notes),
        r.kind === "comment" ? notes.find((n) => n.id === r.id)?.text : "",
      ]
        .join(" ")
        .toLowerCase()
        .includes(query?.toLowerCase() ?? ""),
  );
  function toggle(r: Reference) {
    if (agentQuery !== undefined) {
      const value = prompt("", [r], p, notes);
      void env
        .workspace!.runCommand("extension.v4:agent:reviewDraft", [
          { project: p.project, prompt: value, replace: agentQuery },
        ])
        .catch(() => warn("Could not update the Agent draft."));
      forAgent(undefined);
      return;
    }
    tag(
      refs.some((a) => matches(a, r))
        ? refs.filter((a) => !matches(a, r))
        : [...refs, r],
    );
    if (query !== undefined) type(draft.slice(0, -query.length - 1));

    warn("");
  }
  async function capture() {
    if (!env.workspace) return;
    try {
      warn("");
      await env.workspace.openPanel("agent");
      await env.workspace.runCommand("extension.v4:agent:reviewCapture", [
        p.project,
      ]);
    } catch {
      warn("Couldn’t capture. Check Agent and its attachment limit.");
    }
  }
  async function transfer(ref: Reference) {
    try {
      const value = prompt("", [ref], p, notes);
      if (!value) return;
      if (!env.workspace) throw Error("Agent unavailable");
      warn("");
      await env.workspace.openPanel("agent");
      await env.workspace.runCommand("extension.v4:agent:reviewDraft", [
        { project: p.project, prompt: value },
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
  function applyVersion(a: Action, cut: Cut) {
    void perform(async () => {
      // Preserve changes made since the last save as a recoverable version.
      const previous = await localCut(env, main, cut);
      try {
        await send({ ...a, backup: previous } as Action);
      } catch (e) {
        await localCut(env, main, previous);
        throw e;
      }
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
    showBranches(false);
    resetInspector();
    expand("");
    choose({});
    writeMessage("");
    warn("");
  }
  const tabs = (
    <div
      style={{
        ...row,
        paddingTop: popoverInset,
        paddingLeft: popoverInset,
        paddingRight: popoverInset,
        height: 44,
        gap: 8,
        flexShrink: 0,
      }}
    >
      <div
        style={{
          ...row,
          padding: 2,
          background: "#1D1A19",
          borderRadius: 7,
        }}
      >
        {(["History", "Share"] as const).map((k) => (
          <button
            key={k}
            label={k}
            id={"tab-" + k}
            onClick={() => navigate(k)}
            style={{
              ...row,
              height: 24,
              borderRadius: 5,
              paddingLeft: 12,
              paddingRight: 12,
              background: k === tab ? "#3C3937" : "transparent",
            }}
          >
            <text
              style={{
                ...meta,
                fontSize: 12,
                fontWeight: 500,
                color: k === tab ? "#F5F5F4" : "#9C9B99",
              }}
            >
              {k}
            </text>
          </button>
        ))}
      </div>
      <div style={fill} />
      {tab === "History" && (
        <>
          <button
            id="branches"
            label="Branches"
            style={{ ...row, gap: 5, padding: 5 }}
            onClick={() => {
              view("History");
              showBranches(!branchList);
              expand("");
              writeMessage("");
            }}
          >
            <text style={strong}>Main</text>
            <div
              metadata={{ symbol: "chevron.up.chevron.down" }}
              style={{
                width: 12,
                height: 16,
                symbolSize: 10,
                color: meta.color,
              }}
            />
          </button>
        </>
      )}
      <button
        label="Close"
        id="close-popover"
        metadata={{ symbol: "xmark" }}
        style={{ ...composerHit, color: meta.color, symbolSize: 11 }}
        onClick={() => navigate("Comments")}
      />
    </div>
  );
  const comparing = demo?.branches.find(
    (b) => expanded === "compare-" + b.id && b.status === "In review",
  );
  const editing = demo?.branches.find(
    (b) => expanded === "edit-" + b.id && b.status !== "Merged",
  );
  const version = demo?.history.find((v) => expanded === "diff-" + v.id);
  const sync = demo?.projectSync;
  const latest = demo?.history[0];
  const onMac = demo?.history.find((v) => !v.remote) ?? latest;
  const remote = demo?.history.filter((v) => v.remote) ?? [];
  const edit = (b: Branch) => {
    resetInspector();
    view("History");
    setCut({ ...b.cut });
    writeMessage("");
    expand("edit-" + b.id);
  };
  const review = (b: Branch) => {
    resetInspector();
    view("History");
    choose({});
    writeMessage("");
    expand("compare-" + b.id);
  };
  const back = () =>
    navigate(editing || comparing || version ? "Comments" : tab);
  const title = (label: string) => (
    <div style={{ ...row, gap: 8 }}>
      <text style={{ ...strong, ...fill, fontSize: 15, lineHeight: 22 }}>
        {label}
      </text>
      {btn("back", "Done", back, "accent")}
    </div>
  );
  const input = (label: string, value: string, update: (v: string) => void) => (
    <div style={{ ...column, gap: 5 }}>
      <text style={meta}>{label}</text>
      <div style={{ ...row, height: 30, flexShrink: 0 }}>
        <Field
          id={"input-" + label}
          placeholder={label}
          value={value}
          update={update}
        />
      </div>
    </div>
  );
  const getLatest = !!remote.length && latest && (
    <div style={{ ...row, gap: 8 }}>
      {symbol("icloud.and.arrow.down", 16, "#FF914D")}
      <text style={{ ...strong, ...fill }}>
        {remote.length === 1
          ? "1 new version"
          : remote.length + " new versions"}
      </text>
      {btn(
        "latest",
        "Get latest",
        () => applyVersion({ type: "sync" }, latest.cut),
        "primary",
      )}
    </div>
  );
  function branchEditor(b: Branch, c: Cut) {
    return (
      <>
        <div style={line}>
          {symbol("point.3.connected.trianglepath.dotted", 14)}
          <text style={strong}>{b.name}</text>
        </div>

        <text style={meta}>
          {b.feedback || "Private until you submit this branch."}
        </text>
        {input("Headline", c.title, (title) => setCut({ ...c, title }))}
        {input("Kicker", c.kicker, (kicker) => setCut({ ...c, kicker }))}
        {(["position", "size"] as const).map((k) => {
          const pos = k === "position",
            step = pos ? 60 : 4,
            min = pos ? 90 : 32,
            max = pos ? 1010 : 180;
          return (
            <div key={k} style={line}>
              <text style={{ ...text, ...fill }}>
                {(pos ? "Position   " : "Size   ") +
                  c[k] +
                  (pos ? " px" : " pt")}
              </text>
              {btn(
                k + "-minus",
                pos ? "Higher" : "Smaller",
                () => setCut({ ...c, [k]: Math.max(min, c[k] - step) }),
                "subtle",
                c[k] <= min,
              )}
              {btn(
                k + "-plus",
                pos ? "Lower" : "Larger",
                () => setCut({ ...c, [k]: Math.min(max, c[k] + step) }),
                "subtle",
                c[k] >= max,
              )}
            </div>
          );
        })}
        {btn(
          "from-mac",
          "Use current Mac title edits",
          () => perform(async () => setCut(await localCut(env, main))),
          "accent",
        )}
      </>
    );
  }
  function pageEditor(page: Page) {
    return (
      <>
        {title("Review page")}

        {input("Page title", page.heading, (heading) =>
          setPage({ ...page, heading }),
        )}
        {input("Note for reviewers", page.note, (note) =>
          setPage({ ...page, note }),
        )}
        {input("Deadline (YYYY-MM-DD)", page.deadline, (deadline) =>
          setPage({ ...page, deadline }),
        )}
        {(["vote", "download", "dark"] as const).map((k) => (
          <div style={line} key={k}>
            <text style={{ ...text, ...fill }}>
              {k === "vote"
                ? "Allow voting"
                : k === "download"
                  ? "Allow frame downloads"
                  : "Dark appearance"}
            </text>
            {btn(
              "toggle-" + k,
              page[k] ? "On" : "Off",
              () => setPage({ ...page, [k]: !page[k] }),
              page[k] ? "primary" : "subtle",
            )}
          </div>
        ))}
        {btn(
          "publish",
          "Save review page",
          () => run({ type: "publish", page }),
          "primary",
          !page.heading.trim(),
        )}
      </>
    );
  }
  const inspecting = !!(comparing || editing || version);
  useEffect(() => {
    if (!inspecting || !env.panelHeader) return;
    const show = env.panelHeader.modify("viewer", { hidden: true });
    const side = env.panelHeader.modify("aero-review", { hidden: true });
    return () => {
      show();
      side();
    };
  }, [env, inspecting]);
  const popoverOpen = shared && tab !== "Comments" && !inspecting;
  currentRoute.current = (action) => {
    if (action === "toggle") navigate(popoverOpen ? "Comments" : "History");
    else if (popoverOpen) navigate("Comments");
  };
  const reviews = demo?.branches.filter((b) => b.status === "In review") ?? [];
  // The popover is hosted in a scroll view. Size its body to the visible rows,
  // leaving the header fixed and scrolling longer histories.
  function popoverHeight() {
    if (!demo) return 80;
    if (expanded === "fork") return 172;
    if (expanded) return 414;
    if (tab === "Share") return Math.min(465, 262 + 40 * demo.people.length);
    if (branchList) {
      const branches = demo.branches.filter((b) => b.status !== "Merged");
      return Math.min(450, (remote.length ? 146 : 106) + 52 * branches.length);
    }
    const reviewHeight = reviews.length ? 46 * reviews.length + 13 : 0;
    const historyHeight = 51 * demo.history.length + (remote.length ? 40 : 0);
    return Math.min(450, 60 + historyHeight + reviewHeight);
  }
  const auxiliary = (
    <div
      style={{
        ...column,
        ...fill,
        background: inspecting ? t("colors.panel") : "#292524",
        ...(!inspecting
          ? { borderRadius: 14, borderColor: "#403C3A", borderWidth: 1 }
          : {}),
      }}
    >
      {!inspecting && tabs}
      <div
        key={tab + expanded}
        style={{
          ...column,
          ...fill,
          overflow: "scroll",
          gap: 12,
          padding: popoverInset,
          ...(!inspecting
            ? {
                minHeight: popoverHeight(),
                flexGrow: 0,
                flexShrink: 1,
              }
            : {}),
        }}
      >
        {!demo || !latest || !onMac || !sync || !online ? (
          <text style={meta}>Connecting to the local Aero preview…</text>
        ) : expanded === "fork" && forkCut ? (
          <>
            {title("Branch from here")}
            {input("Branch name", message, writeMessage)}
            {btn(
              "create",
              "Create private branch",
              () =>
                perform(async () => {
                  const id = "b" + Date.now();
                  const next = await send({
                    type: "branch",
                    id,
                    cut: forkCut,
                    name: message,
                  });
                  edit(next.branches.find((b) => b.id === id)!);
                }),
              "primary",
              !message.trim(),
            )}
          </>
        ) : tab === "Share" ? (
          expanded === "page" && draftPage ? (
            pageEditor(draftPage)
          ) : expanded === "invite" || expanded === "access" ? (
            <>
              {title(expanded === "access" ? "Link access" : "People")}
              {expanded === "invite" &&
                input("Name or email", message, writeMessage)}
              {(expanded === "access"
                ? (["Restricted", ...roles] as const)
                : roles
              ).map((r) =>
                btn(
                  "role-" + r,
                  r,
                  () =>
                    expanded === "access"
                      ? run({ type: "access", role: r })
                      : r !== "Restricted" && setRole(r),
                  r === (expanded === "access" ? demo.access : role)
                    ? "primary"
                    : "subtle",
                ),
              )}
              {expanded === "invite" && (
                <div style={line}>
                  {btn(
                    "invite",
                    "Save access",
                    () => run({ type: "invite", role, name: message }),
                    "primary",
                    !message.trim(),
                  )}
                  {demo.people.some((p) => p.name === message) &&
                    btn(
                      "remove",
                      "Remove",
                      () =>
                        run({
                          type: "invite",
                          role: "Remove",
                          name: message,
                        }),
                      "plain",
                    )}
                </div>
              )}
              <text style={meta}>
                Preview permissions only. No invitations are sent.
              </text>
            </>
          ) : (
            <div style={{ ...column, gap: 12, flexShrink: 0 }}>
              <div style={{ ...row, gap: 8, height: 28 }}>
                <Field
                  id="invite-name"
                  placeholder="Name or email"
                  value={message}
                  update={writeMessage}
                />
                <button
                  id="invite-person"
                  label="Invite"
                  disabled={!message.trim()}
                  onClick={() => {
                    setRole("Can comment");
                    expand("invite");
                  }}
                  style={{
                    ...row,
                    background: "#3A3735",
                    height: 28,
                    borderRadius: 7,
                    paddingLeft: 12,
                    paddingRight: 12,
                  }}
                >
                  <text
                    style={{
                      ...shareText,
                      color: message.trim() ? "#F5F5F4" : "#B4B3B2",
                      fontWeight: 500,
                    }}
                  >
                    Invite
                  </text>
                </button>
              </div>
              <div style={{ ...column, gap: 8, flexShrink: 0 }}>
                {[{ name: "You", role: "Owner" as const }, ...demo.people].map(
                  (person, i) => {
                    const own = i === 0;
                    return (
                      <div
                        key={person.name + i}
                        style={{ ...row, height: 32, gap: 10 }}
                      >
                        <div
                          style={{
                            ...row,
                            justifyContent: "center",
                            width: 26,
                            height: 26,
                            borderRadius: 13,
                            background: ["#4B6371", "#83556D", "#2D5A3D"][
                              i % 3
                            ],
                          }}
                        >
                          <text
                            style={{
                              ...strong,
                              color: "#FFFFFF",
                              fontSize: 11,
                              lineHeight: 14,
                            }}
                          >
                            {own ? "C" : person.name[0]?.toUpperCase()}
                          </text>
                        </div>
                        <div style={{ ...column, ...fill, gap: 1 }}>
                          <text
                            style={{
                              ...shareText,
                              whiteSpace: "nowrap",
                              textOverflow: "ellipsis",
                            }}
                          >
                            {person.name}
                          </text>
                        </div>
                        {person.role === "Owner" ? (
                          <text style={shareMuted}>Owner</text>
                        ) : (
                          <button
                            label={person.name + " · " + person.role}
                            id={"access-" + i}
                            style={{ ...row, height: 28, gap: 4 }}
                            onClick={() => {
                              writeMessage(person.name);
                              setRole(person.role);
                              expand("invite");
                            }}
                          >
                            <text style={{ ...shareMuted, color: "#B4B3B2" }}>
                              {person.role}
                            </text>
                            {symbol("chevron.up.chevron.down", 10)}
                          </button>
                        )}
                      </div>
                    );
                  },
                )}
              </div>
              <div
                style={{ height: 1, background: "#403C3A", flexShrink: 0 }}
              />
              <div style={{ ...row, gap: 10, height: 38 }}>
                <button
                  label="Open review"
                  id="open-link"
                  onClick={() => web("/launch-film")}
                  style={{ ...row, ...fill, gap: 10 }}
                >
                  <div
                    style={{
                      ...column,
                      width: 58,
                      height: 38,
                      padding: 4,
                      gap: 3,
                      borderRadius: 6,
                      background: "#FFFFFF",
                    }}
                  >
                    <div
                      style={{
                        height: 22,
                        borderRadius: 3,
                        overflow: "hidden",
                        background: "#421F0D",
                      }}
                    >
                      {!!poster && (
                        <img
                          resource={poster}
                          alt="Review page"
                          style={{ width: 50, height: 22, borderRadius: 3 }}
                        />
                      )}
                    </div>
                    <div style={{ ...row, gap: 3 }}>
                      <div
                        style={{
                          ...fill,
                          height: 5,
                          borderRadius: 2,
                          background: "#E5E5E5",
                        }}
                      />
                      <div
                        style={{
                          ...fill,
                          height: 5,
                          borderRadius: 2,
                          background: "#FA6310",
                        }}
                      />
                    </div>
                  </div>
                  <div style={{ ...column, ...fill, gap: 3 }}>
                    <text
                      style={{ ...shareText, fontSize: 12.5, fontWeight: 500 }}
                    >
                      {baseURL.replace("http://", "") + "/launch-film"}
                    </text>
                    <div style={{ ...row, gap: 4 }}>
                      {symbol("point.3.connected.trianglepath.dotted", 12)}
                      <text style={shareMuted}>Main</text>
                    </div>
                  </div>
                </button>
                <button
                  id="customize"
                  label="Edit review page"
                  onClick={() => {
                    setPage({ ...demo.page });
                    expand("page");
                  }}
                  style={{
                    ...row,
                    height: 24,
                    gap: 4,
                    paddingLeft: 8,
                    paddingRight: 8,
                    borderRadius: 6,
                    background: "#393534",
                  }}
                >
                  {symbol("pencil", 12)}
                  <text
                    style={{ ...shareText, fontSize: 12, color: "#D4D3D1" }}
                  >
                    Edit
                  </text>
                </button>
              </div>
              <button
                id="access"
                label="Link access"
                onClick={() => expand("access")}
                style={{
                  ...row,
                  height: 34,
                  gap: 8,
                  paddingLeft: 11,
                  paddingRight: 11,
                  background: "#22201E",
                  borderWidth: 1,
                  borderColor: "#403C3A",
                  borderRadius: 8,
                }}
              >
                {symbol("globe", 15)}
                <text style={{ ...shareText, ...fill, fontSize: 12.5 }}>
                  {demo.access === "Restricted"
                    ? "Only invited people can access"
                    : "Anyone with the link " + demo.access.toLowerCase()}
                </text>
                {symbol("chevron.down", 11)}
              </button>
              <button
                id="copy-link"
                label="Copy Link"
                disabled={pending}
                onClick={() =>
                  perform(async () => {
                    if (!env.clipboard) throw Error("Clipboard unavailable.");
                    await env.clipboard.writeText(baseURL + "/launch-film");
                    await env.workspace?.notify("Local preview link copied.");
                  })
                }
                style={{
                  ...row,
                  justifyContent: "center",
                  height: 30,
                  background: "#FA6310",
                  borderRadius: 7,
                }}
              >
                <text
                  style={{ ...shareText, color: "#FFFFFF", fontWeight: 500 }}
                >
                  Copy Link
                </text>
              </button>
            </div>
          )
        ) : (
          <>
            {branchList || expanded === "save" ? (
              <>
                <div style={line}>
                  <text style={{ ...strong, ...fill }}>Launch Film · Main</text>
                  {btn(
                    "save-version",
                    "Save version…",
                    () => {
                      writeMessage("");
                      expand("save");
                    },
                    "accent",
                  )}
                </div>
                {expanded === "save" && (
                  <>
                    {input("Version name", message, writeMessage)}
                    {btn(
                      "save",
                      "Save title edits",
                      () =>
                        perform(async () => {
                          const cut = await localCut(env, main);
                          await send({
                            type: "save",
                            name: message,
                            cut,
                            author: "You · Mac",
                          });
                          back();
                        }),
                      "primary",
                      !message.trim(),
                    )}
                  </>
                )}
                {getLatest}

                {heading("Branches")}
                {demo.branches
                  .filter((b) => b.status !== "Merged")
                  .map((b) => (
                    <div key={b.id} style={{ ...column, gap: 4 }}>
                      <div style={line}>
                        <div style={{ ...column, ...fill, gap: 3 }}>
                          <text style={strong}>{b.name}</text>
                          <text style={meta}>{b.status}</text>
                        </div>
                        {b.status === "In review"
                          ? btn(
                              "review-" + b.id,
                              "Review",
                              () => review(b),
                              "accent",
                            )
                          : btn(
                              "edit-" + b.id,
                              "Edit branch",
                              () => edit(b),
                              "accent",
                            )}
                      </div>
                      {!!b.feedback && <text style={meta}>{b.feedback}</text>}
                    </div>
                  ))}
              </>
            ) : (
              <>
                {reviews.map((b) => (
                  <div key={b.id} style={line}>
                    <div style={{ ...column, ...fill }}>
                      <text style={strong}>{b.name}</text>
                      <text style={meta}>Branch for review</text>
                    </div>
                    {btn("review-" + b.id, "Review", () => review(b), "accent")}
                  </div>
                ))}
                {reviews.length > 0 && <div style={rule} />}
                {getLatest}
                {demo.history.map((v, i) => (
                  <div key={v.id} style={{ ...column, gap: 8 }}>
                    {!v.remote && (i === 0 || demo.history[i - 1].remote) && (
                      <text style={meta}>On this Mac</text>
                    )}
                    <button
                      label={v.name}
                      id={"version-" + v.id}
                      onClick={() => {
                        expand(expanded === v.id ? "" : v.id);
                        writeMessage("");
                      }}
                      style={{
                        ...row,
                        gap: 12,
                        paddingTop: 2,
                        paddingBottom: 2,
                      }}
                    >
                      <div style={{ ...column, ...fill, gap: 3 }}>
                        <text
                          style={{
                            ...strong,
                            whiteSpace: "nowrap",
                            textOverflow: "ellipsis",
                          }}
                        >
                          {v.name}
                        </text>
                        <text
                          style={{
                            ...meta,
                            color: v.remote ? accent : meta.color,
                          }}
                        >
                          {v.author + (v.remote ? "  ·  Not on this Mac" : "")}
                        </text>
                      </div>
                      <div
                        style={{
                          ...column,
                          width: 62,
                          height: 35,
                          flexShrink: 0,
                        }}
                      >
                        {still(v.cut, 35)}
                      </div>
                    </button>
                    {expanded === v.id && (
                      <>
                        <div style={line}>
                          {btn(
                            "compare",
                            "Compare",
                            () => expand("diff-" + v.id),
                            "accent",
                          )}
                          {btn("start", "Branch from here", () =>
                            startFrom(v.cut),
                          )}
                          {btn(
                            "restore",
                            "Restore…",
                            () => expand("restore" + v.id),
                            "plain",
                          )}
                        </div>
                      </>
                    )}
                    {expanded === "restore" + v.id && (
                      <>
                        <text style={meta}>
                          Restore these title settings as a new version?
                        </text>
                        {btn(
                          "confirm",
                          "Restore version",
                          () =>
                            applyVersion({ type: "restore", id: v.id }, v.cut),
                          "primary",
                        )}
                      </>
                    )}
                  </div>
                ))}
              </>
            )}
          </>
        )}
      </div>
      {!!error && <text style={{ ...meta, padding: 10 }}>{error}</text>}
    </div>
  );
  const base = editing
    ? (editing.submitted ?? latest?.cut)
    : comparing
      ? latest?.cut
      : onMac?.cut;
  const other =
    version?.cut ??
    (editing ? draftCut : (comparing?.submitted ?? comparing?.cut));
  const activeBranch = editing ?? comparing;
  const otherLabel = version?.name ?? activeBranch?.name ?? "Edit";
  const changed = props.filter((k) => base && other && base[k] !== other[k]);
  const conflictsHere = comparing && base ? conflicts(comparing, base) : [];
  const unresolved = conflictsHere.filter((k) => choices[k] === undefined);
  const privateNotes = editing
    ? queued.filter((n) => n.branchId === editing.id)
    : [];
  const discussion = activeBranch
    ? notes.filter((n) => n.branchId === activeBranch.id && !n.resolved)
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
  const changes = [
    { name: "Headline", keys: changed.filter((k) => k !== "kicker") },
    {
      name: "Kicker",
      keys: changed.filter((k) => k === "kicker" || k === "position"),
    },
  ].filter((c) => c.keys.length);
  const mark = "#F59E0A";
  const sectionText = { ...shareMuted, color: "#B4B3B2" };
  const tabOptions = editing
    ? [submitting ? "Submit branch" : "Private branch", "Comments"]
    : comparing
      ? ["Changes", "Properties", "Comments"]
      : ["Changes", "Properties"];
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
  const revisionPanel =
    inspecting && base && other && demo ? (
      <div style={{ ...column, ...fill, background: "#191815" }}>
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
        <div
          style={{
            ...column,
            ...fill,
            overflow: "scroll",
            padding: panelInset,
            paddingTop: 8,
            gap: 12,
          }}
          key={expanded + section + String(submitting)}
        >
          {tabOptions[section] === "Comments" && activeBranch ? (
            <>
              <div style={line}>
                {symbol("point.3.connected.trianglepath.dotted", 15)}
                <text style={{ ...strong, ...fill }}>{activeBranch.name}</text>
              </div>
              {editing && (
                <text style={sectionText}>
                  Private until you submit this branch.
                </text>
              )}
              {[...privateNotes, ...discussion].map((n) => (
                <div key={n.id} style={{ ...column, gap: 5, paddingTop: 6 }}>
                  <div style={line}>
                    <text style={strong}>{n.author}</text>
                    <text style={{ ...sectionText, ...fill }}>
                      {privateNotes.includes(n) ? "Private" : n.source}
                    </text>
                    {btn(
                      "seek-" + n.id,
                      timecode(n.frame, fps),
                      () => jump(n),
                      "accent",
                    )}
                  </div>
                  <text style={text}>{n.text}</text>
                  {n.replies?.map((r, i) => (
                    <text key={i} style={sectionText}>
                      {r}
                    </text>
                  ))}
                  {privateNotes.includes(n) ? (
                    btn(
                      "remove-" + n.id,
                      "Remove",
                      () =>
                        perform(() =>
                          saveQueued(queued.filter((d) => d.id !== n.id)),
                        ),
                      "plain",
                    )
                  ) : (
                    <div style={line}>
                      {btn(
                        "reply-" + n.id,
                        "Reply",
                        () => {
                          navigate("Comments");
                          select(n.id);
                          compose({ reply: n.id, frame: n.frame });
                          write("");
                        },
                        "plain",
                      )}
                      {btn(
                        "resolve-" + n.id,
                        "Resolve",
                        () => runComment(n.id),
                        "plain",
                      )}
                    </div>
                  )}
                  <div style={rule} />
                </div>
              ))}
              {!privateNotes.length && !discussion.length && (
                <text style={sectionText}>No comments on this branch yet.</text>
              )}
            </>
          ) : section === 1 && !editing ? (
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
          ) : editing && draftCut && !submitting ? (
            branchEditor(editing, draftCut)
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
                          : comparing
                            ? "In review"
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
              {changes.map(({ name, keys }) => {
                const conflict = keys.some((k) => unresolved.includes(k));
                const open = opened === name;
                const summary = keys.map(detailsFor).join(" · ");
                const selected = keys.some(
                  (k) =>
                    choices[k] ??
                    (comparing ? other[k] !== comparing.base[k] : true),
                );
                return (
                  <div
                    key={name}
                    style={{
                      ...column,
                      borderRadius: 14,
                      background: open || conflict ? "#363332" : "transparent",
                      padding: 8,
                      gap: 12,
                    }}
                  >
                    <button
                      label={name}
                      id={"layer-" + name}
                      onClick={() => setOpened(open ? "" : name)}
                      style={{ ...row, gap: 8 }}
                    >
                      {conflict ? (
                        symbol("exclamationmark.triangle", 15, mark)
                      ) : comparing ? (
                        <div
                          style={{
                            ...row,
                            justifyContent: "center",
                            width: 14,
                            height: 14,
                            borderRadius: 4,
                            background: selected ? "#FA6310" : "#514E4A",
                          }}
                        >
                          {selected && symbol("checkmark", 10, "#FFFFFF")}
                        </div>
                      ) : (
                        <div
                          style={{
                            width: 3,
                            height: 26,
                            background: mark,
                            borderRadius: 2,
                          }}
                        />
                      )}
                      <div style={{ ...column, ...fill, gap: 2 }}>
                        <text
                          style={{
                            ...shareText,
                            color: conflict ? mark : "#F5F5F4",
                          }}
                        >
                          {name + (conflict ? " · Conflict" : "")}
                        </text>
                        <text
                          style={{
                            ...sectionText,
                            fontSize: 11,
                            lineHeight: 14,
                          }}
                        >
                          {summary}
                        </text>
                      </div>
                      {symbol(open ? "chevron.up" : "chevron.down", 10)}
                    </button>
                    {open &&
                      keys.map((k) => (
                        <div key={k} style={{ ...column, gap: 5 }}>
                          <text
                            style={
                              unresolved.includes(k)
                                ? { ...sectionText, color: mark }
                                : sectionText
                            }
                          >
                            {keyNames[k] +
                              (unresolved.includes(k) ? " · Choose one" : "")}
                          </text>
                          {comparing ? (
                            <div style={{ ...row, gap: 6 }}>
                              {[false, true].map((use) => {
                                const chosen =
                                  choices[k] ??
                                  (conflictsHere.includes(k)
                                    ? undefined
                                    : other[k] !== comparing.base[k]);
                                const value =
                                  String(use ? other[k] : base[k]) +
                                  (k === "size"
                                    ? " pt"
                                    : k === "position"
                                      ? " px"
                                      : "");
                                return (
                                  <button
                                    key={String(use)}
                                    id={"take-" + k + use}
                                    label={
                                      (use ? otherLabel : "Main") + " " + value
                                    }
                                    onClick={() =>
                                      choose({ ...choices, [k]: use })
                                    }
                                    style={{
                                      ...column,
                                      ...fill,
                                      flexBasis: 0,
                                      padding: 8,
                                      gap: 4,
                                      borderRadius: 6,
                                      borderWidth: 1,
                                      borderColor:
                                        chosen === use ? "#FA6310" : "#484541",
                                      background: "#24211F",
                                    }}
                                  >
                                    <text
                                      style={{
                                        ...shareMuted,
                                        color:
                                          chosen === use ? accent : "#B4B3B2",
                                      }}
                                    >
                                      {(chosen === use ? "✓  " : "") +
                                        (use ? otherLabel : "Main")}
                                    </text>
                                    <text style={shareText}>{value}</text>
                                  </button>
                                );
                              })}
                            </div>
                          ) : (
                            <text style={shareText}>
                              {base[k] + " → " + other[k]}
                            </text>
                          )}
                        </div>
                      ))}
                  </div>
                );
              })}
              {activeBranch && discussion.length > 0 && (
                <>
                  <div style={rule} />
                  <button
                    id="view-discussion"
                    label="View branch comments"
                    onClick={() => setSection(tabOptions.indexOf("Comments"))}
                    style={{ ...column, gap: 5 }}
                  >
                    <div style={line}>
                      {symbol("bubble.left", 14)}
                      <text style={sectionText}>
                        {discussion[0].author +
                          " · " +
                          timecode(discussion[0].frame, fps)}
                      </text>
                    </div>
                    <text style={shareText}>{discussion[0].text}</text>
                  </button>
                </>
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
          {tabOptions[section] === "Comments" && activeBranch ? (
            <div
              style={{
                ...row,
                gap: 8,
                background: "#292524",
                borderRadius: 15,
                padding: 8,
              }}
            >
              <Field
                id="branch-comment"
                placeholder="leave a comment"
                value={branchDraft}
                update={writeBranchDraft}
              />
              <button
                label="Post comment"
                id="post-branch"
                disabled={pending || !branchDraft.trim()}
                onClick={() => perform(() => postBranch(activeBranch))}
                style={{
                  ...composerHit,
                  background: branchDraft.trim() ? "#FA6310" : "#484541",
                }}
              >
                {symbol("composer.send", 14, "#FFFFFF")}
              </button>
            </div>
          ) : editing && draftCut ? (
            <>
              {submitting && (
                <text style={sectionText}>
                  The owner can review this branch and merge it into Main.
                </text>
              )}
              <div style={{ ...row, gap: 10 }}>
                {submitting ? (
                  <>
                    {btn("keep-editing", "Keep editing", () =>
                      setSubmitting(false),
                    )}
                    {primary(
                      "submit-branch",
                      editing.submitted ? "Submit update" : "Submit branch",
                      () =>
                        perform(async () => {
                          if (branchDraft.trim()) {
                            setSection(tabOptions.indexOf("Comments"));
                            throw Error(
                              "Post or clear your draft comment first.",
                            );
                          }
                          await send({
                            type: "suggest",
                            id: editing.id,
                            cut: draftCut,
                            comments: privateNotes,
                          });
                          await saveQueued(
                            queued.filter((n) => n.branchId !== editing.id),
                          );
                          navigate("History");
                          showBranches(true);
                        }),
                      !changed.length,
                    )}
                  </>
                ) : (
                  <>
                    {btn("private", "Save privately", () =>
                      run({ type: "edit", id: editing.id, cut: draftCut }),
                    )}
                    {primary(
                      "review-branch",
                      "Review branch",
                      () => {
                        setSubmitting(true);
                        setOpened("");
                      },
                      !changed.length ||
                        !props.some(
                          (k) =>
                            draftCut[k] !==
                            (editing.submitted ?? editing.base)[k],
                        ),
                    )}
                  </>
                )}
              </div>
            </>
          ) : comparing ? (
            <>
              {requesting && (
                <div style={{ ...row, height: 30 }}>
                  {field("What needs to change?")}
                </div>
              )}
              <div style={{ ...row, gap: 12 }}>
                {btn(
                  "back",
                  "Keep separate",
                  () => navigate("Comments"),
                  "plain",
                )}
                {btn(
                  "request",
                  requesting ? "Send request" : "Request changes",
                  () =>
                    requesting
                      ? run({
                          type: "request",
                          id: comparing.id,
                          message,
                          frame: Math.round(p.time * fps),
                        })
                      : setRequesting(true),
                  "subtle",
                  requesting && !message.trim(),
                )}
              </div>
              <div style={row}>
                {unresolved.length
                  ? primary(
                      "review-conflict",
                      "Review " +
                        unresolved.length +
                        (unresolved.length === 1 ? " conflict" : " conflicts"),
                      () => {
                        setSection(0);
                        setOpened(
                          unresolved[0] === "kicker" ? "Kicker" : "Headline",
                        );
                      },
                    )
                  : primary("merge", "Merge into Main", () =>
                      applyVersion(
                        { type: "merge", id: comparing.id, choices },
                        combined(comparing, base, choices),
                      ),
                    )}
              </div>
            </>
          ) : (
            version && (
              <div style={row}>
                {primary("version-branch", "Branch from here", () =>
                  startFrom(version.cut),
                )}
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
          (editing ? "Private" : comparing ? "For review" : version?.author)
        }
        close={() => navigate("Comments")}
        branch={() => startFrom(other)}
        restore={
          version
            ? () => {
                navigate("History");
                expand("restore" + version.id);
              }
            : undefined
        }
      />
    ) : null;
  const timeline =
    shared && inspecting && changes.length > 0 ? (
      <div
        style={{
          ...row,
          gap: 6,
          paddingRight: panelInset,
          height: 24,
          justifyContent: "flex-end",
        }}
      >
        <div
          style={{ width: 8, height: 8, borderRadius: 2, background: mark }}
        />
        <text style={shareMuted}>Changed layers</text>
      </div>
    ) : null;
  const affected = changes
    .map((c) => p.layers.find((l) => l.name === c.name)?.id)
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
  const incoming = reviews[0];
  const openIncoming = () => {
    if (!incoming || !latest) return;
    showDetails(false);
    void env.workspace?.runCommand("leaveHome");
    review(incoming);
  };
  const hasUpdates = !!incoming || remote.length > 0;
  const statusButton =
    shared && sync ? (
      <button
        id="show-sync"
        label="Project sync"
        title={
          hasUpdates
            ? "Review changes from other devices"
            : "Project sync · " + sync.status
        }
        onClick={() => showDetails(!details)}
        style={{
          ...row,
          height: 28,
          gap: 5,
          justifyContent: "flex-end",
          paddingRight: 3,
        }}
      >
        {symbol(
          !sync.enabled
            ? "icloud.slash"
            : hasUpdates
              ? "icloud.and.arrow.down"
              : sync.status === "Synced"
                ? "checkmark.icloud"
                : "arrow.triangle.2.circlepath.icloud",
          16,
          details || hasUpdates ? "#FF914D" : "#B4B3B2",
        )}
        <text style={{ ...shareMuted, fontSize: 11 }}>
          {sync.enabled
            ? hasUpdates
              ? "Review"
              : sync.status === "Synced"
                ? "Synced"
                : "Syncing"
            : "Paused"}
        </text>
      </button>
    ) : null;
  function bannerAction(
    id: string,
    label: string,
    click: () => void,
    primary = false,
  ) {
    return (
      <button
        id={id}
        label={label}
        onClick={click}
        disabled={pending}
        style={{
          ...row,
          height: 24,
          paddingLeft: 12,
          paddingRight: 12,
          borderRadius: 6,
          background: primary ? "#FA6310" : "#403E3C",
        }}
      >
        <text
          style={{
            ...shareText,
            fontSize: 12,
            fontWeight: primary ? 500 : 400,
          }}
        >
          {label}
        </text>
      </button>
    );
  }
  const recents =
    shared && demo && sync && details ? (
      <div style={{ ...column, paddingTop: 4, paddingBottom: 8, gap: 8 }}>
        <div
          style={{
            ...column,
            padding: 12,
            gap: 12,
            background: "#24211F",
            borderColor: "#363332",
            borderWidth: 1,
            borderRadius: 12,
          }}
        >
          <div style={line}>
            {symbol("icloud", 18, "#B4B3B2")}
            <div style={{ ...column, ...fill, minWidth: 144, gap: 2 }}>
              <text style={strong}>Launch Film</text>
              <text style={shareMuted}>
                {(hasUpdates && sync.status === "Synced"
                  ? "Changes available"
                  : sync.status) +
                  " · " +
                  Math.round(sync.bytes / 1024) +
                  " KB"}
              </text>
            </div>
            {bannerAction("devices", "Devices", () => web("/owner#devices"))}
            {bannerAction(
              "pause",
              sync.enabled ? "Pause sync" : "Resume sync",
              () =>
                perform(() =>
                  send({ type: "projectSync", enabled: !sync.enabled }),
                ),
            )}
            {bannerAction("close-sync", "Done", () => showDetails(false))}
          </div>
          {hasUpdates && <div style={rule} />}
          {incoming && (
            <>
              <div style={line}>
                {symbol("point.3.connected.trianglepath.dotted", 16, "#FF914D")}
                <text style={{ ...shareText, ...fill }}>
                  {incoming.id === "ipad"
                    ? "Offline edits from iPad"
                    : incoming.name + " is ready for review"}
                </text>
                {bannerAction("review-offline", "Review branch", openIncoming)}
              </div>
            </>
          )}
          {!!remote.length && (
            <>
              {incoming && <div style={rule} />}
              <div style={line}>
                {symbol("icloud.and.arrow.down", 16, "#FF914D")}
                <text style={{ ...shareText, ...fill }}>
                  {remote.length +
                    " new version" +
                    (remote.length === 1 ? "" : "s") +
                    " on another device"}
                </text>
                {bannerAction("review-remote", "Compare", () => {
                  showDetails(false);
                  void env.workspace?.runCommand("leaveHome");
                  navigate("History");
                  expand("diff-" + remote[0].id);
                })}
                {latest &&
                  bannerAction(
                    "latest",
                    "Get latest",
                    () => applyVersion({ type: "sync" }, latest.cut),
                    true,
                  )}
              </div>
            </>
          )}
        </div>
        {!!error && <text style={meta}>{error}</text>}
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
              Share an extension from Made by you to see it here.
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
                  maxWidth: page === "featured" ? 780 : 264,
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
                    onClick={() => {
                      if (page === "featured") web(path);
                      else {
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
          <div
            style={{
              ...column,
              gap: 12,
              maxWidth: 352,
              padding: 16,
              background: surface,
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
              {btn("copy-private", "Copy link", () =>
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
          </div>
        )}
      </div>
    );
  }
  useSurface(env, "home.activeProject", statusButton);
  useSurface(env, "home.recents", recents);
  useSurface(env, "store.madeByYou", shelf("made"));
  useSurface(env, "store.featured", shelf("featured"));
  useSurface(env, "store.shared", shelf("shared"));
  useSurface(env, "toolbar.popover", popoverOpen ? auxiliary : null);
  useSurface(env, "viewer.comparison", comparisonView);
  useSurface(env, "timeline.top", timeline);
  if (revisionPanel) return revisionPanel;
  return (
    <div style={{ ...column, ...fill, background: t("colors.panel") }}>
      <div style={{ ...row, gap: 8, padding: panelInset, flexShrink: 0 }}>
        <div
          style={{
            ...row,
            ...fill,
            borderRadius: 7,
            paddingLeft: 8,
            background: surface,
          }}
        >
          <div
            metadata={{ symbol: "magnifyingglass" }}
            style={{ width: 13, height: 13, symbolSize: 12, color: meta.color }}
          />
          <Field
            id="filter"
            placeholder="Search comments"
            value={search}
            update={searchFor}
          />
        </div>
        <button
          id="filter-state"
          label={filterLabel}
          title={filterLabel}
          tabIndex={0}
          onClick={() => showResolved(!resolved)}
          style={{
            ...composerHit,
            borderRadius: t("metrics.inner_radius"),
            background: resolved ? t("colors.selected_fill") : "transparent",
          }}
        >
          <div
            metadata={{
              symbol: resolved
                ? "checkmark.circle.fill"
                : "line.3.horizontal.decrease.circle",
            }}
            style={{
              width: t("metrics.composer_symbol"),
              height: t("metrics.composer_symbol"),
              symbolSize: t("metrics.composer_symbol"),
              color: resolved ? accent : meta.color,
            }}
          />
        </button>
      </div>
      {editor && (
        <div
          style={{
            ...column,
            padding: panelInset,
            marginLeft: panelInset,
            marginRight: panelInset,
            marginBottom: panelInset,
            background: surface,
            borderRadius: 12,
            gap: 8,
            flexShrink: 0,
          }}
        >
          <div style={row}>
            <text style={{ ...meta, ...fill, color: accent }}>
              {"Reply to " +
                notes.find((n) => n.id === editor.reply)?.author +
                "  ·  " +
                timecode(editor.frame, fps)}
            </text>
          </div>
          <Field
            id="body"
            placeholder="Write a reply…"
            value={body}
            update={write}
            lines
          />
          <div style={{ ...row, justifyContent: "end", gap: 14 }}>
            <Button
              id="cancel"
              label="Cancel"
              click={() => compose(undefined)}
            />
            <Button
              id="post"
              label="Reply"
              click={reply}
              kind="primary"
              disabled={!body.trim()}
            />
          </div>
        </div>
      )}
      <div style={{ ...column, ...fill, overflow: "scroll", flexBasis: 0 }}>
        {!filtered.length && (
          <text style={{ ...meta, padding: 14 }}>
            {search
              ? "No matching comments"
              : resolved
                ? "No resolved comments"
                : "No open comments"}
          </text>
        )}
        {filtered.map((n) => {
          const ref: Reference = { kind: "comment", id: n.id },
            selected = active === n.id;
          return (
            <div key={n.id} style={{ ...column, flexShrink: 0 }}>
              <div style={rule} />
              <div
                style={{
                  ...row,
                  alignItems: "start",
                  background: selected ? surface : "transparent",
                }}
              >
                <div
                  style={{
                    width: 2,
                    alignSelf: "stretch",
                    background: selected ? t("colors.accent") : "transparent",
                  }}
                />
                <div
                  style={{
                    ...row,
                    justifyContent: "center",
                    width: 24,
                    height: 24,
                    borderRadius: 12,
                    marginTop: panelInset,
                    marginLeft: panelInset - 2,
                    background:
                      n.author === "Dana"
                        ? "#087CD9"
                        : n.author === "Rui"
                          ? "#218A68"
                          : "#4E6473",
                  }}
                >
                  <text style={{ ...strong, fontSize: 11, color: "#FFFFFF" }}>
                    {n.author[0]}
                  </text>
                </div>
                <div
                  style={{
                    ...column,
                    ...fill,
                    paddingLeft: 8,
                    paddingRight: panelInset,
                    paddingTop: panelInset,
                    paddingBottom: panelInset,
                    gap: 4,
                  }}
                >
                  <div style={{ ...row, gap: 8 }}>
                    <text style={strong}>{n.author}</text>
                    <text style={{ ...meta, ...fill }}>
                      {demo?.branches.find((b) => b.id === n.branchId)?.name ??
                        n.source}
                    </text>
                    <Button
                      id={"jump-" + n.id}
                      label={timecode(n.frame, fps)}
                      kind="chip"
                      click={() => jump(n)}
                    />
                  </div>
                  <text style={{ ...text, lineHeight: 19 }}>{n.text}</text>
                  {n.image &&
                    btn(
                      "capture-" + n.id,
                      "View capture",
                      () => web("/image/" + encodeURIComponent(n.image!)),
                      "accent",
                    )}
                  {n.files?.map((file, i) => (
                    <button
                      key={file.id}
                      id={"file-" + n.id + "-" + i}
                      label={file.name}
                      metadata={{ userGestureOnly: true }}
                      onClick={() =>
                        shared
                          ? web("/file/" + encodeURIComponent(file.id))
                          : void env.shell?.revealInFinder(file.id)
                      }
                      style={{ ...row, gap: 5 }}
                    >
                      <div
                        metadata={{ symbol: "paperclip" }}
                        style={{
                          width: 14,
                          height: 14,
                          symbolSize: 12,
                          color: accent,
                        }}
                      />
                      <text
                        style={{
                          ...meta,
                          ...fill,
                          whiteSpace: "nowrap",
                          textOverflow: "ellipsis",
                          color: accent,
                        }}
                      >
                        {file.name}
                      </text>
                    </button>
                  ))}
                  {n.replies?.map((reply, i) => (
                    <text key={i} style={{ ...meta, paddingTop: 3 }}>
                      You · {reply}
                    </text>
                  ))}
                  <div style={{ ...row, gap: 12 }}>
                    {!n.resolved && (
                      <Button
                        id={"reply-" + n.id}
                        label="Reply"
                        click={() => {
                          select(n.id);
                          compose({ reply: n.id, frame: n.frame });
                          write("");
                        }}
                        disabled={!!editor}
                      />
                    )}
                    <Button
                      id={"tag-" + n.id}
                      label="@ Add to prompt"
                      kind={selected ? "accent" : "plain"}
                      click={() => {
                        select(n.id);
                        void transfer(ref);
                      }}
                    />
                    <div style={fill} />
                    <button
                      id={"resolve-" + n.id}
                      label={n.resolved ? "Reopen" : "Resolve"}
                      title={n.resolved ? "Reopen" : "Resolve"}
                      tabIndex={0}
                      onClick={() =>
                        save(
                          notes.map((c) =>
                            c.id === n.id ? { ...n, resolved: !n.resolved } : c,
                          ),
                        )
                      }
                      disabled={!!editor}
                      style={{ ...composerHit, opacity: editor ? 0.45 : 1 }}
                    >
                      {symbol(
                        n.resolved
                          ? "arrow.uturn.backward.circle"
                          : "checkmark.circle",
                        16,
                      )}
                    </button>
                  </div>
                </div>
              </div>
            </div>
          );
        })}
      </div>
      {!editor && (
        <div
          style={{
            ...column,
            padding: t("metrics.text_padding"),
            gap: t("space.md"),
            flexShrink: 0,
          }}
        >
          {agentQuery !== undefined && (
            <div style={row}>
              <text style={{ ...strong, ...fill }}>Insert into Agent</text>
              <Button
                id="cancel-insert"
                label="Cancel"
                click={() => forAgent(undefined)}
              />
            </div>
          )}
          {choosing && (
            <div
              style={{
                ...column,
                background: surface,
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
                          label={referenceLabel(r, p, notes)}
                          onClick={() => toggle(r)}
                          style={{ ...row, padding: 5, gap: 10 }}
                        >
                          <text style={text}>
                            {referenceLabel(r, p, notes)}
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
                              : notes.find((n) => n.id === r.id)?.text}
                          </text>
                        </button>
                      ))}
                    </div>
                  )
                );
              })}
            </div>
          )}
          {agentQuery === undefined && (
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
                    onClick={() =>
                      attach(files.filter((a) => a.path !== f.path))
                    }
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
                        (referenceLabel(r, p, notes) ?? "Unavailable") +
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
                label="leave a comment"
                multiline
                metadata={{
                  placeholder: "leave a comment",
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
                      postComment(
                        typeof e.value === "string" ? e.value : draft,
                      ),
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
                  label="Capture Window"
                  title="Capture the window or drag over part of it, then mark it up"
                  tabIndex={0}
                  metadata={{
                    symbol: "composer.capture",
                    userGestureOnly: true,
                  }}
                  preventDefault={{ keydown: ["Enter", " "] }}
                  onClick={capture}
                  onKeyDown={(e) => {
                    if (
                      !e.repeat &&
                      !e.metaKey &&
                      !e.ctrlKey &&
                      !e.altKey &&
                      (e.key === "Enter" || e.key === " ")
                    )
                      void capture();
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
          )}
        </div>
      )}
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
          (await env.storage?.get<Note[]>(storageKey)) ?? initialNotes(p);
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
