// Extracted from v1.2.0 apps/desktop/src/renderer/src/layout/model.ts.
import { SIDE_DOCKS } from "./side-scroll";
/* `bottom` is the one row dock: it spans under every column except `right`,
   so its `size` is a height rather than a width. */
const DOCK_ORDER = { left: 0, center: 1, bottom: 1.5, right: 2 };
export const defaultDockSize = (id) =>
  id === "right" || id === "bottom" ? 300 : 250;
const SET_HEIGHT_PANEL_DEFAULTS = Object.freeze({ agent: 350 });
/** Prefer a saved pixel height when another panel can fill the dock.
 * Keep that height even while the panel temporarily fills a column alone. */
export function keepPanelAtSetHeight(spec) {
  const fallback = SET_HEIGHT_PANEL_DEFAULTS[spec.id];
  if (!fallback) return false;
  spec.size = spec.size || fallback;
  delete spec.flex;
  return true;
}
export const eachDock = (ws, fn) => {
  ws.layout.docks.forEach(fn);
};
export const hasPanel = (ws, id) =>
  ws.layout.docks.some((dock) => dock.panels.some((panel) => panel.id === id));
export function ensureDockFill(dock) {
  if (!dock?.panels.length) return dock;
  for (const panel of dock.panels) keepPanelAtSetHeight(panel);
  if (!dock.panels.some((panel) => panel.flex)) {
    const fill =
      [...dock.panels]
        .reverse()
        .find((panel) => !SET_HEIGHT_PANEL_DEFAULTS[panel.id]) ??
      dock.panels.at(-1);
    fill.flex = true;
  }
  return dock;
}
export function removePanel(ws, id) {
  eachDock(ws, (dock) => {
    dock.panels = dock.panels.filter((panel) => panel.id !== id);
    ensureDockFill(dock);
  });
}
export function ensureDock(ws, id) {
  let dock = ws.layout.docks.find((item) => item.id === id);
  if (dock) return dock;
  dock = { id, panels: [] };
  if (id === "center") dock.flex = true;
  else dock.size = defaultDockSize(id);
  const order = DOCK_ORDER[id] ?? 3;
  const index = ws.layout.docks.findIndex(
    (item) => (DOCK_ORDER[item.id] ?? 3) > order,
  );
  ws.layout.docks.splice(index < 0 ? ws.layout.docks.length : index, 0, dock);
  return dock;
}
export function hidePanel(ws, id) {
  if (id === "viewer") return false;
  const found = findPanel(ws, id);
  if (!found) return false;
  const index = found.dock.panels.indexOf(found.spec);
  ws.hiddenPanels = (ws.hiddenPanels ?? []).filter((item) => item.id !== id);
  ws.hiddenPanels.push({
    id,
    dockId: found.dock.id,
    index,
    dockIndex: ws.layout.docks.indexOf(found.dock),
    spec: { ...found.spec },
    dock: { id: found.dock.id, size: found.dock.size, flex: found.dock.flex },
  });
  found.dock.panels.splice(index, 1);
  ensureDockFill(found.dock);
  return true;
}
export function restorePanel(ws, id) {
  const hidden = (ws.hiddenPanels ?? []).find((item) => item.id === id);
  if (!hidden) return false;
  if (hasPanel(ws, id)) {
    ws.hiddenPanels = (ws.hiddenPanels ?? []).filter((item) => item.id !== id);
    return true;
  }
  let dock = ws.layout.docks.find((item) => item.id === hidden.dockId);
  if (!dock) {
    dock = { id: hidden.dockId, panels: [] };
    if (hidden.dock?.size) dock.size = hidden.dock.size;
    if (hidden.dock?.flex) dock.flex = true;
    const dockIndex = Math.max(
      0,
      Math.min(
        hidden.dockIndex ?? ws.layout.docks.length,
        ws.layout.docks.length,
      ),
    );
    ws.layout.docks.splice(dockIndex, 0, dock);
  }
  const index = Math.max(0, Math.min(hidden.index, dock.panels.length));
  dock.panels.splice(index, 0, { ...hidden.spec, id });
  ensureDockFill(dock);
  ws.hiddenPanels = (ws.hiddenPanels ?? []).filter((item) => item.id !== id);
  return true;
}
export function findPanel(ws, id) {
  for (const dock of ws.layout.docks) {
    const spec = dock.panels.find((panel) => panel.id === id);
    if (spec) return { dock, spec };
  }
  return null;
}
export function addPanel(ws, id, dockId) {
  removePanel(ws, id);
  ws.hiddenPanels = (ws.hiddenPanels ?? []).filter((item) => item.id !== id);
  const dock = ensureDock(ws, dockId || "right");
  const spec = { id, flex: dock.panels.length === 0 };
  keepPanelAtSetHeight(spec);
  dock.panels.push(spec);
  ensureDockFill(dock);
  if (dock.hidden) dock.hidden = false;
}
export function insertPanel(ws, spec, dockId, index) {
  const dock = ensureDock(ws, dockId || "center");
  const clean = { id: spec.id };
  if (spec.size) clean.size = spec.size;
  if (spec.flex) clean.flex = true;
  keepPanelAtSetHeight(clean);
  const insertion =
    index == null
      ? dock.panels.length
      : Math.max(0, Math.min(index, dock.panels.length));
  dock.panels.splice(insertion, 0, clean);
  ensureDockFill(dock);
  if (dock.hidden) dock.hidden = false;
}
export function movePanel(ws, id, dockId) {
  const found = findPanel(ws, id);
  if (!found || found.dock.id === dockId) return false;
  const spec = { ...found.spec };
  removePanel(ws, id);
  insertPanel(ws, spec, dockId);
  ws.hiddenPanels = (ws.hiddenPanels ?? []).filter((item) => item.id !== id);
  return true;
}
/**
 * Floor a panel may shrink to in a dock column. Side columns scroll only when
 * their panels stop crushing, so this floor is what makes the overflow real —
 * and it must match `clampPanelHeight`'s, or a splitter drag would fight the
 * DOM minimum it is dragging against.
 *
 * In a side column a fluid panel stops at a usable height instead: the column
 * scrolls before Properties or Media crush into a sliver with its own tiny
 * scroller, which made the two scroll levels fight.
 */
export const SIDE_FLUID_MIN_HEIGHT = 200;
const isFluid = (spec, def) => !!(spec.flex || (!spec.size && !def.size));
export function panelMinHeight(
  spec,
  def = {},
  dockId,
  fluid = isFluid(spec, def),
) {
  const floor = Math.max(72, Number(spec.min ?? def.min) || 88);
  return SIDE_DOCKS.has(dockId ?? "") && fluid
    ? Math.max(floor, SIDE_FLUID_MIN_HEIGHT)
    : floor;
}
/* A side column scrolls, so its fluid panel fills spare height but never
   shrinks below its set height (or the floor): when the column overflows it
   keeps the length it was dragged to and the column scrolls instead. */
export function panelFlex(spec, def, dockId) {
  if (!isFluid(spec, def)) return `0 0 ${spec.size || def.size || 180}px`;
  if (!SIDE_DOCKS.has(dockId ?? "")) return "1 1 auto";
  return `1 0 ${Math.max(spec.size || 0, panelMinHeight(spec, def, dockId, true))}px`;
}
