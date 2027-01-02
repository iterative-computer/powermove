import { CompositionTabs, type TabAction, type Tab } from "./tabs";
import { showsFlyHint } from "./contract";
import { useEffect, useLayoutEffect, useState } from "preact/hooks";
import {
  EmptyState,
  PopUpButton,
  PushButton,
  SegmentedControl,
  ToolbarItem,
  token,
} from "../../src/components";
import type { SurfaceProps } from "../../src/jsx-runtime";
import type { Json } from "../../src/protocol";
import {
  channelViews,
  effectiveResolution,
  percent,
  resolutionTitle,
  resolutions,
  studioResolutions,
  zoomPresets,
  zoomTitle,
  type ViewerSnapshot,
} from "./contract";
import { here } from "../../src/ui";

export interface ViewerActions {
  /** Pop-up writes are handled once by the native binding adapter. This callback
   * is for worker/headless change delivery; native hosts must not echo a write. */
  drive: (element: string, argument?: Json) => void;
  open: () => void;
  tabMenu?: (id: string, canClose: boolean, group: boolean) => Promise<string | null>;
  tabSettings?: (id: string) => void;
  /** Runs one of the app's commands (`play`, `gotoStart`, `toggleLoop`…). */
  command: (name: string) => void;
}
const popupStyle: SurfaceProps["style"] = {
  background: null,
  height: token("metrics.field"),
  color: token("colors.secondary"),
  fontSize: token("typography.body"),
  borderRadius: token("metrics.control_radius"),
};
const target = {
  minWidth: token("metrics.hit"),
  minHeight: token("metrics.hit"),
};

const row = {
  display: "flex",
  flexDirection: "row",
  alignItems: "center",
} as const;
/** As wide as zoom and resolution are, and channels: beside the switch to a
 * review link they keep it, and with as much before it that stands in the
 * middle. */
const POPUPS = 128;
const CHANNELS = 64;
/** What else stands in the bar: its ends and gaps, Camera | Viewport in words
 * and as symbols, the least of a name worth showing, the transport with its
 * time, and the switch to a review link. Of the pop-ups the zoom has this much. */
const ENDS = 32;
const SWITCH = 160;
const SYMBOLS = 90;
const NAME = 48;
const ZOOM = 76;
const TRANSPORT = 250;
const REVIEW = 150;
const pathRow = {
  ...row,
  minWidth: 0,
  flexShrink: 1,
  overflow: "hidden",
  gap: token("metrics.gap"),
} as const;

/** Let each name give way within its own slot. The separator stays outside
 * the label so a long name cannot cover it or the next navigation target. */
function Breadcrumb({
  id,
  label,
  separator,
  onOpen,
}: {
  key?: string;
  id: string;
  label: string;
  separator: boolean;
  onOpen?: () => void;
}) {
  const props = {
    id,
    label,
    title: label,
    metadata: { tooltipWhenTruncated: true },
  };
  const style = {
    flexShrink: 1,
    overflow: "hidden",
    whiteSpace: "nowrap",
    textOverflow: "ellipsis",
    fontSize: token("typography.body"),
  } as const;
  return (
    <>
      {separator && (
        <text label="" style={{ flexShrink: 0 }}>›</text>
      )}
      {onOpen ? (
        <ToolbarItem
          {...props}
          style={{
            ...style,
            justifyContent: "start",
            color: token("colors.muted"),
          }}
          onClick={onOpen}
        >
          {label}
        </ToolbarItem>
      ) : (
        <text
          {...props}
          style={{
            ...style,
            minWidth: 0,
            color: token("colors.text"),
            fontWeight: token("typography.medium_weight"),
          }}
        >
          {label}
        </text>
      )}
    </>
  );
}
/** The transport, the app's own commands: the same Play the timeline's header
 * and the Space bar run, so either shows the other's state at once. */
