import { createContext } from "preact";
import { useContext, useLayoutEffect, useRef, useState } from "preact/hooks";
import { token as t } from "../../src/components";
import type { SurfaceEvent } from "../../src/protocol";
import type { Action, NativeFacts, Snapshot } from "./contract";
import type { Citation } from "./citations";
import { mention, type ReviewOptions } from "./review";
import { slashCopy } from "./present";

export const References = createContext<ReviewOptions | undefined>(undefined);
const row = { display: "flex", flexDirection: "row", alignItems: "center" };
const ellipsis = {
  minWidth: 0,
  whiteSpace: "nowrap",
  textOverflow: "ellipsis",
  overflow: "hidden",
};
const teal = t("colors.viewer_guide");

// A tagged layer or comment, sized as a token in the prompt's own line:
// who (or which layer), when, then as much of the comment as fits.
export function ReferenceTag({
  quote,
  remove,
}: {
  key?: string | number;
  quote: Citation;
  remove?: () => void;
}) {
  const ref = quote.review!;
  const layer = ref.kind === "layer";
  const words = quote.text.replace(/\s+/g, " ").trim();
  const label = layer
    ? "Layer " + words
    : ref.author + " at " + ref.time + ": " + words;
  const tone = layer ? t("colors.channel_blue") : teal;
  const size = t("typography.minimum");
  return (
    <div
      role="group"
      label={label}
      title={label}
      style={{
        ...row,
        flexShrink: 1,
        minWidth: 0,
        maxWidth: t("metrics.popover_width"),
        height: t("metrics.hit"),
        gap: t("space.xs"),
        paddingLeft: t("space.hair"),
        paddingRight: t(remove ? "space.hair" : "space.md"),
        borderRadius: t("metrics.group_radius"),
        background: t("colors.fill"),
      }}
    >
      <div
        style={{
          ...row,
          justifyContent: "center",
          width: t("metrics.chooser_mark"),
          height: t("metrics.chooser_mark"),
          borderRadius: t("metrics.control_radius"),
          background: tone,
          flexShrink: 0,
        }}
      >
        {layer ? (
          <div
            metadata={{ symbol: "square.3.layers.3d" }}
            style={{
              width: t("metrics.symbol_inline"),
              height: t("metrics.symbol_inline"),
              symbolSize: t("metrics.symbol_inline"),
              color: t("colors.white"),
            }}
          />
        ) : (
          <text
            style={{
              fontSize: size,
              fontWeight: t("typography.display_weight"),
              color: t("colors.white"),
            }}
          >
            {Array.from(ref.author || "?")[0]}
          </text>
        )}
      </div>
      <text
        style={{
          ...ellipsis,
          flexShrink: layer ? 1 : 0,
          ...(layer ? {} : { maxWidth: t("metrics.panel_least") }),
          fontSize: size,
          fontWeight: t("typography.medium_weight"),
          color: t("colors.text"),
        }}
      >
        {layer ? words : ref.author}
      </text>
      {!layer && (
        <text style={{ fontSize: size, color: tone, flexShrink: 0 }}>
          {ref.time}
        </text>
      )}
      {!layer && (
        <text
          style={{
            ...ellipsis,
            flexShrink: 1,
            fontSize: size,
            color: t("colors.secondary"),
          }}
        >
          {words}
        </text>
      )}
      {remove && (
        <button
          title="Remove reference"
          label={"Remove " + label}
          onClick={remove}
          tabIndex={0}
          metadata={{
            symbol: "xmark",
            hoverGroup: true,
            hoverStyle: { background: t("colors.hover") },
          }}
          style={{
            ...row,
            justifyContent: "center",
            minWidth: t("metrics.hit"),
            minHeight: t("metrics.hit"),
            flexShrink: 0,
            borderRadius: t("metrics.group_radius"),
            symbolSize: t("metrics.symbol_inline"),
            color: t("colors.secondary"),
          }}
        />
      )}
    </div>
  );
}

type Choice = {
  id: string;
  label: string;
  detail: string;
  icon?: string;
  color?: ReturnType<typeof t>;
  pick: () => void;
};

