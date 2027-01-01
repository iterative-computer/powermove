import { useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import {
  EmptyState,
  PushButton,
  TextField,
  ToolbarItem,
  TreeItem,
  token,
} from "../../src/components";
import { lines, marks, pick, type Line, type OutlinerModel } from "./model";

const line = {
  display: "flex",
  flexDirection: "row",
  alignItems: "center",
} as const;
const glyph = {
  color: token("colors.muted"),
  symbolSize: token("metrics.symbol_inline"),
  flexShrink: 0,
} as const;
/** A level is a disclosure wide and its gap, so what a row holds starts under
 * that row's mark. */
const level = {
  width: token("metrics.symbol_inline"),
  marginRight: token("space.md"),
  flexShrink: 0,
} as const;
/** A row with nothing under it leads with the Project panel's tile. */
const tile = {
  ...line,
  justifyContent: "center",
  overflow: "hidden",
  width: token("metrics.media_row_thumb_width"),
  height: token("metrics.media_row_thumb_height"),
  marginLeft: token("metrics.gap"),
  marginRight: token("space.md"),
  borderRadius: token("radius.xs"),
  background: token("colors.fill"),
  flexShrink: 0,
} as const;
/** Rows kept ready past each end of the ones on show. */
const BUFFER = 24;

interface OutlinerProps {
  model: OutlinerModel;
  bindings: { search: string; rename: string };
  /** A row's height in points, the Project panel's own. */
  rowHeight: number;
  /** The layer or model part under the pointer, outlined in the viewer. */
  point: (line: Line | null) => void;
  /** Puts the tree's row at this index in view. */
  reveal: (index: number) => void;
}
/** The tree's own id, by which the host scrolls it. */
export const ROWS = "outliner:rows";
const rowId = (key: string) => `outliner:${key}`;

export function OutlinerPanel({
  model,
  bindings,
  rowHeight,
  point,
  reveal,
}: OutlinerProps) {
  const [state, update] = useState(model.snapshot());
  const [query, setQuery] = useState("");
  const [original, setOriginal] = useState(false);
  const [open, setOpen] = useState<ReadonlyMap<string, boolean>>(new Map());
  const [renaming, setRenaming] = useState<string>();
  const [range, setRange] = useState<[number, number]>([0, 64]);
  /** Where a Shift-click's span begins. */
  const anchor = useRef<string | null>(null);
  const clicked = useRef<{ shift?: boolean; command?: boolean }>({});
  /** The selection came from this tree: the row is where the person left it. */
  const own = useRef(false);
  useLayoutEffect(() => model.subscribe(() => update(model.snapshot())), []);

  const shown = useMemo(
    () => lines(state, { query, original, open }),
    [state, query, original, open],
  );
  const disclose = (key: string, value: boolean) =>
    setOpen((was) => new Map(was).set(key, value));

  // What is picked in the viewer or the timeline comes into view here.
  const chosen = shown.findIndex((row) => row.selected);
  const chosenKey = shown[chosen]?.key;
  const last = useRef(chosenKey);
  useLayoutEffect(() => {
    if (last.current === chosenKey) return;
    last.current = chosenKey;
    if (own.current || !chosenKey) {
      own.current = false;
      return;
    }
    if (chosen < range[0] || chosen >= range[1])
      setRange([Math.max(0, chosen - BUFFER), chosen + BUFFER * 2]);
    reveal(chosen);
  }, [chosenKey]);

  if (!state.rows.length)
    return (
      <div role="group" label="Outliner" style={{ flexGrow: 1 }}>
        <EmptyState
          label="Empty Scene"
          explanation="3D objects, lights and cameras in this composition appear here."
          symbol="cube"
        />
      </div>
    );

  const count = Math.max(1, shown.length);
  const start = range[0] < count ? range[0] : 0;
  const end = Math.min(count, range[0] < count ? range[1] : 64);
  const parts = state.rows.some((row) => row.parts.length);
  const select = (row: Line) => {
    const keys = clicked.current;
    clicked.current = {};
    if (row.kind === "folder") {
      disclose(row.key, !row.open);
      return;
    }
    own.current = row.key !== chosenKey;
    if (row.kind === "part") {
      anchor.current = row.layer;
      model.send({ type: "select", layers: [row.layer], part: row.part });
      return;
    }
    const layers = pick(state, shown, row, anchor.current, keys);
    if (!keys.shift) anchor.current = row.layer;
    model.send({ type: "select", layers });
  };

  return (
    <div
      role="group"
      label="Outliner"
      style={{
        display: "flex",
        flexDirection: "column",
        flexGrow: 1,
        background: token("colors.panel"),
      }}
    >
      <div
        style={{
          ...line,
          flexShrink: 0,
          height: token("metrics.header"),
          paddingLeft: token("metrics.inset"),
          paddingRight: token("metrics.inset"),
        }}
      >
        <TextField
          id="outliner:search"
          label="Search the 3D scene"
          metadata={{ placeholder: "Search scene", search: true }}
          binding={bindings.search}
          value={query}
          style={{ flexGrow: 1, flexShrink: 1 }}
          onInput={(event) => {
            if (typeof event.value === "string") setQuery(event.value);
          }}
          preventDefault={{ keydown: ["Escape"] }}
          onKeyDown={(event) => {
            if (event.key === "Escape") setQuery("");
          }}
        />
      </div>
      <virtual-list
        id={ROWS}
        role="tree"
        label="3D scene"
        count={count}
        range={[start, end]}
        itemSize={rowHeight}
        metadata={{ fixedItems: true }}
        onRangeChange={({ range: next }) => {
          if (!next) return;
          const [first, after] = next;
          if (
            first < 0 ||
            after <= first ||
            after > count ||
            (first >= start && after <= end)
          )
            return;
          const room = Math.max(BUFFER, after - first);
          setRange([Math.max(0, first - room), after + room]);
        }}
        onPointerLeave={() => point(null)}
        style={{
          display: "flex",
          flexDirection: "column",
          flexGrow: 1,
          flexShrink: 1,
          overflow: "scroll",
        }}
      >
        {!shown.length ? (
          <text
            role="status"
            style={{
              color: token("colors.muted"),
              fontSize: token("typography.body"),
              paddingLeft: token("metrics.inset"),
              paddingRight: token("metrics.inset"),
            }}
          >
            {`Nothing matches “${query}”`}
          </text>
        ) : null}
        {shown.slice(start, end).map((row) => {
          const faint = !row.visible || row.dimmed;
          const holds = row.open !== undefined;
          const ink = token(
            faint
              ? "colors.muted"
              : row.selected
                ? "colors.text"
                : "colors.secondary",
          );
          return (
            <TreeItem
              key={row.key}
              id={rowId(row.key)}
              label={row.label}
              value={row.edited ? "Changed" : undefined}
              title={row.title}
              selected={row.kind === "folder" ? undefined : row.selected}
              expanded={row.open}
              onExpand={
                row.open === undefined
                  ? undefined
                  : (next) => disclose(row.key, next)
              }
              metadata={{
                hoverGroup: true,
                selectionRingOnly: true,
                hoverStyle: {
                  background: token(
                    row.selected ? "colors.selected_fill" : "colors.hover",
                  ),
                },
              }}
              onClickCapture={(event) => {
                clicked.current = {
                  shift: event.shiftKey,
                  command: event.metaKey || event.ctrlKey,
                };
              }}
              onSelect={() => select(row)}
              onPointerEnter={() => point(row.kind === "folder" ? null : row)}
              style={{
                ...line,
                flexShrink: 0,
                height: token("metrics.inspector_row"),
                paddingLeft: token("metrics.gap"),
                paddingRight: token("metrics.gap"),
                ...(row.selected
                  ? { background: token("colors.selected_fill") }
                  : {}),
              }}
            >
              {Array.from({ length: row.depth }, (_, at) => (
                <div key={at} style={level} />
              ))}
              {holds ? (
                <ToolbarItem
                  id={`outliner:open:${row.key}`}
                  label={`${row.open ? "Collapse" : "Expand"} ${row.label}`}
                  tabIndex={-1}
                  metadata={{
                    symbol: row.open ? "chevron.down" : "chevron.right",
                  }}
                  style={{
                    ...glyph,
                    color: token("colors.secondary"),
                    marginRight: token("space.hair"),
                  }}
                  onClick={(event) => {
                    event.stopPropagation();
                    disclose(row.key, !row.open);
                  }}
                />
              ) : null}
              {holds ? (
                <text
                  attr={{
                    symbol:
                      row.kind === "folder"
                        ? "folder.fill"
                        : (marks[row.mark] ?? "cube"),
                  }}
                  style={{
                    symbolSize: token("metrics.symbol_panel"),
                    marginRight: token("space.md"),
                    flexShrink: 0,
                    color: ink,
                  }}
                />
              ) : (
                <div role="presentation" style={tile}>
                  {row.swatch ? (
                    <div
                      metadata={{ materialSwatch: row.swatch }}
                      style={{
                        width: token("metrics.symbol_inline"),
                        height: token("metrics.symbol_inline"),
                        borderRadius: token("metrics.symbol_inline"),
                        borderWidth: token("metrics.border"),
                        borderColor: token("colors.separator"),
                      }}
                    />
                  ) : (
                    <text
                      attr={{ symbol: marks[row.mark] ?? "cube" }}
                      style={{ ...glyph, color: ink }}
                    />
                  )}
                </div>
              )}
              {renaming === row.key ? (
                <TextField
                  id={`outliner:rename:${row.layer}`}
                  label={row.label}
                  value={row.label}
                  binding={bindings.rename}
                  metadata={{
                    cancelChange: true,
                    inlineRename: true,
                    selectionEnd: row.label.length,
                  }}
                  style={{ flexGrow: 1, flexShrink: 1 }}
                  onChange={(event) => {
                    setRenaming(undefined);
                    const name = String(event.value ?? "").trim();
                    if (name && name !== row.label)
                      model.send({ type: "rename", layer: row.layer, name });
                  }}
                />
              ) : (
                <text
                  id={`outliner:name:${row.key}`}
                  metadata={
                    row.kind === "layer" && !row.locked
                      ? { opensField: "doubleClick" }
                      : {}
                  }
                  onDoubleClick={(event) => {
                    if (row.kind !== "layer" || row.locked) return;
                    event.stopPropagation();
                    setRenaming(row.key);
                  }}
                  style={{
                    flexGrow: 1,
                    flexShrink: 1,
                    marginRight: token("space.md"),
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                    fontSize: token("typography.body"),
                    ...(holds
                      ? { fontWeight: token("typography.medium_weight") }
                      : {}),
                    color: token(faint ? "colors.muted" : "colors.text"),
                  }}
                >
                  {row.label}
                </text>
              )}
              {row.edited ? (
                <div
                  title="Moved or animated"
                  style={{
                    width: token("metrics.gap"),
                    height: token("metrics.gap"),
                    borderRadius: token("metrics.inner_radius"),
                    background: token("colors.accent"),
                    marginRight: token("metrics.gap"),
                    flexShrink: 0,
                  }}
                />
              ) : null}
              {row.kind === "layer" && row.locked ? (
                <text
                  attr={{ symbol: "lock.fill" }}
                  title="Locked"
                  style={{ ...glyph, marginRight: token("metrics.gap") }}
                />
              ) : null}
              {row.detail && (row.visible || row.kind === "folder") ? (
                // The eye takes its place under the pointer.
                <text
                  metadata={row.kind === "folder" ? {} : { hoverHide: true }}
                  style={{
                    flexShrink: 0,
                    maxWidth: token("metrics.label_column"),
                    marginRight: token("metrics.gap"),
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                    fontSize: token("typography.minimum"),
                    fontVariantNumeric: "tabular-nums",
                    color: token(
                      row.selected
                        ? "colors.selected_secondary"
                        : "colors.muted",
                    ),
                  }}
                >
                  {row.detail}
                </text>
              ) : null}
              {row.kind === "folder" ? null : (
                <ToolbarItem
                  id={`outliner:eye:${row.key}`}
                  label={`${row.visible ? "Hide" : "Show"} ${row.label}`}
                  title={row.visible ? "Hide" : "Show"}
                  disabled={row.locked}
                  metadata={{
                    symbol: row.visible ? "eye" : "eye.slash",
                    // At rest only what is hidden says so.
                    ...(row.visible ? { hoverOnly: true } : {}),
                  }}
                  style={glyph}
                  onClick={(event) => {
                    event.stopPropagation();
                    model.send({
                      type: "visible",
                      layer: row.layer,
                      ...(row.part === undefined ? {} : { part: row.part }),
                      value: !row.visible,
                    });
                  }}
                />
              )}
            </TreeItem>
          );
        })}
      </virtual-list>
      {parts ? (
        <div
          id="outliner:footer"
          style={{
            ...line,
            flexShrink: 0,
            height: token("metrics.header"),
            paddingLeft: token("metrics.inset"),
            paddingRight: token("metrics.inset"),
          }}
        >
          <PushButton
            id="outliner:original"
            label={
              original ? "Show Organized Parts" : "Show Original Hierarchy"
            }
            onClick={() => setOriginal(!original)}
          />
        </div>
      ) : null}
    </div>
  );
}