const transportButtons = [
  {
    id: "gotoStart",
    label: "Go to Start",
    symbol: "backward.end.fill",
    key: "Home",
  },
  {
    id: "prevFrame",
    label: "Previous Frame",
    symbol: "backward.frame.fill",
    key: "←",
  },
  { id: "play", label: "Play", symbol: "play.fill", key: "Space" },
  {
    id: "nextFrame",
    label: "Next Frame",
    symbol: "forward.frame.fill",
    key: "→",
  },
  { id: "gotoEnd", label: "Go to End", symbol: "forward.end.fill", key: "End" },
] as const;
function Transport({
  playing,
  looping,
  command,
}: {
  playing: boolean;
  looping: boolean;
  command: (name: string) => void;
}) {
  return (
    <div id="viewer.transport" role="group" label="Transport" style={row}>
      {transportButtons.map((b) => {
        const play = b.id === "play";
        const label = play && playing ? "Pause" : b.label;
        return (
          <ToolbarItem
            key={b.id}
            id={`viewer.transport.${b.id}`}
            label={label}
            title={`${label} (${b.key})`}
            metadata={{ symbol: play && playing ? "pause.fill" : b.symbol }}
            style={{
              ...target,
              symbolSize: token("metrics.symbol_panel"),
              color: token(play ? "colors.text" : "colors.secondary"),
            }}
            onClick={() => command(b.id)}
          />
        );
      })}
      <ToolbarItem
        id="viewer.transport.loop"
        label="Loop Playback"
        title="Loop Playback"
        active={looping}
        metadata={{ symbol: "repeat" }}
        style={{ ...target, symbolSize: token("metrics.symbol_panel") }}
        onClick={() => command("toggleLoop")}
      />
    </div>
  );
}

type Studio = NonNullable<NonNullable<ViewerSnapshot["model"]>["studio"]>;

// Mount once per job. Fast frames never paint a badge, and removing the job
// cancels the delay even when the renderer skips all sample reports.
function RenderStatus({
  job,
  progress,
}: {
  key?: number;
  job: NonNullable<Studio["render"]>;
  progress: Studio["refine"];
}) {
  const [visible, setVisible] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setVisible(true), 300);
    return () => clearTimeout(timer);
  }, []);
  if (!visible) return null;

  const sampling = progress?.stage === "sampling" && progress.samplesTarget > 0;
  const stage = sampling
    ? "Refining"
    : progress?.stage === "denoising"
      ? "Reducing noise"
      : "Rendering preview";
  const detail = sampling
    ? `${progress.samplesDone} / ${progress.samplesTarget} samples`
    : `${job.width} × ${job.height}`;
  return (
    <div
      id="viewer.studio.status"
      role="status"
      label={`${stage}, ${detail}`}
      style={{
        ...row,
        position: "absolute",
        right: token("metrics.inset"),
        bottom: token("metrics.inset"),
        height: token("metrics.field"),
        gap: token("metrics.gap"),
        paddingLeft: token("metrics.inset"),
        paddingRight: token("metrics.inset"),
        background: token("colors.floating"),
        borderRadius: token("metrics.pill_radius"),
      }}
    >
      <div
        style={{
          width: token("metrics.gap"),
          height: token("metrics.gap"),
          borderRadius: token("metrics.inner_radius"),
          background: token("colors.accent"),
        }}
      />
      <text style={{ color: token("colors.text"), fontSize: token("typography.body"), whiteSpace: "nowrap" }}>
        {stage}
      </text>
      <text
        style={{
          color: token("colors.secondary"),
          fontSize: token("typography.body"),
          fontVariantNumeric: "tabular-nums",
          whiteSpace: "nowrap",
        }}
      >
        {detail}
      </text>
    </div>
  );
}

/** Built-in viewer v4 worker tree. Unsupported media/gizmo/overlay visuals stay
 * neutral placeholders; metadata is inspection data, never a rendering recipe.
 * All output is provisional until Opus review. See README for exact section gates.
 */
/** Keep open compositions stable as the active composition changes.
 * Names and focused group ancestry always come from the viewer snapshot. */