export function useCompletions(
  s: Snapshot,
  n: NativeFacts,
  send: (a: Action) => unknown,
) {
  const source = useContext(References);
  const text = s.draft.text;
  const query = source ? mention(text)?.toLowerCase() : undefined;
  const [dismissed, dismiss] = useState<string>();
  const [cursor, setCursor] = useState(0);
  const base = useRef<string | undefined>(undefined);
  useLayoutEffect(() => {
    setCursor(0);
    dismiss(undefined);
  }, [text]);
  const choices: Choice[] = [];
  if (s.slash.visible) {
    for (const c of s.slash.choices) {
      const copy = n.slashCopy[c.id] ?? slashCopy(c.id, c.value, s);
      choices.push({
        id: c.id,
        label: copy.label,
        detail: copy.description,
        pick: () => send({ type: "chooseSlash", id: c.id }),
      });
    }
  } else if (source && query !== undefined) {
    for (const r of source.items) {
      const label = r.kind === "comment" ? r.author + " · " + r.time : r.text;
      const detail = r.kind === "comment" ? r.text : r.detail;
      if (!(label + " " + detail).toLowerCase().includes(query)) continue;
      choices.push({
        id: r.kind + "-" + r.id,
        label,
        detail,
        icon:
          r.kind === "comment"
            ? "bubble.left"
            : r.detail === "text"
              ? "textformat"
              : r.detail === "image"
                ? "photo"
                : "square.3.layers.3d",
        color:
          r.kind === "comment"
            ? teal
            : r.detail === "text"
              ? t("colors.accent")
              : t("colors.channel_blue"),
        pick: () => source.select(r, text),
      });
    }
  }
  const open = dismissed !== text && choices.length > 0;
  const active = Math.min(cursor, choices.length - 1);
  const pick = (choice: Choice) => {
    base.current = text;
    dismiss(text);
    choice.pick();
  };
  const keyboard = (e: SurfaceEvent) => {
    if (
      !open ||
      e.composing ||
      e.shiftKey ||
      e.metaKey ||
      e.altKey ||
      e.ctrlKey
    )
      return false;
    if (e.key === "Escape") {
      dismiss(text);
      return true;
    }
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      setCursor(
        (active + choices.length + (e.key === "ArrowDown" ? 1 : -1)) %
          choices.length,
      );
      return true;
    }
    if (e.key !== "Enter" && e.key !== "Tab") return false;
    if (typeof e.value === "string" && e.value !== text) return true;
    if (!e.repeat) pick(choices[active]!);
    return true;
  };
  // A page of results follows keyboard navigation. Mouse users can also scroll the full list.
  const first = Math.floor(Math.max(0, active) / 7) * 7;
  // A scroller grows into any spare height, so the surface is a box around it
  // that takes its rows' height: few matches leave no empty band below them.
  const list = open ? (
    <div
      style={{
        display: "flex",
        flexDirection: "column",
        flexShrink: 1,
        minHeight: t("metrics.control"),
        marginLeft: t("space.xl"),
        marginRight: t("space.xl"),
        // Clear of the prompt by the prompt's own inset from the panel edge.
        marginBottom: t("space.md"),
        borderRadius: t("metrics.panel_radius"),
        background: t("colors.floating"),
      }}
    >
      <div
        key={"options-" + first}
        role="listbox"
        label={s.slash.visible ? "Commands" : "Layers and comments"}
        style={{
          display: "flex",
          flexDirection: "column",
          flexShrink: 1,
          minHeight: t("metrics.control"),
          overflow: "scroll",
          maxHeight: t("metrics.column_least"),
          padding: t("space.sm"),
        }}
      >
        {choices.slice(first).map((c, i) => (
          <button
            key={c.id}
            id={"completion-" + c.id}
            role="option"
            aria-selected={first + i === active}
            label={c.label}
            title={c.detail}
            onClick={() => pick(c)}
            metadata={{ hoverGroup: true, hoverStyle: { background: "#483024" } }}
            style={{
              ...row,
              flexShrink: 0,
              paddingLeft: t("space.md"),
              paddingRight: t("space.md"),
              height: t("metrics.control"),
              minHeight: t("metrics.hit"),
              minWidth: t("metrics.hit"),
              gap: t("space.md"),
              borderRadius: t("metrics.inner_radius"),
              ...(first + i === active
                ? { background: t("colors.selected_fill") }
                : {}),
            }}
          >
            {c.icon && (
              <div
                metadata={{ symbol: c.icon }}
                style={{
                  width: t("space.xl"),
                  height: t("space.xl"),
                  symbolSize: t("metrics.symbol_panel"),
                  color: c.color!,
                  flexShrink: 0,
                }}
              />
            )}
            <text
              style={{
                ...ellipsis,
                maxWidth: t("metrics.value_column"),
                fontSize: t("typography.body"),
                color: t("colors.text"),
                fontWeight: t("typography.medium_weight"),
              }}
            >
              {c.label}
            </text>
            <text
              style={{
                ...ellipsis,
                flexGrow: 1,
                flexShrink: 1,
                fontSize: t("typography.body"),
                color: t("colors.secondary"),
              }}
            >
              {c.detail.replace(/\s+/g, " ")}
            </text>
          </button>
        ))}
      </div>
    </div>
  ) : null;
  return {
    list,
    keyboard,
    onEdit: () => {
      base.current = undefined;
    },
    metadata: {
      ...(open ? { completionOpen: true } : {}),
      ...(base.current ? { completionBase: base.current } : {}),
    },
  };
}
