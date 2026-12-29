import { useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import * as UI from "../../src/components";
import type { SurfaceEvent } from "../../src/protocol";
import {
  PANEL_ID,
  PANEL_TITLE,
  presetGroups,
  selectionKey,
  status,
  type ApplyScope,
  type Curve,
  type EasingAction,
  type EasingModel,
  type Interpolation,
  type PresetTile,
  type Side,
} from "./model";

const t = UI.token;
const stop = (e: SurfaceEvent) => e.stopPropagation();
const reset: Curve = [0, 0, 1, 1];
const sameCurve = (a: Curve, b: Curve, tolerance = 0) =>
  a.every((v, i) => Math.abs(v - b[i]!) <= tolerance);
const options: { v: Interpolation; label: string }[] = [
  { v: "linear", label: "Linear" },
  { v: "bezier", label: "Bezier" },
  { v: "hold", label: "Hold" },
  { v: "auto", label: "Auto" },
  { v: "continuous", label: "Continuous" },
];

/** A row of the More menu; null parts groups. */
export type MenuItem = {
  id: string;
  label: string;
  disabled?: boolean;
  checked?: boolean;
} | null;

/** Groups were only ever numbered: a menu needs a word for one. */
const groupTitle = (name: string) =>
  /^\d+$/.test(name) ? `Group ${name}` : name;
const NEW_GROUP = "new-group";

interface EasingProps {
  model: EasingModel;
  /** Shows a native menu and answers with the row chosen. */
  menu: (items: MenuItem[]) => Promise<string | null>;
  bindings: {
    curve: string;
    outX: string;
    inX: string;
    interpolation?: string;
    name?: string;
    groupName?: string;
    group?: string;
  };
}

export function EasingPanel({ model, menu, bindings }: EasingProps) {
  const [s, update] = useState(model.snapshot());
  const [curve, setCurve] = useState<Curve>(s.curve ?? reset);
  const [undo, setUndo] = useState<Curve[]>([]);
  const [redo, setRedo] = useState<Curve[]>([]);
  const [clipboard, copy] = useState<Curve>();
  const [autoApply, setAutoApply] = useState(true);
  const [scope, setScope] = useState<ApplyScope>("between");
  const [folded, setFolded] = useState<ReadonlySet<string>>(new Set());
  const foldSection = (id: string, fold: boolean) =>
    setFolded((was) => {
      const next = new Set(was);
      if (fold) next.add(id);
      else next.delete(id);
      return next;
    });
  const [detailed, setDetailed] = useState(false);
  const [editor, showEditor] = useState<"preset" | "group">();
  const [name, setName] = useState("");
  const [activeGroup, setActiveGroup] = useState<string>();
  const [hover, preview] = useState<PresetTile>();
  const [hint, setHint] = useState("");
  const [message, setMessage] = useState(model.message);
  const previous = useRef(s);
  const observedCurve = useRef(s.curve ?? reset);
  const draftOnly = useRef(false);
  const gesture = useRef<Curve>();

  useLayoutEffect(
    () =>
      model.subscribe(() => {
        const next = model.snapshot();
        const before = previous.current;
        previous.current = next;
        const selectionChanged = selectionKey(next) !== selectionKey(before);
        update(next);
        setMessage(model.message);
        if (selectionChanged) {
          gesture.current = undefined;
          preview(undefined);
          setHint("");
          if (next.count) {
            observedCurve.current = next.curve ?? reset;
            // A curve drafted before choosing any keyframes can be applied
            // as soon as the user picks a target.
            if (before.count || !draftOnly.current) {
              draftOnly.current = false;
              setUndo([]);
              setRedo([]);
              setCurve(observedCurve.current);
            }
          }
        } else if (
          next.count &&
          !model.applying &&
          !draftOnly.current &&
          !gesture.current
        ) {
          const published = next.curve ?? reset;
          if (!sameCurve(published, observedCurve.current)) setCurve(published);
          observedCurve.current = published;
        }
      }),
    [model],
  );

  const ready = s.open && s.count > 0;
  const { groups, active } = useMemo(
    () => presetGroups(s),
    [s.library?.source, s.presets],
  );
  const group =
    groups.find((g) => g.id === (activeGroup ?? active)) ?? groups[0]!;
  const selected = s.mixed
    ? undefined
    : group.presets.find((p) => sameCurve(p.curve, curve, 0.0011));
  const caption = hover
    ? `${hover.name} · ${Math.round(hover.curve[0] * 100)}% / ${Math.round((1 - hover.curve[2]) * 100)}%`
    : status(s, message || hint);
  const withScope = <T extends { scope?: ApplyScope }>(action: T): T =>
    scope === "all" ? { ...action, scope: "all" } : action;
  const send = (action: EasingAction) => {
    setHint("");
    model.send(action);
  };
  const apply = (
    next: Curve,
    action: EasingAction = withScope({ type: "curve", curve: next }),
  ) => {
    if (!ready) return;
    draftOnly.current = false;
    send(action);
  };
  const edit = (next: Curve, action?: EasingAction) => {
    const before = gesture.current ?? curve;
    gesture.current = undefined;
    setCurve(next);
    setHint("");
    const changed = !sameCurve(before, next);
    if (changed) {
      setUndo((history) => [...history.slice(-99), before]);
      setRedo([]);
    }
    if (ready && (action || ((changed || s.mixed) && autoApply)))
      apply(next, action);
    else if (changed) draftOnly.current = true;
  };
  const sample = (next: Curve) => {
    const before = gesture.current ?? curve;
    gesture.current = sameCurve(before, next) ? undefined : before;
    setCurve(next);
  };
  const historyStep = (forward: boolean) => {
    const history = forward ? redo : undo;
    const next = history.at(-1);
    if (!next) return;
    (forward ? setRedo : setUndo)(history.slice(0, -1));
    (forward ? setUndo : setRedo)((stack) => [...stack, curve]);
    gesture.current = undefined;
    setCurve(next);
    if (autoApply && ready) apply(next);
    else draftOnly.current = true;
  };
  const easyEase = (side: Side) => {
    const next: Curve = [
      side === "in" ? curve[0] : 1 / 3,
      side === "in" ? curve[1] : 0,
      side === "out" ? curve[2] : 2 / 3,
      side === "out" ? curve[3] : 1,
    ];
    edit(next, withScope({ type: "easyEase", side }));
  };
  const selectPreset = (p: PresetTile) => {
    edit(
      p.curve,
      withScope(
        p.native
          ? { type: "preset", preset: p.id }
          : { type: "curve", curve: p.curve, name: p.name },
      ),
    );
  };
  const curveValue = (raw: unknown): Curve | undefined =>
    Array.isArray(raw) &&
    raw.length === 4 &&
    raw.every((n) => typeof n === "number" && Number.isFinite(n))
      ? (raw as Curve)
      : undefined;
  const influenceValue = (outgoing: boolean, raw: unknown, commit: boolean) => {
    if (raw === undefined || raw === null || raw === "") return;
    const value = Number(raw) / 100;
    if (!Number.isFinite(value) || value < 0 || value > 1) return;
    const before = gesture.current ?? curve;
    const index = outgoing ? 0 : 2;
    const end = outgoing ? 0 : 1;
    const fraction = before[index] - end;
    const speed = fraction ? (before[index + 1]! - end) / fraction : 0;
    const next = [...before] as Curve;
    next[index] = outgoing ? value : 1 - value;
    next[index + 1] = Math.max(
      -4,
      Math.min(4, end + speed * (next[index] - end)),
    );
    if (commit) edit(next);
    else sample(next);
  };
  const influence = (outgoing: boolean) => {
    const fraction = outgoing ? curve[0] : 1 - curve[2];
    const label = outgoing ? "Outgoing" : "Incoming";
    return (
      <UI.Value
        label={`${label} Influence`}
        mark={outgoing ? "fadeIn" : "fadeOut"}
      >
        <UI.NumberField
          id={`easing:influence:${label.toLowerCase()}`}
          label={`${label} influence (%)`}
          binding={outgoing ? bindings.outX : bindings.inX}
          value={fraction * 100}
          step={1}
          precision={1}
          unit="%"
          min={0}
          max={100}
          onKeyDown={stop}
          metadata={{ commitOnRelease: true }}
          onInput={(e) => influenceValue(outgoing, e.value, false)}
          onChange={(e) => influenceValue(outgoing, e.value, true)}
        />
      </UI.Value>
    );
  };
  const copyCurve = () => {
    if (!ready || !s.curve) return;
    copy(s.curve);
    setHint("Easing copied");
  };
  const paste = () => {
    if (ready && clipboard)
      edit(clipboard, withScope({ type: "curve", curve: clipboard }));
  };
  // What resets, pastes or applies the curve.
  const more = async () => {
    const choice = await menu([
      { id: "reset", label: "Reset Curve" },
      null,
      { id: "paste", label: "Paste Easing", disabled: !ready || !clipboard },
      { id: "apply", label: "Apply Curve", disabled: !ready },
      { id: "auto-apply", label: "Auto Apply", checked: autoApply },
    ]).catch((error) => {
      setMessage(String(error instanceof Error ? error.message : error));
      return null;
    });
    if (choice) chosen.current(choice);
  };
  // The panel may have drawn again while its menu was open: the choice acts
  // on the curve and the keyframes as they are now.
  const chosen = useRef<(choice: string) => void>(() => {});
  chosen.current = (choice) => {
    if (choice === "reset") edit(reset);
    else if (choice === "paste") paste();
    else if (choice === "apply") apply(curve);
    else if (choice === "auto-apply") setAutoApply(!autoApply);
  };
  // The graph holds a curve the keyframes don't have: the way to give it to
  // them stands beside it.
  const waiting =
    ready &&
    !model.applying &&
    !(autoApply && gesture.current) &&
    !sameCurve(curve, s.curve ?? reset, 0.0011);
  const toggleEditor = (which: "preset" | "group") => {
    if (editor === which) showEditor(undefined);
    else {
      setName(
        which === "preset" ? "Custom easing" : `Group ${groups.length + 1}`,
      );
      showEditor(which);
    }
  };
  const save = () => {
    const trimmed = name.trim();
    if (!s.open || !trimmed || [...trimmed].length > 100) return;
    if (editor === "preset")
      send({ type: "save", name: trimmed, group: group.id, curve });
    else {
      const id = `group-${Date.now()}-${Math.random().toString(36).slice(2)}`;
      send({ type: "addGroup", id, name: trimmed });
      setActiveGroup(id);
    }
    showEditor(undefined);
  };

  const nameEditor = (
    <div
      style={{
        display: "flex",
        flexDirection: "row",
        alignItems: "center",
        gap: t("space.md"),
        paddingTop: t("space.xs"),
        paddingBottom: t("space.xs"),
        paddingLeft: t("metrics.inset"),
        paddingRight: t("metrics.inset"),
      }}
    >
      <UI.TextField
        key={editor}
        id={editor === "preset" ? "easing:save-name" : "easing:group-name"}
        label={editor === "preset" ? "Preset name" : "Group name"}
        binding={
          editor === "preset"
            ? (bindings.name ?? "name")
            : (bindings.groupName ?? "groupName")
        }
        value={name}
        onKeyDown={stop}
        onInput={(e) => setName(String(e.value))}
        onChange={(e) => setName(String(e.value))}
        style={{ flexGrow: 1, flexBasis: t("space.hair") }}
      />
      <UI.PushButton
        id="easing:save"
        label={editor === "preset" ? "Save" : "Add"}
        disabled={!name.trim() || [...name.trim()].length > 100}
        onClick={save}
      />
    </div>
  );

  // The curve alone is the panel; what tunes it opens under it.
  const graph = (
          <div
            style={{
              paddingLeft: t("metrics.inset"),
              paddingRight: t("metrics.inset"),
              paddingBottom: t(detailed ? "space.xs" : "metrics.inset"),
            }}
          >
            <UI.EaseCurve
              id="easing:curve"
              label="Easing curve"
              binding={bindings.curve}
              value={curve}
              metadata={{
                commitOnRelease: true,
                pmKit: hover ? { preview: hover.curve } : {},
              }}
              onKeyDown={stop}
              onInput={(e) => {
                const next = curveValue(e.value);
                if (next) sample(next);
              }}
              onChange={(e) => {
                const next = curveValue(e.value);
                if (next) edit(next);
              }}
              style={{
                height: t(detailed ? "metrics.curve_editor" : "metrics.curve_strip"),
                minHeight: t(detailed ? "metrics.curve_editor" : "metrics.curve_strip"),
                maxHeight: t(detailed ? "metrics.curve_editor" : "metrics.curve_strip"),
                minWidth: t("metrics.hit"),
                flexShrink: 0,
              }}
            />
          </div>
  );

  return (
    <div
      id={PANEL_ID}
      role="group"
      label={PANEL_TITLE}
      metadata={{ panel: PANEL_ID }}
      style={{
        background: t("colors.panel"),
        borderRadius: t("metrics.panel_radius"),
        display: "flex",
        flexDirection: "column",
        flexShrink: 0,
      }}
    >
      <div
        id="easing:header"
        data-pm-slot="header"
        style={{
          display: "flex",
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          height: t("metrics.header"),
          paddingLeft: t("metrics.inset"),
          paddingRight: t("metrics.inset"),
        }}
      >
        <text
          style={{
            color: t("colors.text"),
            fontSize: t("typography.title"),
            fontWeight: t("typography.semibold_weight"),
          }}
        >
          {PANEL_TITLE}
        </text>
        <div style={{ display: "flex", flexDirection: "row" }}>
          {/* A curve that waits to be applied says so without the controls. */}
          {waiting && !detailed && <UI.ToolbarItem
            id="easing:apply"
            label="Apply curve"
            title="Apply to Keyframes"
            metadata={{ symbol: "return" }}
            onKeyDown={stop}
            onClick={() => apply(curve)}
          />}
          <UI.ToolbarItem
            id="easing:details"
            label={detailed ? "Hide Curve Controls" : "Show Curve Controls"}
            title={detailed ? "Hide Curve Controls" : "Show Curve Controls"}
            aria-expanded={detailed}
            metadata={{ symbol: "slider.horizontal.3" }}
            style={{ color: t(detailed ? "colors.accent_text" : "colors.secondary") }}
            onKeyDown={stop}
            onClick={() => setDetailed(!detailed)}
          />
          {/* The panel's own menu stands beside these. */}
          {detailed && <UI.ToolbarItem
            id="easing:more"
            label="More easing tools"
            title="More Easing Tools"
            aria-haspopup="menu"
            metadata={{ symbol: "ellipsis" }}
            onKeyDown={stop}
            onClick={() => void more()}
          />}
        </div>
      </div>
      <div
        id="easing:content"
        role="group"
        label="Easing"
        style={{
          display: "flex",
          flexDirection: "column",
          // The dock scrolls this body at its full content height.
          flexGrow: 1,
          flexShrink: 0,
          ...(detailed ? { paddingBottom: t("metrics.inset") } : {}),
        }}
      >
        {graph}
        {detailed && <><UI.Section
          id="easing:section:curve"
          label="Curve"
          open={!folded.has("curve")}
          onChange={(open) => foldSection("curve", !open)}
          actions={[
            ...(waiting
              ? [
                  <UI.SectionAction
                    key="apply"
                    id="easing:apply"
                    label="Apply curve"
                    title="Apply to Keyframes"
                    symbol="return"
                    onActivate={() => apply(curve)}
                  />,
                ]
              : []),
            <UI.SectionAction
              key="copy"
              id="easing:copy"
              label={
                clipboard ? "Copy easing (clipboard has a curve)" : "Copy easing"
              }
              title="Copy Easing"
              symbol="square.on.square"
              disabled={!ready || !s.curve}
              onActivate={copyCurve}
            />,
            <UI.SectionAction
              key="mirror"
              id="easing:mirror"
              label="Mirror curve"
              title="Mirror Curve"
              symbol="flip.horizontal"
              onActivate={() =>
                edit([1 - curve[2], 1 - curve[3], 1 - curve[0], 1 - curve[1]])
              }
            />,
            <UI.SectionAction
              key="undo"
              id="easing:undo"
              label="Undo curve"
              title="Undo Curve"
              symbol="arrow.uturn.backward"
              disabled={!undo.length}
              onActivate={() => historyStep(false)}
            />,
            <UI.SectionAction
              key="redo"
              id="easing:redo"
              label="Redo curve"
              title="Redo Curve"
              symbol="arrow.uturn.forward"
              disabled={!redo.length}
              onActivate={() => historyStep(true)}
            />,
          ]}
        >
          <div
            style={{
              display: "flex",
              flexDirection: "column",
              gap: t("metrics.gap"),
              paddingLeft: t("metrics.inset"),
              paddingRight: t("metrics.inset"),
              paddingBottom: t("space.xs"),
            }}
          >
            <UI.SegmentedControl
              id="easing:quick"
              label="Quick easing"
              value=""
              options={[
                { id: "both", label: "Easy Ease" },
                { id: "in", label: "Ease In" },
                { id: "out", label: "Ease Out" },
              ]}
              onChange={(value) => {
                if (value === "both" || value === "in" || value === "out")
                  easyEase(value);
              }}
            />
            <UI.SegmentedControl
              id="easing:scope"
              label="Multi-keyframe scope"
              value={scope}
              options={[
                { id: "between", label: "Between Keys" },
                { id: "all", label: "All Sides" },
              ]}
              onChange={(value) => {
                if (value === "between" || value === "all") setScope(value);
              }}
            />
          </div>
          <UI.Columns>
            {influence(true)}
            {influence(false)}
            {/* The menu is as wide as the two: Continuous fits it. */}
            <UI.Value label="Interpolation" bare wide>
              <UI.PopUpButton
                id="easing:interpolation"
                label="Interpolation"
                widthSample="Continuous"
                binding={bindings.interpolation ?? "interpolation"}
                value={s.interpolation ?? "linear"}
                disabled={!ready}
                options={options}
                onChange={(e) => {
                  const interpolation = options.find(
                    ({ v }) => v === e.value,
                  )?.v;
                  if (ready && interpolation)
                    send({
                      type: "interpolation",
                      interpolation,
                      side: "both",
                    });
                }}
              />
            </UI.Value>
          </UI.Columns>
        </UI.Section>
        <UI.Section
          id="easing:section:presets"
          label="Presets"
          open={!folded.has("presets")}
          onChange={(open) => foldSection("presets", !open)}
          actions={
            <UI.SectionAction
              id="easing:save-preset"
              label="Save easing preset"
              title="Save Curve as Preset"
              symbol="plus"
              disabled={!s.open}
              onActivate={() => toggleEditor("preset")}
            />
          }
        >
          {editor && nameEditor}
          <UI.Values>
            <UI.Value label="Preset Group" bare wide>
              <UI.PopUpButton
                id="easing:group"
                label="Preset group"
                binding={bindings.group ?? "group"}
                value={group.id}
                options={[
                  ...groups.map((g) => ({
                    v: g.id,
                    label: groupTitle(g.name),
                  })),
                  { separator: true as const },
                  { v: NEW_GROUP, label: "New Group…", disabled: !s.open },
                ]}
                onChange={(e) => {
                  if (e.value === NEW_GROUP) {
                    if (s.open && editor !== "group") toggleEditor("group");
                  } else if (groups.some((g) => g.id === e.value)) {
                    setActiveGroup(String(e.value));
                    preview(undefined);
                  }
                }}
              />
            </UI.Value>
          </UI.Values>
          <div
            role="group"
            label="Easing presets"
            style={{
              display: "grid",
              gridTemplateColumns: 6,
              gap: t("space.xs"),
              paddingTop: t("space.xs"),
              paddingLeft: t("metrics.inset"),
              paddingRight: t("metrics.inset"),
            }}
          >
            {group.presets.map((p) => (
              <div
                key={p.id}
                id={`easing:preset:${p.id}`}
                role="button"
                label={p.name}
                title={p.name}
                aria-selected={selected?.id === p.id}
                tabIndex={0}
                preventDefault={{ keydown: ["Enter"] }}
                onPointerEnter={() => preview(p)}
                onPointerLeave={() => preview(undefined)}
                onFocus={() => preview(p)}
                onBlur={() => preview(undefined)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    stop(e);
                    selectPreset(p);
                  }
                }}
                onClick={(e) => {
                  stop(e);
                  selectPreset(p);
                }}
                style={{
                  display: "flex",
                  flexDirection: "column",
                  minWidth: t("metrics.hit"),
                  minHeight: t("metrics.hit"),
                  padding: t("space.hair"),
                  borderRadius: t("metrics.control_radius"),
                  background: t(
                    selected?.id === p.id
                      ? "colors.selected_fill"
                      : hover?.id === p.id
                        ? "colors.hover"
                        : "colors.panel",
                  ),
                }}
              >
                <UI.EaseThumbnail
                  id={`easing:thumb:${p.id}`}
                  label={p.name}
                  value={p.curve}
                  style={{ height: t("metrics.control") }}
                />
              </div>
            ))}
          </div>
        </UI.Section></>}
        {(detailed || message) && <text
          id="easing:status"
          role="status"
          label={caption}
          style={{
            height: t("metrics.row"),
            paddingLeft: t("metrics.inset"),
            paddingRight: t("metrics.inset"),
            color: t("colors.secondary"),
            fontSize: t("typography.minimum"),
            overflow: "hidden",
            whiteSpace: "nowrap",
            textOverflow: "ellipsis",
          }}
        >
          {caption}
        </text>}
      </div>
    </div>
  );
}