function OpenCompositions({ model, actions, shown }: {
  model: NonNullable<ViewerSnapshot["model"]>; actions: ViewerActions; shown: boolean;
}) {
  const active = model.composition ?? "root";
  const [opened, setOpened] = useState([active]);
  const names = new Map(model.compositions?.map(c => [c.id, c.name]));
  const ids = opened.filter(id => id === active || names.has(id));
  if (!ids.includes(active)) ids.push(active);
  // Reconcile once per navigation. A tab being closed must stay closed
  // while the host is still publishing the next active composition.
  useLayoutEffect(() => {
    setOpened(previous => {
      const next = previous.filter(id => id === active || names.has(id));
      if (!next.includes(active)) next.push(active);
      return next.length === previous.length && next.every((id, i) => id === previous[i]) ? previous : next;
    });
  }, [active]);
  const groups = model.focusedGroups ?? [];
  const tabs: Tab[] = ids.flatMap((id): Tab[] => [
    { id, name: names.get(id) || (id === active ? model.name : "Composition"),
      active: id === active && !groups.length, showClose: ids.length > 1 },
    ...(id === active ? groups.map((g, i) => ({
      id: "group:" + g.id, name: g.name, kind: "group" as const,
      active: i === groups.length - 1, showClose: true,
    })) : []),
  ]);
  const activate = (id: string) => {
    if (id !== active) actions.drive("viewer.composition.open", id);
    else if (groups.length) actions.drive("viewer.group.focus", null);
  };
  const send = async (intent: TabAction) => {
    if (intent.type !== "tab" && intent.type !== "tabMenu" && intent.type !== "tabContext") return;
    const id = intent.id;
    const group = id.startsWith("group:");
    const action = intent.type === "tabContext" ? await actions.tabMenu?.(id, ids.length > 1, group)
      : intent.type === "tabMenu" ? intent.action : intent.close ? "close" : "open";
    if (!action) return;
    if (group) {
      const index = groups.findIndex(g => "group:" + g.id === id);
      if (index >= 0) actions.drive("viewer.group.focus", groups[index - (action === "close" ? 1 : 0)]?.id ?? null);
    } else if (action === "new") actions.command("newComposition");
    else if (action === "settings") actions.tabSettings?.(id);
    else if (action === "open") activate(id);
    else if (action === "closeOthers") { setOpened([id]); activate(id); }
    else if (action === "close" && ids.length > 1) {
      const remaining = ids.filter(other => other !== id);
      if (active === id) activate(remaining[Math.min(ids.indexOf(id), remaining.length - 1)]!);
      setOpened(remaining);
    }
  };
  // What is open stays so while there is no room to show it.
  return shown ? <CompositionTabs tabs={tabs} send={send} /> : null;
}

