import { useState } from "preact/hooks";
import * as UI from "../../src/components";
import type { SurfaceEvent } from "../../src/protocol";

export interface Tab {
  id: string;
  name: string;
  active: boolean;
  showClose: boolean;
  kind?: "composition" | "group";
}
export type TabAction =
  | { type: "tab"; id: string; close: boolean }
  | { type: "tabMenu"; id: string; action: string }
  | { type: "tabContext"; id: string };
type Send = (intent: TabAction) => unknown;
const t = UI.token;
const line = {display:"flex", flexDirection:"row", alignItems:"center"};
/** One composition is the viewer's title; several are tabs, as a panel
 * stack's are. The reserved close slot never changes the label's width. */
function CompositionTab({
  tab,
  closable,
  send,
}: {
  key?: string;
  tab: Tab;
  closable: boolean;
  send: Send;
}) {
  const [hovered, setHovered] = useState(false);
  const context = (event: SurfaceEvent) => {
    event.stopPropagation();
    send({ type: "tabContext", id: tab.id });
  };
  return (
    <div
      id={`timeline:tab:${tab.id}`}
      label={tab.name}
      title={tab.name}
      metadata={{ compositionTab: true }}
      role="tab"
      tabIndex={tab.active ? 0 : -1}
      aria-selected={tab.active}
      onPointerEnter={() => setHovered(true)}
      onPointerLeave={() => setHovered(false)}
      onPointerDown={(event) => {
        if (event.button === 2 || (event.button === 0 && event.ctrlKey))
          context(event);
      }}
      onClick={(event) => {
        event.stopPropagation();
        if (
          !event.ctrlKey &&
          (event.button === undefined || event.button === 0)
        )
          send({ type: "tab", id: tab.id, close: false });
      }}
      onKeyDown={(event) => {
        if (event.target !== event.currentTarget) return;
        if (event.key === "Enter" || event.key === " ") {
          event.stopPropagation();
          send({ type: "tab", id: tab.id, close: false });
        }
      }}
      style={{
        ...line,
        flexShrink: 0,
        height: t("metrics.comp_tab_height"),
        minHeight: t("metrics.comp_tab_height"),
        minWidth: t("metrics.comp_tab_height"),
        paddingLeft: t(closable ? "metrics.gap" : "space.xs"),
        paddingRight: t("space.xs"),
        gap: t("metrics.comp_tab_content_gap"),
        borderRadius: t("metrics.inner_radius"),
        color: t(tab.active ? "colors.text" : "colors.secondary"),
        fontSize: t("typography.body"),
        ...(closable
          ? tab.active && { background: t("colors.fill") }
          : { fontWeight: t("typography.semibold_weight") }),
      }}
    >
      {tab.kind === "group" && (
        <text label="" style={{ flexShrink: 0, color: t("colors.secondary"), paddingRight: t("space.xs") }}>›</text>
      )}
      <text
        style={{
          maxWidth: t("metrics.toolbar_title_width"),
          overflow: "hidden",
          textOverflow: "ellipsis",
          whiteSpace: "nowrap",
        }}
      >
        {tab.name}
      </text>
      {closable && (
        <UI.ToolbarItem
          id={`timeline:tab-close:${tab.id}`}
          label={`Close ${tab.name}`}
          title={`Close ${tab.name}`}
          tabIndex={-1}
          aria-hidden={!tab.active && !hovered}
          metadata={{
            requiredSymbol: "xmark",
            compositionTabClose: {
              tab: `timeline:tab:${tab.id}`,
              active: tab.active,
              visible: tab.active || hovered,
            },
          }}
          style={{
            width: t("metrics.comp_tab_close"),
            height: t("metrics.comp_tab_close"),
            minWidth: t("metrics.comp_tab_close"),
            minHeight: t("metrics.comp_tab_close"),
            paddingLeft: t("metrics.border"),
            paddingRight: t("metrics.border"),
            symbolSize: t("metrics.symbol_inline"),
            color: t("colors.muted"),
            borderRadius: t("radius.xs"),
          }}
          onPointerDown={(event) => {
            event.stopPropagation();
            if (event.button === 2 || event.ctrlKey) context(event);
          }}
          onClick={(event) => {
            event.stopPropagation();
            if (
              !event.ctrlKey &&
              (event.button === undefined || event.button === 0)
            )
              send({ type: "tab", id: tab.id, close: true });
          }}
        />
      )}
    </div>
  );
}
export function CompositionTabs({ tabs, send }: { tabs: Tab[]; send: Send }) {
  return (
      <div
        id="timeline:tabs"
        label="Open compositions"
        role="tablist"
        // Tabs sit centred in the bar at a control's height, clear of the
        // panel's top edge and of the row below.
        style={{
          ...line,
          minWidth: t("metrics.comp_tab_gap"),
          flexGrow: 0,
          flexShrink: 1,
          overflow: "scroll",
          gap: t("metrics.comp_tab_gap"),
        }}
      >
        {
          tabs.map((tab) => (
            <CompositionTab
              key={tab.id}
              tab={tab}
              closable={
                tab.kind === "group" ||
                tabs.filter((item) => item.kind !== "group").length > 1
              }
              send={send}
            />
          ))}
      </div>
  );
}
