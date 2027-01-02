import type { BuiltinEnv, Mounted } from "../../src/builtin";
import { token } from "../../src/components";
import type { SurfaceEvent } from "../../src/protocol";
import type { ComponentChildren } from "preact";

type Item = {
  id: string;
  side: string;
  text: string;
  tone: string;
  tooltip?: string;
  icon?: string;
  clickable: boolean;
  command: string;
};
export type StatusState = {
  visible: boolean;
  state?: string;
  offline?: string;
  protectedOffline?: boolean;
  dimensions?: string;
  rate?: string | null;
  workspace?: string;
  items: Item[];
  leadingMount?: { mode: "replace" | "append" | "prepend"; component: unknown };
  trailingMount?: {
    mode: "replace" | "append" | "prepend";
    component: unknown;
  };
  slots?: string[];
  chrome?: unknown;
  statusStyle?: unknown;
  workspaceStyle?: unknown;
};
const row = {
  display: "flex",
  flexDirection: "row",
  alignItems: "center",
  gap: token("metrics.gap"),
} as const;
const hover = {
  hoverGroup: true,
  hoverStyle: { background: token("colors.hover") },
};
const hitTarget = {
  minWidth: token("metrics.hit"),
  minHeight: token("metrics.hit"),
};
const compactButton = {
  ...row,
  ...hitTarget,
  flexShrink: 0,
  paddingLeft: token("metrics.gap"),
  paddingRight: token("metrics.gap"),
  height: token("metrics.hit"),
  borderRadius: token("metrics.control_radius"),
};
const quiet = {
  color: token("colors.muted"),
  fontSize: token("typography.minimum"),
};
const facts = {
  ...quiet,
  fontVariantNumeric: "tabular-nums",
  flexShrink: 0,
};
function Label({
  children,
  tone = "muted",
}: {
  children: ComponentChildren;
  tone?: string;
}) {
  const color = ["accent", "warning", "danger", "text"].includes(tone)
    ? tone
    : "muted";
  return (
    <text style={{ ...quiet, color: token(`colors.${color}`) }}>
      {children}
    </text>
  );
}
export function StatusBar({
  state,
  action,
}: {
  state: StatusState;
  action: (kind: string, event: SurfaceEvent, command?: string) => void;
}) {
  const items = (side: string) =>
    state.items
      .filter((item) => item.side === side)
      .map((item, i) => {
        const children = (
          <>
            {item.icon && (
              <div
                attr={{ symbol: item.icon }}
                style={{
                  symbolSize: token("metrics.symbol_inline"),
                  color: token(
                    `colors.${["accent", "warning", "danger"].includes(item.tone) ? item.tone : "muted"}`,
                  ),
                }}
              />
            )}
            <Label tone={item.tone}>{item.text}</Label>
          </>
        );
        const style = { ...row, flexShrink: 0, gap: token("space.xs") };
        const id = `status-item.${side}.${item.id}.${i}`;
        return item.clickable ? (
          <div
            key={i}
            id={id}
            role="button"
            tabIndex={0}
            label={item.tooltip ?? item.text}
            title={item.tooltip}
            style={{
              ...style,
              ...hitTarget,
              borderRadius: token("metrics.control_radius"),
            }}
            metadata={hover}
            onClick={(event) => action("command", event, item.command)}
            onKeyDown={(event) => {
              if (event.key === "Enter" || event.key === " ")
                action("command", event, item.command);
            }}
          >
            {children}
          </div>
        ) : (
          <div key={i} id={id} style={style}>
            {children}
          </div>
        );
      });
  const slot = (side: string) =>
    state.slots?.includes(`statusBar.${side}`) && (
      <div id={`statusBar.${side}`} />
    );
  const centered =
    state.items.some((item) => item.side === "center") ||
    state.slots?.includes("statusBar.center");
  return (
    <div
      role="status"
      label="Status"
      style={{ ...row, gap: token("metrics.inset") }}
    >
      <div style={{ ...row, flexGrow: 1, overflow: "hidden" }}>
        {state.leadingMount?.mode === "prepend" && (
          <div id="statusBar.leading" />
        )}
        {state.leadingMount?.mode !== "replace" && (
          <>
            {state.state && (
              <text
                style={{
                  ...quiet,
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                }}
              >
                {state.state}
              </text>
            )}
            {items("left")}
            {slot("left")}
          </>
        )}
        {state.leadingMount && state.leadingMount.mode !== "prepend" && (
          <div id="statusBar.leading" />
        )}
      </div>
      {centered && (
        <div style={row}>
          {items("center")}
          {slot("center")}
        </div>
      )}
      <div
        style={{
          ...row,
          ...(centered ? { flexGrow: 1 } : {}),
          justifyContent: "end",
        }}
      >
        {state.trailingMount?.mode === "prepend" && (
          <div id="statusBar.trailing" />
        )}
        {state.trailingMount?.mode !== "replace" && (
          <>
            {items("right")}
            {slot("right")}
            {state.offline && !state.protectedOffline && (
              <button
                id="status-alert"
                label={state.offline}
                style={compactButton}
                metadata={hover}
                onClick={(event) => action("offline", event)}
              >
                <Label tone="danger">{state.offline}</Label>
              </button>
            )}
            {state.dimensions && (
              <div
                style={{
                  display: "flex",
                  flexDirection: "row",
                  flexShrink: 0,
                }}
              >
                {/* The app writes the rate here itself while playing. */}
                {state.rate && (
                  <text id="status-rate" style={facts}>
                    {state.rate}
                  </text>
                )}
                <text style={facts}>
                  {state.dimensions.slice(state.rate?.length ?? 0)}
                </text>
              </div>
            )}
            {state.workspace && (
              <button
                id="status-workspace"
                label={`Workspace: ${state.workspace}`}
                tabIndex={2000}
                style={{ ...compactButton, gap: token("space.hair") }}
                metadata={hover}
                onClick={(event) => action("workspace", event)}
              >
                <Label tone="text">{state.workspace}</Label>
                <div
                  attr={{ symbol: "chevron.up.chevron.down" }}
                  style={{
                    symbolSize: token("metrics.status_workspace_symbol"),
                    color: token("colors.muted"),
                  }}
                />
              </button>
            )}
          </>
        )}
        {state.trailingMount && state.trailingMount.mode !== "prepend" && (
          <div id="statusBar.trailing" />
        )}
      </div>
    </div>
  );
}

export async function mount(env: BuiltinEnv): Promise<Mounted> {
  const root = env.root();
  let lastState = "";
  const refresh = async () => {
    const state = (env.native("chrome.statusBar") as StatusState | null) ?? {
      visible: true,
      items: [],
      state: "Ready",
    };
    const stamp = JSON.stringify(state);
    if (stamp === lastState) return;
    lastState = stamp;
    await root.render(
      <StatusBar
        state={state}
        action={(kind, event, command) => {
          void env
            .platform("chrome.statusBar.action", {
              kind,
              x: event.x ?? null,
              y: event.y ?? null,
              command,
            })
            .catch(env.report);
        }}
      />,
    );
  };
  await refresh();
  let pending: Promise<unknown> = Promise.resolve();
  return {
    root,
    refresh,
    publish: () => {
      pending = refresh().catch(env.report);
    },
    settle: () => pending,
    dispose: () => root.dispose(),
  };
}