export function ViewerPanel({
  state,
  actions,
}: {
  state: ViewerSnapshot;
  actions: ViewerActions;
}) {
  const m = state.model;
  const source = state.host.source;
  const transport = state.host.transport;
  if (!m)
    return (
      <div id="viewer" role="group" label="Viewer">
        <EmptyState
          label="No Composition"
          explanation="Open a project to start editing."
          symbol="film"
          action={
            // The state's one action: the real push button.
            <PushButton id="viewer.open" label="Open…" onClick={actions.open} />
          }
        />
      </div>
    );
  // 3D compositions add no toolbar (3d-studio.md §2): looking around is the
  // viewer's own gesture. While away from the shot the stage is the editor
  // view: the zoom slot names it, and one control, top-left, returns.
  const showTabs = !!actions.tabMenu && !source && !transport;
  const hasPath = !showTabs && !source && !!(m.trail?.ids.length || m.focusedGroups?.length);
  const free = !source && m.studio?.look === "free";
  const zoomValue = m.fit ? "fit" : m.shownZoom;
  // The native pop-up shows its selected row, so Fit names its zoom.
  const zoomOptions = [
    { v: "fit", label: m.fit ? zoomTitle(m) : "Fit" },
    ...zoomPresets.map((v) => ({ v, label: `${percent(v)}%` })),
    ...[
      ["viewer.zoom.in", "Zoom In"],
      ["viewer.zoom.out", "Zoom Out"],
      ["actual", "Actual Size"],
      ["viewer.fit", "Fit Composition"],
    ].map(([v, label]) => ({ v, label })),
  ];
  const effective = effectiveResolution(m);
  const scene = m.studio?.hasScene;
  const options = scene ? studioResolutions : resolutions;
  const quality = scene && m.quality !== "1" ? "auto" : m.quality;
  const previewTitle = !scene
    ? "Preview Resolution"
    : quality === "1"
      ? "Full Quality uses export settings. Playback may be slower."
      : `Auto adjusts detail during motion and restores full quality when paused.${effective ? ` Current resolution ${effective}.` : ""}`;
  const spoken = (text: string) => text.replace(/ %$/, " percent");
  // D3: an unnamed composition is spoken as "Untitled Composition"; the authored
  // empty name is never rewritten.
  const value = `${m.name || "Untitled Composition"}, ${percent(m.shownZoom)} percent, ${effective ? `${spoken(effective)} resolution, ` : ""}${m.selectionCount} ${m.selectionCount === 1 ? "layer" : "layers"} selected`;
  // The same two pop-ups (same ids) live in the docked bar or, in Focus and
  // full screen, in the ViewerOverlay capsule (viewer-chrome.md §2 Overlay),
  // so keyboard focus follows them across presentations (design review D5).
  const channels = state.host.channels ?? "viewer.showRGB";
  const showChannels = !showTabs || channels !== "viewer.showRGB";
  const beside = showChannels ? POPUPS + CHANNELS : POPUPS;
  // In a narrow viewer the switch shows symbols, then the composition's name
  // goes, then the zoom, which the View menu has too.
  const room = source ? undefined : m.studio?.width;
  const gives = state.host.review || room !== undefined;
  const least = ENDS + SYMBOLS + beside + (transport ? TRANSPORT : 0) + (state.host.review ? REVIEW : 0);
  const symbols = room !== undefined && room < least - SYMBOLS + SWITCH + NAME;
  const named = room === undefined || room >= least + NAME;
  const zooms = room === undefined || room >= least;
  const popups = (
    <>
      {showChannels && <PopUpButton
        id="viewer.channels"
        data-pm-variant="inline"
        binding="viewer.channels"
        label={`Channels, ${channelViews.find((c) => c.v === channels)?.label ?? "RGB"}`}
        title="Channels"
        value={channels}
        options={channelViews}
        style={popupStyle}
        onChange={(event) => {
          if (channelViews.some((c) => c.v === event.value))
            actions.command(String(event.value));
        }}
      >
        {channelViews.find((c) => c.v === channels)?.label ?? "RGB"}
      </PopUpButton>}
      {!zooms ? null : free ? (
        <text
          id="viewer.zoom"
          label="Editor View"
          style={{
            color: token("colors.text"),
            fontSize: token("typography.body"),
            whiteSpace: "nowrap",
          }}
        >
          Editor View
        </text>
      ) : (
        <PopUpButton
          id="viewer.zoom"
          data-pm-variant="inline"
          binding="viewer.zoom"
          label={`Zoom, ${m.fit ? "Fit, " : ""}${percent(m.shownZoom)} percent`}
          title="Zoom"
          value={zoomValue}
          display={zoomTitle(m)}
          widthSample="Fit (100%)"
          options={zoomOptions}
          style={popupStyle}
          onChange={(event) => {
            if (event.value === "fit") actions.drive("viewer.fit");
            else if (event.value === "actual") actions.drive("viewer.zoom", 1);
            else if (
              typeof event.value === "number" &&
              zoomPresets.includes(event.value as (typeof zoomPresets)[number])
            )
              actions.drive("viewer.zoom", event.value);
            else if (
              ["viewer.zoom.in", "viewer.zoom.out", "viewer.fit"].includes(
                String(event.value),
              )
            )
              actions.drive(String(event.value));
          }}
        >
          {zoomTitle(m)}
        </PopUpButton>
      )}
      <PopUpButton
        id="viewer.quality"
        data-pm-variant="inline"
        binding="viewer.quality"
        label={`Preview resolution, ${quality === "auto" ? `Auto${effective ? `, currently ${spoken(effective)}` : ""}` : resolutionTitle(m)}`}
        title={previewTitle}
        value={quality}
        options={options}
        style={popupStyle}
        onChange={(event) => {
          if (options.some((o) => o.v === event.value))
            actions.drive("viewer.quality", event.value);
        }}
      >
        {resolutionTitle(m)}
      </PopUpButton>
    </>
  );
  const studio = m.studio;
  const capsule =
    !source && !transport?.playing && !state.host.frame.failed &&
    studio?.tier === "refine" && studio.hasScene !== false &&
    !studio.fly && studio.render && studio.refine?.stage !== "complete" ? (
      <RenderStatus key={studio.render.id} job={studio.render} progress={studio.refine} />
    ) : null;
  // Camera | Viewport, the bar's leading control: the composition as shot,
  // or the 3D scene's editor view (the same switch as View camera and looking around).
  // Only compositions with a 3D scene need this control.
  const dimension = source || !m.studio ? null : (
    <SegmentedControl
      id="viewer.dimension"
      label="View"
      value={free ? "3d" : "2d"}
      options={[
        {
          id: "2d",
          label: "Camera",
          ...(symbols ? { symbol: "camera" } : {}),
          help: "The composition, as its camera sees it.",
        },
        {
          id: "3d",
          label: "Viewport",
          ...(symbols ? { symbol: "cube" } : {}),
          ...(m.studio
            ? {
                help: "The 3D scene: look around and frame it without moving the camera.",
              }
            : { title: "Add a 3D layer to view the scene" }),
          disabled: !m.studio,
        },
      ]}
      onChange={(id) =>
        actions.drive("viewer.studio.look", id === "3d" ? "free" : "camera")
      }
      style={{ fontSize: token("typography.body"), flexShrink: 0 }}
    />
  );
  // Fly navigation (Shift+`, Blender's Fly): its keys while it lasts.
  const flyHint = showsFlyHint(m, !!source) ? (
    <div
      id="viewer.studio.flyHint"
      role="status"
      label="Fly navigation"
      style={{
        position: "absolute",
        left: token("metrics.inset"),
        right: token("metrics.inset"),
        bottom: token("metrics.inset"),
        display: "flex",
        flexDirection: "row",
        justifyContent: "center",
      }}
    >
      <text
        style={{
          color: token("colors.secondary"),
          fontSize: token("typography.body"),
          background: token("colors.floating"),
          borderRadius: token("metrics.pill_radius"),
          paddingLeft: token("metrics.inset"),
          paddingRight: token("metrics.inset"),
          whiteSpace: "nowrap",
        }}
      >
        {here(
          "Fly · Steer with the pointer · W S or scroll: speed · A D: sideways · E Q: up and down · ⇧ faster · ⌥ slower · Click or Return: keep · Esc or right-click: cancel",
          "Fly · Steer with the pointer · W S or scroll: speed · A D: sideways · E Q: up and down · Shift faster · Alt slower · Click or Enter: keep · Esc or right-click: cancel",
        )}
      </text>
    </div>
  ) : null;
  // Focus and full screen have no bar: there, one control returns.
  const viewCamera =
    free && !m.studio?.fly && state.host.presentation !== "Docked" ? (
    <div
      id="viewer.studio.return"
      role="group"
      label="Editor View"
      style={{
        position: "absolute",
        left: token("metrics.inset"),
        top: token("metrics.inset"),
        height: token("metrics.field"),
        display: "flex",
        flexDirection: "row",
        alignItems: "center",
        paddingLeft: token("metrics.inner_radius"),
        paddingRight: token("metrics.inner_radius"),
        background: token("colors.floating"),
        borderRadius: token("metrics.pill_radius"),
      }}
    >
      <ToolbarItem
        id="viewer.studio.viewCamera"
        label="View camera"
        title={"View camera\nBack to the shot. Looking around never moves it."}
        metadata={{ symbol: "camera" }}
        style={{
          color: token("colors.text"),
          fontSize: token("typography.body"),
          borderRadius: token("radius.xs"),
        }}
        onClick={() => actions.drive("viewer.studio.look", "camera")}
      >
        View camera
      </ToolbarItem>
    </div>
  ) : null;
  return (
    <div
      id="viewer"
      role="group"
      label="Viewer"
      style={{
        background: token("colors.panel"),
        borderRadius: token("metrics.panel_radius"),
      }}
    >
      {state.host.presentation === "Docked" && (
        // Keep transport centred. Without transport, give the path more
        // of the spare room when it shares the row with Camera / Viewport.
        <div
          id="viewer.bar"
          data-pm-slot="header"
          style={{
            ...row,
            height: token("metrics.header"),
            gap: token("metrics.gap"),
            paddingLeft: token("space.md"),
            paddingRight: token("space.md"),
          }}
        >
          <div
            style={{
              ...row,
              flexGrow: hasPath && dimension && !transport && !state.host.review ? 2 : 1,
              flexBasis: token("metrics.value_column"),
              minWidth: token("metrics.hit"),
              ...(hasPath ? { overflow: "hidden" } : {}),
              // Beside the switch and the pop-ups it is this that gives way.
              ...(gives ? { flexShrink: 1, flexBasis: beside, minWidth: 0, overflow: "hidden" } : {}),
              gap: token("metrics.gap"),
            }}
          >
            {dimension}
            {showTabs && <OpenCompositions key={m.project} model={m} actions={actions} shown={named} />}
            {showTabs && named && m.selectedName ? (
              <div id="viewer.selected" role="presentation" style={{ ...row, minWidth: 0, gap: token("metrics.gap"), overflow: "hidden" }}>
                <text style={{ color: token("colors.secondary"), fontSize: token("typography.body"), flexShrink: 0 }}>›</text>
                <text title={m.selectedName} style={{ color: token("colors.secondary"), fontSize: token("typography.body"),
                  overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                  {m.selectedName}
                </text>
              </div>
            ) : null}
            {!showTabs && !dimension && !source && !transport && !hasPath && (
              <Breadcrumb
                id="viewer.crumb.root"
                label={m.name || "Composition"}
                separator={false}
              />
            )}
            {hasPath && (
              <div
                id="viewer.path"
                role="navigation"
                label="Composition path"
                style={pathRow}
              >
                {m.trail && m.trail.ids.length > 0 ? (
                  m.trail.ids.map((id, index) => {
                    const activeComp = index === m.trail!.index;
                    const label =
                      m.compositions?.find((c) => c.id === id)?.name ??
                      "Composition";
                    const hasGroups = !!(
                      m.focusedGroups && m.focusedGroups.length > 0
                    );
                    return (
                      <Breadcrumb
                        key={id}
                        id={`viewer.crumb.${id}`}
                        label={label}
                        separator={index > 0}
                        onOpen={
                          !activeComp
                            ? () => actions.drive("viewer.composition.open", id)
                            : hasGroups
                              ? () => actions.drive("viewer.group.focus", null)
                              : undefined
                        }
                      />
                    );
                  })
                ) : (
                  <Breadcrumb
                    id="viewer.crumb.root"
                    label={m.name || "Composition"}
                    separator={false}
                    onOpen={() => actions.drive("viewer.group.focus", null)}
                  />
                )}
                {(m.focusedGroups ?? []).map((group, index, all) => (
                  <Breadcrumb
                    key={`group:${group.id}`}
                    id={`viewer.group.${group.id}`}
                    label={group.name}
                    separator
                    onOpen={
                      index === all.length - 1
                        ? undefined
                        : () => actions.drive("viewer.group.focus", group.id)
                    }
                  />
                ))}
              </div>
            )}
            {source ? (
              <>
                <text
                  style={{
                    color: token("colors.muted"),
                    fontSize: token("typography.body"),
                  }}
                >
                  Source:
                </text>
                <text
                  style={{
                    color: token("colors.text"),
                    fontSize: token("typography.body"),
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                  }}
                >
                  {source.name}
                </text>
                <ToolbarItem
                  id="viewer.source.close"
                  label="Back to Composition"
                  metadata={{ symbol: "chevron.left" }}
                  style={{
                    color: token("colors.accent_text"),
                    fontSize: token("typography.body"),
                  }}
                  onClick={() => actions.drive("viewer.source.close")}
                >
                  Back to Composition
                </ToolbarItem>
              </>
            ) : (
              transport && (
                <>
                  {/* While playing, the native timecode layer draws the time in
                      this fixed-width slot every frame (panels hear only play
                      start and stop), as in the timeline's header. */}
                  <text
                    id="viewer.time"
                    label="Current time"
                    value={transport.spokenTime}
                    metadata={{ fixedWidthSample: "00:00:00:00" }}
                    style={{
                      color: token("colors.text"),
                      fontSize: token("typography.timecode"),
                      fontWeight: token("typography.medium_weight"),
                      fontVariantNumeric: "tabular-nums",
                      whiteSpace: "nowrap",
                    }}
                  >
                    {transport.playing ? "" : transport.timecode}
                  </text>
                  <text
                    id="viewer.duration"
                    style={{
                      color: token("colors.muted"),
                      fontSize: token("typography.body"),
                      fontVariantNumeric: "tabular-nums",
                      whiteSpace: "nowrap",
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                    }}
                  >
                    {transport.duration}
                  </text>
                </>
              )
            )}
          </div>
          {/* Mine | Review Link, drawn by the app: as wide as it needs. */}
          {state.host.review && (
            <canvas id="viewer.review" surface="viewer.review" />
          )}
          {transport && !source && (
            <Transport
              playing={transport.playing}
              looping={transport.looping}
              command={actions.command}
            />
          )}
          <div
            style={{
              ...row,
              flexGrow: 1,
              ...(gives ? { flexBasis: zooms ? beside : beside - ZOOM, flexShrink: 0 } : { flexBasis: token("metrics.value_column"), minWidth: token("metrics.hit") }),
              justifyContent: "end",
              gap: token("metrics.gap"),
            }}
          >
            {popups}
          </div>
        </div>
      )}
      <div
        id="viewer.canvas"
        role="group"
        label="Viewer"
        value={value}
        tabIndex={0}
        style={{
          ...target,
          position: "relative",
          flexGrow: 1,
        }}
        state={{ interaction: state.host.interaction }}
        metadata={{
          // DESIGN-TODO(opus): map spec geometry/keylines/opacity to named
          // pm-design tokens; the kit has no viewer canvas/overlay recipe yet.
          frame: state.host.frame,
          source,
          presentation: state.host.presentation,
          empty: m.empty,
          selectionCount: m.selectionCount,
          showControls: m.showControls,
          canvasLost: !source && m.canvasLost,
          pendingRecipe: "viewer-chrome.md §§2–3,6–7",
        }}
      >
        <canvas
          id="viewer.overlays"
          surface="viewer.overlays"
          label="Extension overlays"
          style={{ position: "absolute", inset: "fill" }}
        />
        <canvas
          id="viewer.gizmos"
          surface="viewer.gizmos"
          label="Transform gizmos"
          style={{ position: "absolute", inset: "fill" }}
        />
        <canvas
          id="viewer.comments"
          surface="viewer.comments"
          label="Comments"
          style={{ position: "absolute", inset: "fill" }}
        />
        {viewCamera}
        {flyHint}
        {capsule}
      </div>
      {!source && m.canvasLost && (
        <ToolbarItem
          id="viewer.canvas.return"
          label="Return to Composition"
          metadata={{ symbol: "viewfinder", surface: "ViewerOverlay" }}
          onClick={() => actions.drive("viewer.fit")}
        >
          Return to Composition
        </ToolbarItem>
      )}
      {state.host.presentation !== "Docked" && (
        <div
          id="viewer.overlay"
          role="group"
          label="Viewer controls"
          // DESIGN-TODO(kit): ViewerOverlay glass capsule recipe (bottom-centre,
          // m.inset above the edge, dark scheme, idle fade). Structure only.
          metadata={{ surface: "ViewerOverlay", appearance: "dark" }}
          style={{
            display: "flex",
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "center",
            gap: token("metrics.gap"),
          }}
        >
          {popups}
        </div>
      )}
    </div>
  );
}
