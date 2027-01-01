import { useState } from "preact/hooks";
import { DisclosureGroup, ToolbarItem, token } from "../../src/components";
import type { Json } from "../../src/protocol";
import type { CommentRow } from "./contracts";

/** What the list's button asks the Agent for. */
export const RESOLVE_PROMPT =
  "Go through the open comments: do what each one asks, check the result, reply with what you changed, and resolve it. Leave open and ask about any you can't settle.";

/** The Comment tool: the sidebar lists the comments. */
export function commenting(tool?: string) {
  return tool === "comment" || tool === "toolComment";
}

/** `0:02.4`, as the pin's card writes it. */
export function moment(seconds: number) {
  const tenths = Math.round(Math.max(0, seconds) * 10);
  const s = String(Math.floor(tenths / 10) % 60).padStart(2, "0");
  return `${Math.floor(tenths / 600)}:${s}.${tenths % 10}`;
}

const LONGEST = 160;
/** A comment's words in the list: whole when short, or cut at a word. */
export function brief(text: string) {
  return previewOf(text).preview;
}

function previewOf(text: string) {
  const words = text.trim().replace(/\s+/g, " ");
  if (words.length <= LONGEST) return { preview: words, title: undefined };
  const cut = words.slice(0, LONGEST);
  return {
    preview: `${cut.slice(0, cut.lastIndexOf(" ") + 1 || LONGEST).trimEnd()}…`,
    title: text,
  };
}

const row = { display: "flex", flexDirection: "row", alignItems: "center" } as const;
const column = { display: "flex", flexDirection: "column" } as const;

function Thread({
  thread,
  command,
}: {
  key?: string;
  thread: CommentRow;
  command: (name: string, ...args: Json[]) => void;
}) {
  const [over, setOver] = useState(false);
  const { preview, title } = previewOf(thread.text);
  const replies =
    thread.replies === 0
      ? ""
      : `${thread.replies} ${thread.replies === 1 ? "reply" : "replies"}`;
  const about = [
    ...(thread.place ? [thread.place] : [moment(thread.time), thread.composition, thread.layer]),
    thread.answered && !thread.resolved ? "Agent replied" : replies,
  ]
    .filter(Boolean)
    .join(" · ");
  const label = thread.resolved ? "Reopen" : "Resolve";
  return (
    <div
      role="listitem"
      label={`Comment ${thread.number}`}
      onPointerEnter={() => setOver(true)}
      onPointerLeave={() => setOver(false)}
      style={{
        ...row,
        alignItems: "start",
        marginLeft: token("space.xs"),
        marginRight: token("space.xs"),
        paddingLeft: token("space.md"),
        borderRadius: token("metrics.control_radius"),
        ...(over ? { background: token("colors.hover") } : {}),
      }}
    >
      <div
        id={`comment:${thread.id}`}
        role="button"
        tabIndex={0}
        label={`${thread.text}, ${about}`}
        title={title}
        metadata={{ pmKit: { still: true } }}
        onClick={() => command("comment.open", thread.id)}
        style={{
          ...row,
          alignItems: "start",
          flexGrow: 1,
          flexShrink: 1,
          minWidth: 0,
          gap: token("space.sm"),
          paddingTop: token("space.sm"),
          paddingBottom: token("space.sm"),
        }}
      >
        {/* The pin it has on the picture. */}
        <div
          style={{
            ...row,
            justifyContent: "center",
            flexShrink: 0,
            width: token("metrics.kind_badge"),
            height: token("metrics.kind_badge"),
            borderRadius: token("metrics.kind_badge"),
            background: token(thread.resolved ? "colors.raised" : "colors.accent"),
          }}
        >
          <text
            style={{
              color: token(thread.resolved ? "colors.muted" : "colors.selected_text"),
              fontSize: token("typography.minimum"),
              fontWeight: token("typography.semibold_weight"),
              fontVariantNumeric: "tabular-nums",
            }}
          >
            {String(thread.number)}
          </text>
        </div>
        <div
          style={{
            ...column,
            flexGrow: 1,
            flexShrink: 1,
            minWidth: 0,
            gap: token("space.hair"),
          }}
        >
          <text
            style={{
              color: token(thread.resolved ? "colors.muted" : "colors.text"),
              fontSize: token("typography.body"),
            }}
          >
            {preview}
          </text>
          <text
            style={{
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
              color: token("colors.muted"),
              fontSize: token("typography.label"),
              fontVariantNumeric: "tabular-nums",
            }}
          >
            {about}
          </text>
        </div>
      </div>
      <ToolbarItem
        id={`comment-status:${thread.id}`}
        label={`${label} Comment ${thread.number}`}
        title={label}
        metadata={{
          symbol: thread.resolved ? "arrow.uturn.backward" : "checkmark.circle",
        }}
        style={{
          marginTop: token("space.xs"),
          color: token(over ? "colors.text" : "colors.faint"),
        }}
        onClick={() =>
          command(thread.resolved ? "comment.reopen" : "comment.resolve", thread.id)
        }
      />
    </div>
  );
}

