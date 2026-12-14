import {
  baseURL,
  sample,
  main,
  props,
  combined,
  conflicts,
  type Action,
  type Key,
  type Cut,
  type Branch,
  roles,
  type Page,
  type Role,
} from "./aero";
import { useDemo, localCut } from "./connection";
import { useState, useEffect } from "preact/hooks";
import { TextField, token as t } from "powermove/components";
import type { BuiltinEnv } from "powermove/builtin";
import {
  initialNotes,
  checkAttachments,
  attachmentLimit,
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
// Like Agent, the prompt owns its draft instead of binding to a project property.
const PromptField = TextField as (
  props: Omit<Parameters<typeof TextField>[0], "binding">,
) => ReturnType<typeof TextField>;
const composerHit = {
  ...row,
  justifyContent: "center",
  flexShrink: 0,
  minWidth: t("metrics.hit"),
  minHeight: t("metrics.hit"),
  width: t("metrics.hit"),
  height: t("metrics.hit"),
  borderRadius: t("metrics.hit"),
};
const composerSurface = t("colors.floating");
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
  return (
    <PromptField
      multiline={lines}
      id={id}
      label={placeholder}
      value={value}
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
  const shared = p.project === sample && p.composition.id === main;
  const { demo, online, send } = useDemo(env, shared);
  // The demo has one local background asset. Use its registered thumbnail
  // instead of putting a path or any image bytes into the panel tree.
  const [poster, setPoster] = useState("");
  useEffect(() => {
    if (!shared || !env.fs) return;
    const fs = env.fs;
    void fs
      .homeDir()
      .then((home) =>
        fs.listDir(
          home +
            "/Library/Application Support/Powermove Aero Preview/media-cache/media-thumbnails",
        ),
      )
      .then((dir) => {
        const files = dir.entries.filter((e) =>
          /^[0-9a-f]{32}\.png$/.test(e.name),
        );
        if (files.length === 1)
          setPoster("thumb/" + files[0].name.slice(0, -4));
      })
      .catch(() => {});
  }, [shared, env]);
  const [local, setNotes] = useState(initial),
    [resolved, showResolved] = useState(false),
    [search, searchFor] = useState(""),
    [error, warn] = useState("");
  const notes = demo?.notes ?? local;
  const [tab, view] = useState<"Comments" | "Sync" | "History" | "Share">(
    "Comments",
  );
  const [draftCut, setCut] = useState<Cut>();
  const [draftPage, setPage] = useState<Page>();
  const [role, setRole] = useState<Role>("Can comment");
  const [tool, setTool] = useState("Beat Markers");
  const [expanded, expand] = useState("");
  const [choices, choose] = useState<Partial<Record<Key, boolean>>>({});
  const [pending, busy] = useState(false);
  const [message, writeMessage] = useState("");
  const [active, select] = useState(initial[0]?.id),
    [editor, compose] = useState<{
      frame: number;
      reply: string;
    }>(),
    [body, write] = useState("");
  const [refs, tag] = useState<Reference[]>([]),
    [draft, type] = useState(""),
    [files, attach] = useState<{ path: string; size: number; name: string }[]>(
      [],
    );
  const [agentQuery, forAgent] = useState<string>();
  useEffect(
    () =>
      env.commands?.register(
        { id: "mention", title: "Mention a layer or comment" },
        ([project, q]) => {
          if (project === p.project) {
            if (typeof q === "string") view("Comments");
            forAgent(typeof q === "string" ? q : undefined);
          }
        },
      ),
    [env, p.project],
  );
  useEffect(() => {
    if (!shared || !env.toolbar) return;
    const remove = env.toolbar.contribute({
      id: "aero-launch",
      zone: "leading",
      label: "Main",
      icon: "point.3.connected.trianglepath.dotted",
      tooltip: "Versions, project sync and sharing",
      onClick: () => navigate("History"),
    });
    return () => remove();
  }, [shared, env]);
  const fps = p.composition.fps;
  const openCount = notes.filter((n) => !n.resolved).length;
  const filterLabel = resolved
    ? `Resolved (${notes.length - openCount}) · Show open comments`
    : `Open (${openCount}) · Show resolved comments`;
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
      if (shared) {
        const added = next.find((n) => !notes.some((x) => x.id === n.id));
        const edited = next.find((n) => notes.find((x) => x.id === n.id) !== n);
        if (added) await send({ type: "comment", note: added });
        else if (edited) {
          const prior = notes.find((n) => n.id === edited.id)!;
          if (prior.resolved !== edited.resolved)
            await send({
              type: "resolve",
              id: edited.id,
              resolved: !!edited.resolved,
            });
          else
            await send({
              type: "reply",
              id: edited.id,
              text: edited.replies!.at(-1)!,
            });
        }
        warn("");
        return true;
      }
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
  async function reply() {
    if (!editor?.reply || !body.trim()) return;
    const id = editor.reply;
    const next = notes.map((n) =>
      n.id === id ? { ...n, replies: [...(n.replies ?? []), body.trim()] } : n,
    );
    if (await save(next)) {
      select(id);
      compose(undefined);
      write("");
    }
  }
  async function pickFiles() {
    if (!env.dialogs || !env.fs) throw Error("File picker unavailable.");
    const paths = await env.dialogs.openFiles({
      title: "Attach files",
      multiple: true,
      showHidden: false,
    });
    if (!paths?.length) return;
    const next = [...files];
    for (const path of paths) {
      if (next.some((f) => f.path === path)) continue;
      const stat = await env.fs.stat(path);
      if (!stat?.isFile) throw Error("Choose a file.");
      next.push({ path, size: stat.size, name: stat.name });
    }
    checkAttachments(next);
    attach(next);
  }
  async function postComment(message: string) {
    if (choosing || (!message.trim() && !refs.length && !files.length)) return;
    const project = (await env.host.query("project")).value as Project;
    if (
      project.project !== p.project ||
      project.composition.id !== p.composition.id
    )
      throw Error("Reopen the original composition.");
    const selection = (await env.host.query("selection")).value as {
      primary?: string;
    };
    const layer =
      refs.find((r) => r.kind === "layer")?.id ??
      project.layers.find((l) => l.id === selection?.primary)?.id;
    const tags = refs.map((r) => {
      const label = referenceLabel(r, p, notes);
      if (!label) throw Error("Remove unavailable tags to post this comment.");
      return "@" + label;
    });
    const note: Note = {
      id: "local-" + Date.now(),
      frame: Math.round(project.time * fps),
      ...(layer ? { layer } : {}),
      author: "You",
      source: "In app",
      text:
        [...tags, message.trim()].filter(Boolean).join(" ") ||
        "See attached files.",
    };
    if (shared) {
      const uploads = [];
      for (const file of files) {
        if (!env.fs) throw Error("File unavailable.");
        const data = await env.fs.readBytes(file.path, {
          maxBytes: attachmentLimit,
        });
        uploads.push({ name: file.name, data });
      }
      await send({ type: "comment", note }, uploads);
    } else {
      // Private comments only reference the selected local files.
      if (files.length)
        note.files = files.map((f) => ({ id: f.path, name: f.name }));
      if (!(await save([note, ...notes]))) return;
    }
    select(note.id);
    showResolved(false);
    searchFor("");
    type("");
    tag([]);
    attach([]);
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
  const choosing = query !== undefined;
  const canPost =
    !pending &&
    !choosing &&
    (files.length > 0 || refs.length > 0 || draft.trim().length > 0);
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

    warn("");
  }
  async function capture() {
    if (!env.workspace) return;
    try {
      warn("");
      await env.workspace.openPanel("agent");
      await env.workspace.runCommand("extension.v4:agent:reviewCapture", [
        p.project,
      ]);
    } catch {
      warn("Couldn’t capture. Check Agent and its attachment limit.");
    }
  }
  async function transfer(ref: Reference) {
    try {
      const value = prompt("", [ref], p, notes);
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
  async function perform(task: () => Promise<unknown>) {
    if (pending) return;
    busy(true);
    warn("");
    try {
      await task();
    } catch (e) {
      warn(String(e).replace(/^Error: /, ""));
    } finally {
      busy(false);
    }
  }
  const run = (a: Action) =>
    perform(async () => {
      await send(a);
      expand("");
      writeMessage("");
    });
  const web = (path: string) =>
    void perform(async () => {
      if (!(await env.shell?.openUrl(baseURL + path)))
        throw Error("Could not open the preview.");
    });
  const btn = (
    id: string,
    label: string,
    click: () => unknown,
    kind: "plain" | "subtle" | "accent" | "primary" = "subtle",
    disabled = false,
  ) => (
    <Button
      key={id}
      id={id}
      label={label}
      kind={kind}
      disabled={disabled || pending}
      click={() => void click()}
    />
  );
  const line = { ...row, gap: 10, flexWrap: "wrap" };
  const heading = (label: string) => (
    <text style={{ ...strong, fontSize: 15, lineHeight: 22 }}>{label}</text>
  );
  const field = (placeholder: string) => (
    <Field
      id="details"
      placeholder={placeholder}
      value={message}
      update={writeMessage}
    />
  );
  function applyVersion(a: Action, cut: Cut) {
    void perform(async () => {
      // Preserve changes made since the last save as a recoverable version.
      const previous = await localCut(env, main, cut);
      try {
        await send({ ...a, backup: previous } as Action);
      } catch (e) {
        await localCut(env, main, previous);
        throw e;
      }
      expand("");
      choose({});
      view("History");
    });
  }
  function still(cut: Cut, height: number) {
    if (!poster) return null;
    return (
      <div
        style={{
          ...column,
          position: "relative",
          height,
          flexGrow: height === 83 ? 1 : 0,
          flexShrink: 0,
          borderRadius: 10,
          overflow: "hidden",
          background: surface,
        }}
      >
        <img
          resource={poster}
          alt="Launch Film"
          style={{ position: "absolute", inset: "fill", borderRadius: 10 }}
        />
        <div
          style={{
            ...column,
            alignItems: "center",
            position: "absolute",
            left: 0,
            right: 0,
            top: Math.max(2, (height * cut.position) / 1080 - height * 0.07),
          }}
        >
          {height > 100 && (
            <text
              style={{
                ...strong,
                position: "absolute",
                top: -height * 0.08,
                fontSize: Math.max(5, height * 0.04),
                lineHeight: height * 0.07,
                color: "#FFCE9D",
              }}
            >
              {cut.kicker}
            </text>
          )}
          <text
            style={{
              ...strong,
              fontSize: Math.max(8, (cut.size * height) / 1100),
              color: "#FFF5EA",
              lineHeight: Math.max(12, height * 0.13),
            }}
          >
            {cut.title}
          </text>
        </div>
      </div>
    );
  }
  function comparison(b: Branch) {
    const current = demo!.history[0].cut,
      other = b.submitted ?? b.cut;
    const overlap = conflicts(b, current);
    return (
      <div style={{ ...column, gap: 12 }}>
        {heading("Review " + b.name)}
        <text style={text}>{b.message}</text>
        {poster && (
          <div style={{ ...row, gap: 10 }}>
            {still(current, 83)}
            {still(other, 83)}
          </div>
        )}
        {!!overlap.length && (
          <text style={meta}>
            {"Both versions changed " +
              overlap.map((k) => (k === "size" ? "title size" : k)).join(", ") +
              ". Choose what to keep."}
          </text>
        )}
        {props
          .filter((k) => current[k] !== other[k])
          .map((k) => (
            <div key={k} style={{ ...column, gap: 5 }}>
              <text style={strong}>
                {k === "position"
                  ? "Title position"
                  : k === "size"
                    ? "Title size"
                    : k === "title"
                      ? "Headline"
                      : "Kicker"}
              </text>
              <div style={line}>
                {[false, true].map((use) => {
                  const selected =
                    choices[k] ??
                    (overlap.includes(k) ? undefined : other[k] !== b.base[k]);
                  return btn(
                    k + use,
                    (use ? (b.id === "ipad" ? "iPad  " : "Edit  ") : "Main  ") +
                      (k === "position"
                        ? (use ? other[k] : current[k]) < 540
                          ? "Higher"
                          : "Lower"
                        : String(use ? other[k] : current[k]).slice(0, 15) +
                          (k === "size" ? " pt" : "")),
                    () => choose({ ...choices, [k]: use }),
                    selected === use ? "primary" : "subtle",
                  );
                })}
              </div>
            </div>
          ))}
        {btn(
          "compare-web",
          "Open larger comparison",
          () => web("/owner#compare/" + encodeURIComponent(b.id)),
          "accent",
        )}
        <div style={line}>
          {btn("back", "Keep separate", () => expand(""), "plain")}
          {btn(
            "merge",
            "Merge into Main",
            () =>
              applyVersion(
                { type: "merge", id: b.id, choices },
                combined(b, current, choices),
              ),
            "primary",
            overlap.some((k) => choices[k] === undefined),
          )}
        </div>
        <text style={meta}>Feedback for the editor</text>
        <div style={{ ...row, height: 30 }}>
          {field("What needs to change?")}
        </div>
        {btn(
          "request",
          "Request changes",
          () => run({ type: "request", id: b.id, message }),
          "subtle",
          !message.trim(),
        )}
      </div>
    );
  }
  function navigate(next: typeof tab) {
    view(next);
    expand("");
    choose({});
    writeMessage("");
    warn("");
  }
  const tabs = shared && (
    <div style={{ ...row, padding: 10, flexShrink: 0 }}>
      <div
        style={{
          ...row,
          ...fill,
          padding: 3,
          borderRadius: 9,
          background: surface,
        }}
      >
        {(["Comments", "History", "Sync", "Share"] as const).map((section) => (
          <button
            key={section}
            id={"tab-" + section}
            label={section}
            onClick={() => navigate(section)}
            style={{
              ...row,
              flexGrow: 1,
              justifyContent: "center",
              height: 26,
              paddingLeft: 5,
              paddingRight: 5,
              borderRadius: 6,
              background:
                tab === section ? t("colors.selected_fill") : "transparent",
            }}
          >
            <text
              style={{
                ...meta,
                fontSize: 12,
                color: tab === section ? text.color : meta.color,
              }}
            >
              {section}
            </text>
          </button>
        ))}
      </div>
    </div>
  );
  if (shared && tab !== "Comments") {
    const comparing = demo?.branches.find(
      (b) => expanded === "compare-" + b.id && b.status === "In review",
    );
    const editing = demo?.branches.find(
      (b) => expanded === "edit-" + b.id && b.status !== "Merged",
    );
    const version = demo?.history.find((v) => expanded === "diff-" + v.id);
    const sync = demo?.projectSync;
    const latest = demo?.history[0];
    const onMac = demo?.history.find((v) => !v.remote) ?? latest;
    const remote = demo?.history.filter((v) => v.remote) ?? [];
    const edit = (b: Branch) => {
      setCut({ ...b.cut });
      writeMessage("");
      expand("edit-" + b.id);
    };
    const review = (b: Branch) => {
      choose({});
      writeMessage("");
      expand("compare-" + b.id);
    };
    const back = () => navigate(tab);
    const title = (label: string) => (
      <div style={{ ...row, gap: 8 }}>
        <text style={{ ...strong, ...fill, fontSize: 15, lineHeight: 22 }}>
          {label}
        </text>
        {btn("back", "Done", back, "accent")}
      </div>
    );
    const input = (
      label: string,
      value: string,
      update: (v: string) => void,
    ) => (
      <div style={{ ...column, gap: 5 }}>
        <text style={meta}>{label}</text>
        <div style={{ ...row, height: 30, flexShrink: 0 }}>
          <Field
            id={"input-" + label}
            placeholder={label}
            value={value}
            update={update}
          />
        </div>
      </div>
    );
    const getLatest = !!remote.length && latest && (
      <div style={{ ...column, gap: 6 }}>
        <text style={{ ...strong, color: accent }}>
          {remote.length === 1
            ? "1 new version on another device"
            : remote.length + " new versions on other devices"}
        </text>
        <div style={line}>
          <text style={{ ...text, ...fill }}>{remote[0].name}</text>
          {btn(
            "latest",
            "Get latest",
            () => applyVersion({ type: "sync" }, latest.cut),
            "primary",
          )}
        </div>
      </div>
    );
    function branchEditor(b: Branch, c: Cut) {
      const changed = props.some((k) => c[k] !== (b.submitted ?? b.base)[k]);
      return (
        <>
          {title(b.name)}
          {still(c, 166)}
          <text style={meta}>
            {b.feedback || "Only you can see these edits until you send them."}
          </text>
          {input("Headline", c.title, (title) => setCut({ ...c, title }))}
          {input("Kicker", c.kicker, (kicker) => setCut({ ...c, kicker }))}
          {(["position", "size"] as const).map((k) => {
            const pos = k === "position",
              step = pos ? 60 : 4,
              min = pos ? 90 : 32,
              max = pos ? 1010 : 180;
            return (
              <div key={k} style={line}>
                <text style={{ ...text, ...fill }}>
                  {(pos ? "Position   " : "Size   ") +
                    c[k] +
                    (pos ? " px" : " pt")}
                </text>
                {btn(
                  k + "-minus",
                  pos ? "Higher" : "Smaller",
                  () => setCut({ ...c, [k]: Math.max(min, c[k] - step) }),
                  "subtle",
                  c[k] <= min,
                )}
                {btn(
                  k + "-plus",
                  pos ? "Lower" : "Larger",
                  () => setCut({ ...c, [k]: Math.min(max, c[k] + step) }),
                  "subtle",
                  c[k] >= max,
                )}
              </div>
            );
          })}
          {btn(
            "from-mac",
            "Use current Mac title edits",
            () => perform(async () => setCut(await localCut(env, main))),
            "accent",
          )}
          <div style={rule} />
          {input("Message to the owner", message, writeMessage)}
          <div style={line}>
            {btn("private", "Save privately", () =>
              run({ type: "edit", id: b.id, cut: c }),
            )}
            {btn(
              "suggest",
              b.submitted ? "Send update" : "Suggest edits",
              () => run({ type: "suggest", id: b.id, cut: c, message }),
              "primary",
              !changed || !message.trim(),
            )}
          </div>
        </>
      );
    }
    function pageEditor(page: Page) {
      return (
        <>
          {title("Review page")}
          {latest && still(latest.cut, 166)}
          {input("Page title", page.heading, (heading) =>
            setPage({ ...page, heading }),
          )}
          {input("Note for reviewers", page.note, (note) =>
            setPage({ ...page, note }),
          )}
          {input("Deadline (YYYY-MM-DD)", page.deadline, (deadline) =>
            setPage({ ...page, deadline }),
          )}
          {(["vote", "download", "dark"] as const).map((k) => (
            <div style={line} key={k}>
              <text style={{ ...text, ...fill }}>
                {k === "vote"
                  ? "Allow voting"
                  : k === "download"
                    ? "Allow frame downloads"
                    : "Dark appearance"}
              </text>
              {btn(
                "toggle-" + k,
                page[k] ? "On" : "Off",
                () => setPage({ ...page, [k]: !page[k] }),
                page[k] ? "primary" : "subtle",
              )}
            </div>
          ))}
          {btn(
            "publish",
            "Save review page",
            () => run({ type: "publish", page }),
            "primary",
            !page.heading.trim(),
          )}
        </>
      );
    }
    return (
      <div style={{ ...column, ...fill, background: t("colors.panel") }}>
        {tabs}
        <div
          key={tab + expanded}
          style={{
            ...column,
            ...fill,
            overflow: "scroll",
            gap: 14,
            padding: 14,
          }}
        >
          {!demo || !latest || !onMac || !sync || !online ? (
            <text style={meta}>Connecting to the local Aero preview…</text>
          ) : comparing ? (
            comparison(comparing)
          ) : editing && draftCut ? (
            branchEditor(editing, draftCut)
          ) : version ? (
            <>
              {title("Compare versions")}
              <text style={strong}>{"This Mac  ·  " + onMac.name}</text>
              {still(onMac.cut, 145)}
              <text style={strong}>{version.name}</text>
              {still(version.cut, 145)}
              {props.every((k) => onMac.cut[k] === version.cut[k]) && (
                <text style={meta}>These title settings match.</text>
              )}
              {props
                .filter((k) => onMac.cut[k] !== version.cut[k])
                .map((k) => (
                  <div key={k} style={{ ...column, gap: 4 }}>
                    <text style={meta}>
                      {
                        {
                          title: "Headline",
                          size: "Title size",
                          position: "Vertical position",
                          kicker: "Kicker",
                        }[k]
                      }
                    </text>
                    <text style={text}>
                      {onMac.cut[k] +
                        "  →  " +
                        version.cut[k] +
                        (k === "size" ? " pt" : k === "position" ? " px" : "")}
                    </text>
                  </div>
                ))}
              <div style={line}>
                {btn("from-version", "Branch from here", () =>
                  expand("from" + version.id),
                )}
                {btn(
                  "restore-version",
                  "Restore…",
                  () => expand("restore" + version.id),
                  "plain",
                )}
              </div>
            </>
          ) : tab === "Sync" ? (
            <>
              {heading("Project sync")}
              {still(onMac.cut, 166)}
              <div style={line}>
                <text style={{ ...strong, ...fill }}>Launch Film</text>
                <text
                  style={{
                    ...meta,
                    color: sync.status === "Synced" ? "#55BE85" : accent,
                  }}
                >
                  {sync.status}
                </text>
              </div>
              <text style={meta}>
                {sync.compositions +
                  " compositions  ·  " +
                  sync.files +
                  " media file" +
                  (sync.files === 1 ? "" : "s") +
                  "  ·  " +
                  Math.round(sync.bytes / 1024) +
                  " KB"}
              </text>
              {btn(
                "toggle-sync",
                sync.enabled ? "Pause sync" : "Turn on sync",
                () => run({ type: "projectSync", enabled: !sync.enabled }),
              )}
              {getLatest}
              <div style={rule} />
              {heading("Devices")}
              {["This Mac", "iPad", "iPhone"].map((name, i) => {
                const separate =
                  i === 1 &&
                  demo.branches.find(
                    (b) => b.id === "ipad" && b.status === "In review",
                  );
                return (
                  <div key={name} style={{ ...row, gap: 12 }}>
                    <div
                      metadata={{
                        symbol: ["laptopcomputer", "ipad", "iphone"][i],
                      }}
                      style={{
                        width: 24,
                        height: 24,
                        symbolSize: 19,
                        color: meta.color,
                      }}
                    />
                    <div style={{ ...column, ...fill, gap: 3 }}>
                      <text style={strong}>{name}</text>
                      <text style={meta}>
                        {i === 0
                          ? "Original project"
                          : separate
                            ? "Offline edits kept separate"
                            : sync.status}
                      </text>
                    </div>
                    {separate &&
                      btn(
                        "offline",
                        "Review",
                        () => review(separate),
                        "accent",
                      )}
                  </div>
                );
              })}
              <div style={rule} />
              <text style={meta}>
                This preview keeps the iPad and iPhone copies on this Mac.
              </text>
              {btn(
                "devices-web",
                "Try an edit from another device",
                () => web("/owner#devices"),
                "accent",
              )}
            </>
          ) : tab === "Share" ? (
            expanded === "page" && draftPage ? (
              pageEditor(draftPage)
            ) : expanded === "invite" || expanded === "access" ? (
              <>
                {title(expanded === "access" ? "Link access" : "People")}
                {expanded === "invite" &&
                  input("Name or email", message, writeMessage)}
                {(expanded === "access"
                  ? (["Restricted", ...roles] as const)
                  : roles
                ).map((r) =>
                  btn(
                    "role-" + r,
                    r,
                    () =>
                      expanded === "access"
                        ? run({ type: "access", role: r })
                        : r !== "Restricted" && setRole(r),
                    r === (expanded === "access" ? demo.access : role)
                      ? "primary"
                      : "subtle",
                  ),
                )}
                {expanded === "invite" && (
                  <div style={line}>
                    {btn(
                      "invite",
                      "Save access",
                      () => run({ type: "invite", role, name: message }),
                      "primary",
                      !message.trim(),
                    )}
                    {demo.people.some((p) => p.name === message) &&
                      btn(
                        "remove",
                        "Remove",
                        () =>
                          run({
                            type: "invite",
                            role: "Remove",
                            name: message,
                          }),
                        "plain",
                      )}
                  </div>
                )}
                <text style={meta}>
                  Preview permissions only. No invitations are sent.
                </text>
              </>
            ) : expanded === "extension" ? (
              <>
                {title(tool)}
                <text style={text}>
                  {tool === "Beat Markers"
                    ? "Mark the beats in an audio layer."
                    : "Give a title a reflective chrome finish."}
                </text>
                {heading("Private access")}
                {demo.shared
                  .filter((x) => x.tool === tool)
                  .map((x) => (
                    <text key={x.name} style={text}>
                      {x.name}
                    </text>
                  ))}
                {input("Name or email", message, writeMessage)}
                {btn(
                  "share",
                  "Share privately",
                  () => run({ type: "share", tool, name: message }),
                  "primary",
                  !message.trim(),
                )}
                {btn(
                  "preview",
                  "Preview extension page",
                  () =>
                    web(
                      "/x/" +
                        (tool === "Beat Markers"
                          ? "beat-markers"
                          : "liquid-chrome"),
                    ),
                  "accent",
                )}
                <text style={meta}>
                  This demo saves access locally. No invitation is sent.
                </text>
              </>
            ) : (
              <>
                {heading("Share Launch Film")}
                {still(latest.cut, 160)}
                <div style={line}>
                  {btn(
                    "open-link",
                    "Open review",
                    () => web("/launch-film"),
                    "primary",
                  )}
                  {btn("copy-link", "Copy link", () =>
                    perform(async () => {
                      await env.clipboard?.writeText(baseURL + "/launch-film");
                      warn("Local link copied.");
                    }),
                  )}
                </div>
                <div style={line}>
                  <text style={{ ...text, ...fill }}>Link access</text>
                  {btn("access", demo.access, () => expand("access"))}
                </div>
                {btn(
                  "customize",
                  "Customize review page",
                  () => {
                    setPage({ ...demo.page });
                    expand("page");
                  },
                  "accent",
                )}
                <div style={rule} />
                <div style={line}>
                  <text style={{ ...strong, ...fill }}>People</text>
                  {btn(
                    "add",
                    "Add person",
                    () => {
                      writeMessage("");
                      setRole("Can comment");
                      expand("invite");
                    },
                    "accent",
                  )}
                </div>
                {demo.people.map((person) => (
                  <div key={person.name} style={line}>
                    <text style={{ ...text, ...fill }}>{person.name}</text>
                    {btn("person-" + person.name, person.role, () => {
                      writeMessage(person.name);
                      setRole(person.role);
                      expand("invite");
                    })}
                  </div>
                ))}
                <div style={rule} />
                {heading("Private extensions")}
                {["Beat Markers", "Liquid Chrome"].map((name) => (
                  <div key={name} style={line}>
                    <text style={{ ...text, ...fill }}>{name}</text>
                    {btn(
                      "extension-" + name,
                      "Share…",
                      () => {
                        setTool(name);
                        writeMessage("");
                        expand("extension");
                      },
                      "accent",
                    )}
                  </div>
                ))}
                <text style={meta}>
                  Links and permissions stay on this Mac.
                </text>
              </>
            )
          ) : (
            <>
              <div style={line}>
                <text style={{ ...strong, ...fill }}>Launch Film · Main</text>
                {btn(
                  "save-version",
                  "Save version…",
                  () => {
                    writeMessage("");
                    expand("save");
                  },
                  "accent",
                )}
              </div>
              {expanded === "save" && (
                <>
                  {input("Version name", message, writeMessage)}
                  {btn(
                    "save",
                    "Save title edits",
                    () =>
                      perform(async () => {
                        const cut = await localCut(env, main);
                        await send({
                          type: "save",
                          name: message,
                          cut,
                          author: "You · Mac",
                        });
                        back();
                      }),
                    "primary",
                    !message.trim(),
                  )}
                </>
              )}
              {getLatest}
              {still(onMac.cut, 148)}
              {heading("Branches")}
              {demo.branches
                .filter((b) => b.status !== "Merged")
                .map((b) => (
                  <div key={b.id} style={{ ...column, gap: 4 }}>
                    <div style={line}>
                      <div style={{ ...column, ...fill, gap: 3 }}>
                        <text style={strong}>{b.name}</text>
                        <text style={meta}>{b.status}</text>
                      </div>
                      {b.status === "In review"
                        ? btn(
                            "review-" + b.id,
                            "Review",
                            () => review(b),
                            "accent",
                          )
                        : btn(
                            "edit-" + b.id,
                            "Edit branch",
                            () => edit(b),
                            "accent",
                          )}
                    </div>
                    {!!b.feedback && <text style={meta}>{b.feedback}</text>}
                  </div>
                ))}
              <div style={rule} />
              {heading("Versions")}
              {demo.history.map((v) => (
                <div key={v.id} style={{ ...column, gap: 5 }}>
                  <button
                    label={v.name}
                    id={"version-" + v.id}
                    onClick={() => {
                      expand(expanded === v.id ? "" : v.id);
                      writeMessage("");
                    }}
                    style={{
                      ...column,
                      gap: 3,
                      paddingTop: 4,
                      paddingBottom: 4,
                    }}
                  >
                    <text style={strong}>{v.name}</text>
                    <text
                      style={{
                        ...meta,
                        color: v.remote ? accent : meta.color,
                      }}
                    >
                      {v.author + (v.remote ? "  ·  Not on this Mac" : "")}
                    </text>
                  </button>
                  {expanded === v.id && (
                    <>
                      <div style={line}>
                        {btn(
                          "compare",
                          "Compare",
                          () => expand("diff-" + v.id),
                          "accent",
                        )}
                        {btn("start", "Branch from here", () =>
                          expand("from" + v.id),
                        )}
                        {btn(
                          "restore",
                          "Restore…",
                          () => expand("restore" + v.id),
                          "plain",
                        )}
                      </div>
                    </>
                  )}
                  {expanded === "restore" + v.id && (
                    <>
                      <text style={meta}>
                        Restore these title settings as a new version?
                      </text>
                      {btn(
                        "confirm",
                        "Restore version",
                        () =>
                          applyVersion({ type: "restore", id: v.id }, v.cut),
                        "primary",
                      )}
                    </>
                  )}
                  {expanded === "from" + v.id && (
                    <>
                      {input("Branch name", message, writeMessage)}
                      {btn(
                        "create",
                        "Create private branch",
                        () =>
                          run({
                            type: "branch",
                            name: message,
                            id: "b" + Date.now(),
                            cut: v.cut,
                          }),
                        "primary",
                        !message.trim(),
                      )}
                    </>
                  )}
                </div>
              ))}
            </>
          )}
        </div>
        {!!error && <text style={{ ...meta, padding: 10 }}>{error}</text>}
      </div>
    );
  }
  return (
    <div style={{ ...column, ...fill, background: t("colors.panel") }}>
      {tabs}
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
        <button
          id="filter-state"
          label={filterLabel}
          title={filterLabel}
          tabIndex={0}
          onClick={() => showResolved(!resolved)}
          style={{
            ...composerHit,
            borderRadius: t("metrics.inner_radius"),
            background: resolved ? t("colors.selected_fill") : "transparent",
          }}
        >
          <div
            metadata={{
              symbol: resolved
                ? "checkmark.circle.fill"
                : "line.3.horizontal.decrease.circle",
            }}
            style={{
              width: t("metrics.composer_symbol"),
              height: t("metrics.composer_symbol"),
              symbolSize: t("metrics.composer_symbol"),
              color: resolved ? accent : meta.color,
            }}
          />
        </button>
      </div>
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
              {"Reply to " +
                notes.find((n) => n.id === editor.reply)?.author +
                "  ·  " +
                timecode(editor.frame, fps)}
            </text>
          </div>
          <Field
            id="body"
            placeholder="Write a reply…"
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
              label="Reply"
              click={reply}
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
                  {n.image &&
                    btn(
                      "capture-" + n.id,
                      "View capture",
                      () => web("/image/" + encodeURIComponent(n.image!)),
                      "accent",
                    )}
                  {n.files?.map((file, i) => (
                    <button
                      key={file.id}
                      id={"file-" + n.id + "-" + i}
                      label={file.name}
                      metadata={{ userGestureOnly: true }}
                      onClick={() =>
                        shared
                          ? web("/file/" + encodeURIComponent(file.id))
                          : void env.shell?.revealInFinder(file.id)
                      }
                      style={{ ...row, gap: 5 }}
                    >
                      <div
                        metadata={{ symbol: "paperclip" }}
                        style={{
                          width: 14,
                          height: 14,
                          symbolSize: 12,
                          color: accent,
                        }}
                      />
                      <text
                        style={{
                          ...meta,
                          ...fill,
                          whiteSpace: "nowrap",
                          textOverflow: "ellipsis",
                          color: accent,
                        }}
                      >
                        {file.name}
                      </text>
                    </button>
                  ))}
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
                      label="@ Add to prompt"
                      kind="accent"
                      click={() => {
                        select(n.id);
                        void transfer(ref);
                      }}
                    />
                  </div>
                </div>
              </div>
            </div>
          );
        })}
      </div>
      {!editor && (
        <div
          style={{
            ...column,
            padding: t("metrics.text_padding"),
            gap: t("space.md"),
            flexShrink: 0,
          }}
        >
          {agentQuery !== undefined && (
            <div style={row}>
              <text style={{ ...strong, ...fill }}>Insert into Agent</text>
              <Button
                id="cancel-insert"
                label="Cancel"
                click={() => forAgent(undefined)}
              />
            </div>
          )}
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
                flexShrink: 0,
                background: composerSurface,
                borderWidth: t("metrics.border"),
                borderColor: hairline,
                borderRadius: t("metrics.composer_radius"),
              }}
            >
              {files.map((f, i) => (
                <div
                  key={f.path}
                  style={{
                    ...row,
                    gap: 6,
                    paddingLeft: 10,
                    paddingRight: 8,
                    paddingTop: 4,
                  }}
                >
                  <div
                    metadata={{ symbol: "paperclip" }}
                    style={{
                      width: 14,
                      height: 14,
                      symbolSize: 12,
                      color: meta.color,
                    }}
                  />
                  <text
                    style={{
                      ...meta,
                      ...fill,
                      whiteSpace: "nowrap",
                      textOverflow: "ellipsis",
                    }}
                  >
                    {f.name}
                  </text>
                  <button
                    id={"remove-file-" + i}
                    label={"Remove " + f.name}
                    disabled={pending}
                    onClick={() =>
                      attach(files.filter((a) => a.path !== f.path))
                    }
                    metadata={{ symbol: "xmark.circle.fill" }}
                    style={{
                      ...composerHit,
                      symbolSize: 13,
                      color: meta.color,
                    }}
                  />
                </div>
              ))}
              {!!refs.length && (
                <div
                  style={{
                    ...row,
                    paddingTop: t("space.md"),
                    paddingLeft: t("space.md"),
                    paddingRight: t("space.md"),
                    gap: t("metrics.gap"),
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
              <PromptField
                id="draft"
                disabled={pending}
                label="leave a comment"
                multiline
                metadata={{
                  placeholder: "leave a comment",
                  submitOnReturn: true,
                }}
                value={draft}
                tabIndex={0}
                onInput={(e) => type(String(e.value ?? ""))}
                onChange={(e) => type(String(e.value ?? ""))}
                onKeyDown={(e) => {
                  e.stopPropagation();
                  if (
                    e.key === "Enter" &&
                    !e.shiftKey &&
                    !e.composing &&
                    !e.repeat &&
                    canPost
                  )
                    void perform(() =>
                      postComment(
                        typeof e.value === "string" ? e.value : draft,
                      ),
                    );
                }}
                style={{
                  fontSize: t("typography.body"),
                  color: t("colors.text"),
                  background: composerSurface,
                  minWidth: t("metrics.hit"),
                }}
              />
              <div
                style={{
                  ...row,
                  height: t("metrics.hit"),
                  marginTop: t("space.xl"),
                  marginBottom: t("space.md"),
                  paddingLeft: t("space.sm"),
                  paddingRight: t("space.md"),
                  gap: t("space.xs"),
                }}
              >
                <button
                  id="attach"
                  role="button"
                  tabIndex={0}
                  label="Attach files"
                  title="Attach files"
                  disabled={pending}
                  metadata={{ symbol: "composer.add", userGestureOnly: true }}
                  style={{
                    ...composerHit,
                    color: t("colors.secondary"),
                    symbolSize: t("metrics.composer_add_symbol"),
                  }}
                  preventDefault={{ keydown: ["Enter", " "] }}
                  onClick={() => void perform(pickFiles)}
                  onKeyDown={(e) => {
                    if (!e.repeat && (e.key === "Enter" || e.key === " "))
                      void perform(pickFiles);
                  }}
                />
                <button
                  id="capture"
                  role="button"
                  label="Capture Window"
                  title="Capture the window or drag over part of it, then mark it up"
                  tabIndex={0}
                  metadata={{
                    symbol: "composer.capture",
                    userGestureOnly: true,
                  }}
                  preventDefault={{ keydown: ["Enter", " "] }}
                  onClick={capture}
                  onKeyDown={(e) => {
                    if (
                      !e.repeat &&
                      !e.metaKey &&
                      !e.ctrlKey &&
                      !e.altKey &&
                      (e.key === "Enter" || e.key === " ")
                    )
                      void capture();
                  }}
                  style={{
                    ...composerHit,
                    color: t("colors.muted"),
                    symbolSize: t("metrics.composer_symbol"),
                  }}
                />
                <div style={{ flexGrow: 1, minWidth: t("space.xs") }} />
                <button
                  id="post-comment"
                  role="button"
                  tabIndex={0}
                  label="Post comment"
                  title="Post comment"
                  disabled={!canPost}
                  onClick={() => void perform(() => postComment(draft))}
                  style={composerHit}
                >
                  <div
                    metadata={{ symbol: "composer.send" }}
                    style={{
                      ...row,
                      justifyContent: "center",
                      width: t("metrics.hit"),
                      height: t("metrics.hit"),
                      borderRadius: t("metrics.inner_radius"),
                      background: t(
                        canPost ? "colors.text" : "colors.composer_send_idle",
                      ),
                      color: canPost ? composerSurface : t("colors.muted"),
                      symbolSize: t("metrics.composer_symbol"),
                    }}
                  />
                </button>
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
