import { useState } from "preact/hooks";
import { PopoverAnchor, ToolbarItem, token as t } from "../../src/components";
import type { Intent, TimelineFrame } from "./model";

const choices = [
  ["visibility", "Visibility"], ["solo", "Solo"], ["lock", "Lock"],
  ["effects", "Effects"], ["motionBlur", "Motion Blur"], ["threeD", "3D Layer"],
  ["parent", "Parent & Link"], ["label", "Label Color"],
  ["blendMode", "Blending Mode"], ["matte", "Track Matte"],
] as const;
export const defaultColumns = choices.slice(0, 7).map(([name]) => name);
const menu = {
  display: "flex", flexDirection: "column", background: t("colors.floating"),
  borderRadius: t("metrics.panel_radius"), borderWidth: t("metrics.border"),
  borderColor: t("colors.separator"), overflow: "visible",
};
type Item = { id: string; label: string; checked?: boolean; intent?: Intent; symbol?: string; shortcut?: string };
type Send = (intent: Intent) => unknown;

export function TimelineOptions({ frame, send }: { frame: TimelineFrame; send: Send }) {
  const [anchor, setAnchor] = useState<number>();
  const [sub, setSub] = useState(false);
  const [hover, setHover] = useState("");
  const [focus, setFocus] = useState("");
  const close = () => { setAnchor(undefined); setSub(false); setHover(""); setFocus(""); };
  const visible = frame.columns ?? defaultColumns;
  const options: (Item | null)[] = [
    { id: "layers", label: "Layers", checked: frame.mode === "Layers", intent: { type: "mode", mode: "Layers" } },
    { id: "tracks", label: "Tracks", checked: frame.mode === "Tracks", intent: { type: "mode", mode: "Tracks" } },
    null,
    { id: "columns", label: "Columns", symbol: "slider.horizontal.3" },
    { id: "graph", label: "Show Graph Editor", symbol: "chart.xyaxis.line", checked: frame.view !== "DopeSheet",
      shortcut: "⇧F3", intent: { type: "graph", shown: frame.view === "DopeSheet" } },
    null,
    { id: "snap", label: "Snap to Keyframes", checked: frame.snapping, intent: { type: "snap" } },
    null,
    { id: "reset", label: "Reset Timeline Layout", intent: { type: "columns", columns: null } },
  ];
  const columns: (Item | null)[] = choices.map(([id, label]) => {
    const checked = visible.includes(id);
    const next = checked ? visible.filter(v => v !== id) : [...visible, id];
    return { id, label, checked, intent: { type: "columns", columns: next } };
  });
  columns.splice(7, 0, null);
  const itemId = (id: string) => `timeline:option:${id}`;
  const choose = (item: Item) => {
    if (!item.intent) {
      setSub(true);
      setFocus("visibility");
      return;
    }
    close();
    send(item.intent);
  };
  const draw = (item: Item | null, i: number) => {
    if (!item) return <div key={i} id={itemId("separator-" + i)} role="presentation"
      style={{ height: t("metrics.border"), background: t("colors.separator"), marginLeft: t("space.md"), marginRight: t("space.md"), marginTop: t("space.xs"), marginBottom: t("space.xs") }} />;
    const branch = item.id === "columns";
    const hot = (branch && sub) || item.id === (hover || focus);
    const symbol = item.checked ? "checkmark" : item.symbol;
    return <div key={item.id} id={itemId(item.id)} role="button" label={item.label}
      tabIndex={0} aria-pressed={item.checked} aria-expanded={branch ? sub : undefined}
      onPointerEnter={() => { setHover(item.id); if (options.includes(item)) setSub(branch); }}
      onClick={(event) => { event.stopPropagation(); choose(item); }}
      style={{ display: "flex", flexDirection: "row", alignItems: "center", flexShrink: 0, minWidth: t("metrics.hit"), minHeight: t("metrics.hit"),
        paddingLeft: t("space.md"), paddingRight: t("space.md"), gap: t("metrics.gap"), borderRadius: t("metrics.control_radius"),
        ...(hot ? { background: t("colors.selected_fill") } : {}) }}>
      <div role="presentation" attr={symbol ? { symbol } : undefined}
        style={{ width: t("metrics.symbol_panel"), height: t("metrics.symbol_panel"), symbolSize: t("metrics.symbol_panel"),
          color: t(item.checked || (hot && branch) ? "colors.accent" : "colors.secondary") }} />
      <text style={{ flexGrow: 1, color: t("colors.text"), fontSize: t("typography.body"), whiteSpace: "nowrap" }}>{item.label}</text>
      {branch && <div role="presentation" attr={{symbol:"chevron.right"}} style={{width:t("metrics.symbol_inline"),height:t("metrics.symbol_inline"),symbolSize:t("metrics.symbol_inline"),color:t("colors.secondary")}} />}
      {item.shortcut && <text style={{ color: t("colors.secondary"), fontSize: t("typography.minimum") }}>{item.shortcut}</text>}
    </div>;
  };
  return <>
    <ToolbarItem id="timeline:options" label="Timeline Options" title="Timeline Options"
      metadata={{ requiredSymbol: "ellipsis" }} aria-haspopup="dialog" aria-expanded={anchor !== undefined}
      active={anchor !== undefined} onClick={(e) => { e.stopPropagation(); if (anchor === undefined) setAnchor(e.currentTarget); else close(); }} />
    {anchor !== undefined && <PopoverAnchor id="timeline:options-menu" label="Timeline Options" anchor={anchor} open onClose={close}
      style={{position:"relative"}} focusRequest={itemId(focus || "layers")}
      onKeyDown={(e) => {
        const list = (sub ? columns : options).filter((v): v is Item => !!v);
        const index = list.findIndex(v => v.id === (hover || focus || "layers"));
        if (e.key === "ArrowDown" || e.key === "ArrowUp") {
          setHover(""); setFocus(list[(index + (e.key === "ArrowDown" ? 1 : -1) + list.length) % list.length]!.id);
        } else if (e.key === "ArrowLeft" && sub) {
          setHover(""); setSub(false); setFocus("columns");
        } else if (e.key === "ArrowRight" && list[index]?.id === "columns") {
          setHover(""); setSub(true); setFocus("visibility");
        } else if ((e.key === "Enter" || e.key === " ") && list[index]) choose(list[index]!);
        else return;
        e.stopPropagation();
      }}>
      <div id="timeline:main-menu" style={{ ...menu, position:"absolute" }}>{options.map(draw)}</div>
      {sub && <div id="timeline:columns-menu" role="group" label="Columns" style={{ ...menu, position: "absolute" }}>
        {columns.map(draw)}
      </div>}
    </PopoverAnchor>}
  </>;
}