/** Every comment in the project while the Comment tool is in hand: the open
 * ones, then the resolved ones folded away. A row goes to its moment and
 * opens its thread in the viewer. Nothing when there are none; Properties
 * then stays as it is. */
export function CommentsList({
  threads,
  command,
  onProperties,
}: {
  threads: CommentRow[];
  command: (name: string, ...args: Json[]) => void;
  /** Properties again, to comment on it, until the tool is next picked up. */
  onProperties?: () => void;
}) {
  const open = threads.filter((t) => !t.resolved);
  const resolved = threads.filter((t) => t.resolved);
  // Until it is folded or unfolded by hand, Resolved shows when it is all
  // there is.
  const [unfolded, setUnfolded] = useState<boolean | null>(null);
  const rows = (threads: CommentRow[]) =>
    threads.map((thread) => (
      <Thread key={thread.id} thread={thread} command={command} />
    ));
  const properties = onProperties ? (
    <ToolbarItem
      id="comments:properties"
      label="Show Properties"
      title="Show Properties, to comment on them"
      metadata={{ symbol: "slider.horizontal.3" }}
      onClick={onProperties}
    />
  ) : null;
  return (
    <div
      id="inspector:comments"
      role="group"
      label="Comments"
      metadata={{ menuAnchor: true }}
      style={column}
    >
      {open.length > 0 ? (
        <>
          <div
            role="heading"
            label={`${open.length} open ${open.length === 1 ? "comment" : "comments"}`}
            style={{
              ...row,
              gap: token("metrics.inner_radius"),
              height: token("metrics.row"),
              minHeight: token("metrics.row"),
              marginTop: token("metrics.pill_inset"),
              paddingLeft: token("metrics.inset"),
              paddingRight: token("space.xs"),
            }}
          >
            <text
              style={{
                flexGrow: 1,
                color: token("colors.text"),
                fontSize: token("typography.label"),
                fontWeight: token("typography.semibold_weight"),
              }}
            >
              Comments
            </text>
            <ToolbarItem
              id="comments:agent"
              label="Resolve with Agent"
              title="Ask the Agent to do what the open comments say"
              metadata={{ symbol: "" }}
              style={{
                paddingLeft: token("metrics.gap"),
                paddingRight: token("metrics.gap"),
                color: token("colors.secondary"),
                fontSize: token("typography.label"),
              }}
              onClick={() => command("agent.ask", RESOLVE_PROMPT)}
            >
              Resolve with Agent
            </ToolbarItem>
            {properties}
          </div>
          <div role="list" label="Open comments" style={column}>
            {rows(open)}
          </div>
        </>
      ) : null}
      {resolved.length > 0 ? (
        <DisclosureGroup
          id="comments:resolved"
          label="Resolved"
          open={unfolded ?? open.length === 0}
          onChange={setUnfolded}
          accessory={open.length === 0 ? properties : undefined}
        >
          <div role="list" label="Resolved comments" style={column}>
            {rows(resolved)}
          </div>
        </DisclosureGroup>
      ) : null}
    </div>
  );
}
