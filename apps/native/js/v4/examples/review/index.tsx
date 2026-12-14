import { useState, useEffect } from "preact/hooks";
import { token as t } from "powermove/components";
import type { BuiltinEnv } from "powermove/builtin";
import {
  initialNotes,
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
const rule = { height: 1, flexShrink: 0, background: hairline };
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
        height: kind === "chip" ? 23 : 27,
        paddingLeft: kind === "plain" || kind === "accent" ? 0 : 9,
        paddingRight: kind === "plain" || kind === "accent" ? 0 : 9,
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
  const C = lines ? "textarea" : "input";
  return (
    <C
      key={id}
      id={id}
      label={placeholder}
      value={value}
      control="text"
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
        background: lines ? t("colors.panel") : surface,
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
function Review({ env, p, initial, storageKey }: Props) {
  const [notes, setNotes] = useState(initial),
    [resolved, showResolved] = useState(false),
    [search, searchFor] = useState(""),
    [error, warn] = useState("");
  const [active, select] = useState(initial[0]?.id),
    [editor, compose] = useState<{
      frame: number;
      layer?: string;
      reply?: string;
    }>(),
    [body, write] = useState("");
  const [refs, tag] = useState<Reference[]>([]),
    [draft, type] = useState(""),
    [open, pick] = useState(false);
  const [agentQuery, forAgent] = useState<string>();
  useEffect(
    () =>
      env.commands?.register(
        { id: "mention", title: "Mention a layer or comment" },
        ([project, q]) => {
          if (project === p.project)
            forAgent(typeof q === "string" ? q : undefined);
        },
      ),
    [env, p.project],
  );
  const sample =
    p.project === "Pbgbvovy" &&
    ["Camhnuvy", "sky-title"].includes(p.composition.id);
  const branch = p.composition.id === "sky-title";
  const [showBranch, openBranch] = useState(false);
  const [proposal, setProposal] = useState(
    "I moved the title and kicker into the sky so the runner stays in view.",
  );
  const [review, setReview] = useState(false);
  async function compare() {
    try {
      await env.host.command("panel.timeline", {
        type: "tab",
        id: branch ? "Camhnuvy" : "sky-title",
        close: false,
      });
    } catch {
      warn("Open the other composition in Project to compare.");
    }
  }
  const fps = p.composition.fps;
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
  async function add() {
    const raw = body.trim();
    if (!editor || !raw) return;
    const id = editor.reply ?? "local-" + Date.now();
    const next = editor.reply
      ? notes.map((n) =>
          n.id === id ? { ...n, replies: [...(n.replies ?? []), raw] } : n,
        )
      : [
          {
            id,
            frame: editor.frame,
            ...(editor.layer ? { layer: editor.layer } : {}),
            source: "In app" as const,
            author: "You",
            text: raw,
          },
          ...notes,
        ];
    if (await save(next)) {
      select(id);
      compose(undefined);
      showResolved(false);
      write("");
      searchFor("");
    }
  }
  async function begin() {
    try {
      const project = (await env.host.query("project")).value as Project;
      const selection = (await env.host.query("selection")).value as {
        primary?: string;
      };
      const layer = project.layers.find((l) => l.id === selection?.primary)?.id;
      compose({ frame: Math.round(project.time * fps), layer });
      write("");
      warn("");
    } catch {
      warn("Could not read the current frame.");
    }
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
  const choosing = open || query !== undefined;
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
    pick(false);
    warn("");
  }
  async function transfer() {
    try {
      const value = prompt(draft, refs, p, notes);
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
  return (
    <div style={{ ...column, ...fill, background: t("colors.panel") }}>
      <div style={{ ...row, gap: 10, padding: 12, flexShrink: 0 }}>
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
        <Button
          id="filter-state"
          label={
            resolved
              ? "Resolved"
              : "Open " + notes.filter((n) => !n.resolved).length
          }
          click={() => showResolved(!resolved)}
          kind="subtle"
        />
        <Button
          id="new"
          label="+ New"
          kind="subtle"
          click={begin}
          disabled={!!editor}
        />
      </div>
      {sample && (
        <div
          style={{
            ...column,
            padding: 10,
            paddingTop: 0,
            gap: 7,
            flexShrink: 0,
          }}
        >
          <div style={{ ...row, gap: 10 }}>
            <text style={{ ...strong, ...fill }}>
              {branch ? "Sky title  ·  Local branch" : "Main"}
            </text>
            <Button
              id="compare"
              label={branch ? "View Main" : "View Sky title"}
              kind="subtle"
              click={compare}
            />
            <Button
              id="proposal"
              label={showBranch ? "Close" : "Propose edits"}
              kind="accent"
              click={() => openBranch(!showBranch)}
            />
          </div>
          {showBranch && (
            <div
              style={{
                ...column,
                background: surface,
                borderRadius: 12,
                gap: 7,
                padding: 10,
              }}
            >
              <text style={strong}>Sky title → Main</text>
              <text style={meta}>
                {review ? "Mara’s view  ·  Owner preview" : "To Mara  ·  Owner"}
              </text>
              {review ? (
                <text style={text}>{proposal}</text>
              ) : (
                <Field
                  id="proposal-note"
                  value={proposal}
                  update={setProposal}
                  lines
                  placeholder="Describe your changes…"
                />
              )}
              <text style={meta}>
                Local preview only. Main stays unchanged.
              </text>
              <Button
                id="proposal-review"
                label={review ? "Edit note" : "Preview as owner"}
                kind="subtle"
                click={() => setReview(!review)}
              />
            </div>
          )}
        </div>
      )}
      {editor && (
        <div
          style={{
            ...column,
            padding: 10,
            marginLeft: 10,
            marginRight: 10,
            background: surface,
            borderRadius: 12,
            gap: 8,
            flexShrink: 0,
          }}
        >
          <div style={row}>
            <text style={{ ...meta, ...fill, color: accent }}>
              {[
                editor.reply
                  ? "Reply to " +
                    notes.find((n) => n.id === editor.reply)?.author
                  : "New comment",
                timecode(editor.frame, fps),
                p.layers.find((l) => l.id === editor.layer)?.name,
              ]
                .filter(Boolean)
                .join("   ·   ")}
            </text>
          </div>
          <Field
            id="body"
            placeholder={editor.reply ? "Write a reply…" : "Leave a comment…"}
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
              label={editor.reply ? "Reply" : "Post comment"}
              click={add}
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
            tagged = refs.some((r) => matches(ref, r)),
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
                    marginTop: 15,
                    marginLeft: 11,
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
                    paddingLeft: 10,
                    paddingRight: 14,
                    paddingTop: 13,
                    paddingBottom: 11,
                    gap: 5,
                  }}
                >
                  <div style={{ ...row, gap: 8 }}>
                    <text style={strong}>{n.author}</text>
                    <text style={{ ...meta, ...fill }}>{n.source}</text>
                    <Button
                      id={"jump-" + n.id}
                      label={timecode(n.frame, fps)}
                      kind="chip"
                      click={() => jump(n)}
                    />
                  </div>
                  <text style={{ ...text, lineHeight: 19 }}>{n.text}</text>
                  {n.replies?.map((reply, i) => (
                    <text key={i} style={{ ...meta, paddingTop: 3 }}>
                      You · {reply}
                    </text>
                  ))}
                  <div style={{ ...row, gap: 14 }}>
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
                      id={"resolve-" + n.id}
                      label={n.resolved ? "Reopen" : "Resolve"}
                      click={() =>
                        save(
                          notes.map((c) =>
                            c.id === n.id ? { ...n, resolved: !n.resolved } : c,
                          ),
                        )
                      }
                      disabled={!!editor}
                    />
                    <Button
                      id={"tag-" + n.id}
                      label={tagged ? "✓ In prompt" : "@ Add to prompt"}
                      kind="accent"
                      click={() => {
                        select(n.id);
                        toggle(ref);
                      }}
                    />
                  </div>
                </div>
              </div>
            </div>
          );
        })}
      </div>
      <div style={rule} />
      {!showBranch && !editor && (
        <div style={{ ...column, padding: 12, gap: 9, flexShrink: 0 }}>
          <div style={row}>
            <text style={{ ...strong, ...fill }}>
              {agentQuery === undefined ? "Agent draft" : "Insert into Agent"}
            </text>
            {agentQuery === undefined ? (
              <text style={meta}>Type @ to tag layers or comments</text>
            ) : (
              <Button
                id="cancel-insert"
                label="Cancel"
                click={() => forAgent(undefined)}
              />
            )}
          </div>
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
                padding: 8,
                gap: 7,
                background: surface,
                borderWidth: 1,
                borderColor: hairline,
                borderRadius: 14,
              }}
            >
              {!!refs.length && (
                <div
                  style={{
                    ...row,
                    gap: 5,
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
              <Field
                id="draft"
                placeholder="Ask your agent or type @…"
                value={draft}
                update={type}
                lines
              />
              <div style={{ ...row, gap: 10 }}>
                <Button
                  id="mention"
                  label={choosing ? "Close" : "@ Mention"}
                  kind="accent"
                  click={() => {
                    if (query !== undefined)
                      type(draft.slice(0, -query.length - 1));
                    pick(!choosing);
                  }}
                />
                <div style={fill} />
                <Button
                  id="transfer"
                  label="Open in Agent"
                  kind="primary"
                  disabled={(!refs.length && !draft.trim()) || choosing}
                  click={transfer}
                />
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
