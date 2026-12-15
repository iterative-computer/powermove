import { extensionPage } from "./extension";
import { capture, paintFrame } from "./capture";
import {
  conflicts,
  props,
  roles,
  overview,
  type Cut,
  type BranchComment,
  type Key,
  type Demo,
  type Action,
  type Page,
  type Role,
} from "../aero";
import { releaseClicks } from "./focus";
import { timecode, checkAttachments, type FileUpload } from "../review";
const $ = <T extends HTMLElement = HTMLElement>(sel: string) =>
  document.querySelector<T>(sel)!;
const app = $("#app");
const esc = (s: unknown) =>
  String(s)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
const value = (id: string) => $<HTMLInputElement>("#" + id).value.trim();
const path = location.pathname,
  owner = path === "/owner" || path === "/";
let state: Demo,
  mode = "",
  id = "",
  frame = 135,
  device = "iPad",
  expanded = "",
  draft = "",
  reply = "",
  filter = false,
  files: File[] = [],
  busy = false;
let tags: string[] = [],
  image = "",
  choices: Partial<Record<Key, boolean>> = {},
  editor: Cut,
  custom: Page;
let hide = 0,
  playing = 0;
const icons: Record<string, string> = {
  comments:
    "M5 4h14a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H9l-5 3v-3a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2Z",
  download: "M12 3v12m-5-5 5 5 5-5M5 16v4h14v-4",
  resolve: "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0 M7 12l3 3 7-7",
  reopen: "M4 7v6h6 M4 13a8 8 0 1 1 2 5",
  plus: "M4 12h16M12 4v16",
  capture:
    "M8 4H5a1 1 0 0 0-1 1v3M16 4h3a1 1 0 0 1 1 1v3M4 16v3a1 1 0 0 0 1 1h3M20 16v3a1 1 0 0 1-1 1h-3M11 12a1 1 0 1 0 2 0a1 1 0 1 0-2 0",
  send: "M12 20V4m-7 7 7-7 7 7",
  filter: "M4 7h16M7 12h10M10 17h4",
  Mac: "M3 4h18v13H3zM1 20h22",
  iPad: "M4 2h16v20H4zM10 19h4",
  iPhone: "M6 2h12v20H6zM11 5h2",
};
function svg(name: string) {
  return (
    '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" aria-hidden="true"><path d="' +
    icons[name] +
    '"/></svg>'
  );
}
// Each person keeps one color, as in the revision preview.
const whoTone = (name: string) =>
  ({ Dana: "#1688ee", Rui: "#25b384", Mara: "#a56de2" })[name] ?? "#4e6473";
const at = (value: number, min: number, max: number) =>
  ' class="slider" style="--at:' + (value - min) / (max - min) + '"';
function fillSlider(el: HTMLInputElement) {
  el.style.setProperty(
    "--at",
    String((+el.value - +el.min) / (+el.max - +el.min)),
  );
}
function btn(label: string, act: string, cls = "", off = false) {
  return (
    '<button class="' +
    (cls === "primary" ? "pill" : cls) +
    '" data-act="' +
    esc(act) +
    '" ' +
    (off ? "disabled" : "") +
    ">" +
    esc(label) +
    "</button>"
  );
}
function icon(name: string, label: string, act: string, cls = "") {
  return (
    '<button class="icon ' +
    cls +
    '" data-act="' +
    esc(act) +
    '" aria-label="' +
    esc(label) +
    '" title="' +
    esc(label) +
    '">' +
    svg(name) +
    "</button>"
  );
}
const row = (s: string, extra = "") =>
  '<div class="row ' + extra + '">' + s + "</div>";
const h = (s: string) => "<h2>" + esc(s) + "</h2>";
const sub = (s: string) => "<small>" + esc(s) + "</small>";
function toast(s: string) {
  $("#toast").textContent = s;
  clearTimeout(hide);
  hide = window.setTimeout(() => ($("#toast").textContent = ""), 3300);
}
const time = (n: number) => timecode(n - (n % 30), 30);
const head = () => state.history[0].cut;
const branch = () => state.branches.find((b) => b.id === id)!;
const version = () => state.history.find((v) => v.id === id)!;
const go = (page: string) => {
  if (location.hash === "#" + page) navigate();
  else location.hash = page;
};
const input = (id: string, label: string, v = "") =>
  '<input id="' +
  id +
  '" aria-label="' +
  esc(label) +
  '" placeholder="' +
  esc(label) +
  '" value="' +
  esc(v) +
  '">';
const select = (id: string, items: readonly string[], v: string) =>
  '<select aria-label="' +
  esc(id) +
  '" id="' +
  esc(id) +
  '">' +
  items
    .map(
      (k) =>
        "<option " + (k === v ? "selected" : "") + ">" + esc(k) + "</option>",
    )
    .join("") +
  "</select>";
const isTool = path.startsWith("/x/");
const canSuggest = () =>
  owner || ["Can edit", "Can suggest", "Can merge"].includes(state.access);
const link = (suffix = "/launch-film") => location.origin + suffix;
const currentTool = () =>
  path.endsWith("chrome") ? "Liquid Chrome" : "Beat Markers";
async function read(): Promise<Demo> {
  const r = await fetch("/state");
  if (!r.ok) throw Error("Open the local preview.");
  return r.json();
}
async function post(path: string, data: unknown) {
  const res = await fetch(path, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(data),
  });
  const result = await res.json();
  if (!res.ok) {
    if (res.status === 409) {
      state = await read();
      render();
    }
    throw Error(result.error || "Could not save.");
  }
  return result;
}
async function send(action: Action, uploads?: FileUpload[]) {
  state = await post("/state", {
    revision: state.revision,
    action: { ...action, fromWeb: true },
    files: uploads,
  });
}
function film(c: Cut) {
  const y = c.position / 10.8;
  return (
    '<div class="film"><span class="kicker" style="top:' +
    (y - 8.89) +
    '%">' +
    esc(c.kicker) +
    '</span><span style="top:' +
    y +
    "%;font-size:" +
    c.size / 19.2 +
    'cqw">' +
    esc(c.title) +
    "</span></div>"
  );
}
let commentsVisible = true;
function publicReview() {
  return !owner && mode === "comments" && state.access !== "Restricted";
}
function viewer(c: Cut) {
  return (
    (publicReview() ? '<div class="screen">' + film(c) + "</div>" : film(c)) +
    '<div class="playbar">' +
    btn(playing ? "Ⅱ" : "▶", "play") +
    '<span id="clock">' +
    time(frame) +
    '</span><input aria-label="Frame" type="range" id="frame" min="0" max="450" value="' +
    frame +
    '"' +
    at(frame, 0, 450) +
    '><span>0:15</span></div><div class="markers">' +
    state.notes
      .filter(
        (n) =>
          !n.resolved &&
          (mode === "edit" || mode === "compare"
            ? n.branchId === id
            : !n.branchId),
      )
      .map(
        (n) =>
          '<button style="left:' +
          n.frame / 4.5 +
          "%;--who:" +
          whoTone(n.author) +
          '" data-act="seek:' +
          n.frame +
          '" aria-label="' +
          esc(n.author + " " + time(n.frame)) +
          '">' +
          esc(n.author[0]) +
          "</button>",
      )
      .join("") +
    "</div>"
  );
}
function setFrame(n: number) {
  frame = n;
  const slider = $<HTMLInputElement>("#frame");
  if (slider) {
    slider.value = String(n);
    fillSlider(slider);
    $("#clock").textContent = time(n);
  }

  const scene = $(".viewer .film");
  if (scene) scene.style.backgroundSize = 100 + n / 45 + "% auto";
}
function stop() {
  clearInterval(playing);
  playing = 0;
}
function play() {
  if (playing) {
    stop();
    render();
    return;
  }
  if (frame >= 450) frame = 0;
  const start = performance.now(),
    offset = frame;
  playing = window.setInterval(() => {
    setFrame(
      Math.min(450, offset + Math.floor((performance.now() - start) * 0.03)),
    );
    if (frame === 450) {
      stop();
      render();
    }
  }, 33);
  render();
}
function notes() {
  const readOnly = !owner && state.access === "Can view";
  return (
    row(
      h("Comments") +
        icon(
          "filter",
          filter ? "Show open comments" : "Show resolved comments",
          "filter",
          filter ? "selected" : "",
        ),
      "spread",
    ) +
    '<div class="scroll">' +
    (state.notes
      .filter((n) => !n.branchId && !!n.resolved === filter)
      .map(
        (n) =>
          "<article>" +
          row(
            '<span class="avatar" style="--who:' +
              whoTone(n.author) +
              '">' +
              esc(n.author[0]) +
              "</span><strong>" +
              esc(n.author) +
              '</strong><small class="grow">' +
              esc(
                state.branches.find((b) => b.id === n.branchId)?.name ??
                  n.source,
              ) +
              "</small>" +
              btn(time(n.frame), "seek:" + n.frame, "action"),
          ) +
          '<div class="body"><p>' +
          esc(n.text) +
          "</p>" +
          (n.change
            ? sub(
                overview(n.change)
                  .map((d) => d.title + " " + d.from + " → " + d.to)
                  .join(" · ") +
                  (n.denied
                    ? " · Denied"
                    : n.resolved
                      ? " · Applied"
                      : " · Waiting for review in Powermove"),
              )
            : "") +
          (n.image
            ? '<a href="/image/' +
              encodeURIComponent(n.image) +
              '" target="_blank"><img class="thumb" alt="Marked capture" src="/image/' +
              encodeURIComponent(n.image) +
              '"></a>'
            : "") +
          (n.files ?? [])
            .map(
              (f) =>
                '<a class="attachment" download href="/file/' +
                encodeURIComponent(f.id) +
                '">' +
                esc(f.name) +
                "</a>",
            )
            .join("") +
          (n.replies ?? []).map((r) => sub(r)).join("") +
          (readOnly
            ? ""
            : row(
                (!n.resolved ? btn("Reply", "reply:" + n.id, "quiet") : "") +
                  btn(
                    tags.includes(n.id) ? "✓ In prompt" : "@ Add to prompt",
                    "tag:" + n.id,
                    "quiet",
                  ) +
                  // A proposed change edits the project, so the app decides it.
                  (n.change
                    ? ""
                    : icon(
                        n.resolved ? "reopen" : "resolve",
                        n.resolved ? "Reopen" : "Resolve",
                        "resolve:" + n.id,
                        "resolve",
                      )),
                "note-actions",
              )) +
          "</div></article>",
      )
      .join("") ||
      sub(filter ? "No resolved comments." : "No open comments.")) +
    "</div>" +
    (readOnly ? sub("View only") : composer())
  );
}
function items() {
  return [
    ...["Title", "Text above title", "Atmosphere.jpg"].map((n) => ({
      id: n,
      label: n,
    })),
    ...state.notes
      .filter((n) => !n.branchId)
      .map((n) => ({
        id: n.id,
        label: n.author + " · " + time(n.frame) + "  " + n.text,
      })),
  ];
}
function picker() {
  const q = draft.match(/(?:^|\s)@([^\s@]*)$/)?.[1];
  if (q === undefined) return "";
  return (
    '<div class="picker">' +
    (items()
      .filter(
        (i) =>
          !tags.includes(i.id) &&
          i.label.toLowerCase().includes((q || "").toLowerCase()),
      )
      .map((i) => btn(i.label, "tag:" + i.id))
      .join("") || sub("No matches")) +
    "</div>"
  );
}
async function uploads() {
  return Promise.all(
    files.map(
      (file) =>
        new Promise<FileUpload>((resolve, reject) => {
          const reader = new FileReader();
          reader.onload = () =>
            resolve({
              name: file.name,
              data: String(reader.result).split(",")[1],
            });
          reader.onerror = () => reject(Error("Couldn’t read " + file.name));
          reader.readAsDataURL(file);
        }),
    ),
  );
}
function composer() {
  const name = state.notes.find((n) => n.id === reply)?.author;
  return (
    (canSuggest() && tags.length
      ? btn("Try edits on a private branch", "assist", "action")
      : "") +
    (name
      ? row(
          sub("Reply to " + name) + btn("Cancel", "reply:", "quiet"),
          "spread",
        )
      : "") +
    '<div class="composer"><div id="picker">' +
    picker() +
    "</div>" +
    (image
      ? '<button data-act="discard" title="Remove capture"><img class="thumb" alt="Remove capture" src="' +
        image +
        '"></button>'
      : "") +
    tags
      .map((id) => {
        const note = state.notes.find((n) => n.id === id);
        const description = note
          ? note.author + " · " + time(note.frame) + " · " + note.text
          : id;
        return (
          '<button class="prompt-ref" data-act="tag:' +
          esc(id) +
          '" title="' +
          esc(description) +
          '" aria-label="Remove ' +
          esc(description) +
          '"><b>' +
          (note ? esc(Array.from(note.author)[0]) : "▱") +
          "</b><span>" +
          esc(note?.text ?? id) +
          "</span>×</button>"
        );
      })
      .join("") +
    files
      .map((f, i) => btn(f.name + " ×", "remove-file:" + i, "chip attachment"))
      .join("") +
    '<textarea id="draft" aria-label="Comment" rows="1" placeholder="' +
    (reply ? "Write a reply…" : "Leave a comment") +
    '">' +
    esc(draft) +
    "</textarea>" +
    row(
      (!reply ? icon("plus", "Attach files", "plus") : "") +
        (!reply
          ? icon("capture", "Capture part of the window", "capture")
          : "") +
        '<div class="grow"></div>' +
        icon("send", reply ? "Post reply" : "Post comment", "post", "send"),
    ) +
    "</div>"
  );
}
const labels = {
  title: "Title",
  kicker: "Text above title",
  size: "Title size",
  position: "Title position",
};
function controls() {
  return props
    .map(
      (k) =>
        "<label>" +
        labels[k] +
        (typeof editor[k] === "number"
          ? '<output id="out-' +
            k +
            '">' +
            editor[k] +
            '</output><input type="range" aria-label="' +
            labels[k] +
            '" id="cut-' +
            k +
            '" min="' +
            (k === "size" ? 32 : 90) +
            '" max="' +
            (k === "size" ? 180 : 1010) +
            '" value="' +
            editor[k] +
            '"' +
            at(+editor[k], k === "size" ? 32 : 90, k === "size" ? 180 : 1010) +
            ">"
          : input("cut-" + k, labels[k], String(editor[k]))) +
        "</label>",
    )
    .join("");
}
function devices() {
  const sync = state.projectSync,
    ipad = state.branches.find(
      (b) => b.id === "ipad" && b.status === "In review",
    );
  return (
    h("Project sync") +
    film(head()) +
    row(h("Launch Film") + sub(sync.status), "spread") +
    sub(
      sync.compositions +
        " compositions · " +
        sync.files +
        " media file" +
        (sync.files === 1 ? "" : "s") +
        " · " +
        Math.round(sync.bytes / 1024) +
        " KB",
    ) +
    btn(sync.enabled ? "Pause sync" : "Turn on sync", "toggle-sync") +
    ["Mac", "iPad", "iPhone"]
      .map((name) =>
        row(
          svg(name) +
            '<div class="grow"><strong>' +
            name +
            "</strong><br>" +
            sub(name === "Mac" ? "Original project" : sync.status) +
            "</div>" +
            (name === "iPad" && ipad
              ? btn("Review", "compare:ipad", "action")
              : ""),
          "device",
        ),
      )
      .join("") +
    h("Try an edit from another device") +
    select("device", ["iPad", "iPhone"], device) +
    row(
      btn("Save version", "save-device") + btn("Save offline edits", "offline"),
      "spread",
    ) +
    sub(
      "The demo keeps copies of the project and its media on this Mac. Offline edits stay separate until reviewed.",
    )
  );
}
function history() {
  return (
    h("History") +
    state.history
      .map(
        (v) =>
          '<button class="version" data-act="expand:' +
          esc(v.id) +
          '"><strong>' +
          esc(v.name) +
          "</strong>" +
          sub(v.author + (v.remote ? " · Not on this Mac" : "")) +
          "</button>" +
          (expanded === v.id
            ? row(
                btn("Compare", "version:" + v.id, "action") +
                  btn("Branch from here", "branch:" + v.id) +
                  btn("Restore…", "restore:" + v.id, "quiet"),
                "wrap",
              )
            : ""),
      )
      .join("") +
    "<hr>" +
    h("Branches") +
    state.branches
      .map(
        (b) =>
          "<div>" +
          row(
            "<strong>" + esc(b.name) + "</strong>" + sub(b.status),
            "spread",
          ) +
          row(
            (b.status === "In review"
              ? btn("Review", "compare:" + b.id, "action")
              : "") +
              (b.status !== "Merged"
                ? btn("Edit privately", "edit:" + b.id, "quiet")
                : ""),
          ) +
          "</div>",
      )
      .join("") +
    input("branchName", "New branch name") +
    btn("Create branch", "branch:", "primary")
  );
}
function pendingComments(): BranchComment[] {
  return JSON.parse(localStorage.getItem("branch-draft-" + id) ?? "[]");
}
function branchDiscussion(privateDraft: boolean) {
  const queued = privateDraft ? pendingComments() : [];
  const shared = state.notes.filter((n) => n.branchId === id && !n.resolved);
  return (
    "<hr>" +
    h("Comments") +
    shared
      .map(
        (n) =>
          row(btn(time(n.frame), "seek:" + n.frame, "action") + sub(n.author)) +
          "<p>" +
          esc(n.text) +
          "</p>" +
          (n.replies ?? []).map((r) => sub(r)).join(""),
      )
      .join("") +
    queued
      .map(
        (n) =>
          row(
            btn(time(n.frame), "seek:" + n.frame, "action") +
              sub("Private") +
              btn("Remove", "remove-comment:" + n.id, "quiet"),
          ) +
          "<p>" +
          esc(n.text) +
          "</p>",
      )
      .join("") +
    row(
      input("branch-comment", "Leave a comment") +
        icon("send", "Post comment", "branch-comment", "send"),
    ) +
    (privateDraft
      ? sub("Comments go with your branch when you submit it.")
      : "")
  );
}
function comparison() {
  const b = branch(),
    other = b.submitted!,
    overlap = conflicts(b, head());
  return (
    h("Review " + b.name) +
    branchDiscussion(false) +
    (overlap.length
      ? sub(
          "Both versions changed " +
            overlap.map((k) => labels[k].toLowerCase()).join(", ") +
            ". Choose what to keep.",
        )
      : "") +
    props
      .filter((k) => other[k] !== head()[k])
      .map((k) => {
        const use =
          choices[k] ??
          (overlap.includes(k) ? undefined : other[k] !== b.base[k]);
        return (
          h(labels[k]) +
          row(
            btn(
              "Main · " + head()[k],
              "main:" + k,
              use === false ? "selected" : "",
            ) + btn("Edit · " + other[k], "other:" + k, use ? "selected" : ""),
            "choices",
          )
        );
      })
      .join("") +
    row(
      btn("Keep separate", "history", "quiet") +
        btn(
          "Merge into Main",
          "merge",
          "primary",
          overlap.some((k) => choices[k] === undefined),
        ),
      "spread",
    ) +
    "<hr>" +
    input("feedback", "What needs to change?") +
    btn("Request changes", "request")
  );
}
function access() {
  return (
    h("People") +
    input("person", "Name or email") +
    row(
      select("role", roles, "Can suggest") +
        btn("Add person", "invite", "primary"),
      "spread",
    ) +
    state.people
      .map((p, i) =>
        row(
          '<span class="grow">' +
            esc(p.name) +
            "</span>" +
            select("person-" + i, [...roles, "Remove"], p.role),
        ),
      )
      .join("") +
    "<hr>" +
    h("Anyone with the link") +
    select("access", ["Restricted", ...roles], state.access) +
    btn("Copy review link", "copy") +
    btn("Customize link page", "customize") +
    sub("Access and invitations are simulated on this Mac. No email is sent.")
  );
}
function customize() {
  return (
    h("Customize this link") +
    input("heading", "Page title", custom.heading) +
    input("note", "Client note", custom.note) +
    (["vote", "download", "dark"] as const)
      .map(
        (k, i) =>
          '<label class="row"><input type="checkbox" id="' +
          k +
          '" ' +
          (custom[k] ? "checked" : "") +
          ">" +
          ["Vote between cuts", "Download frame", "Dark background"][i] +
          "</label>",
      )
      .join("") +
    '<label>Countdown<input type="date" id="deadline" value="' +
    esc(custom.deadline) +
    '"></label>' +
    input("ask", "Add a vote, countdown or download…") +
    btn("Preview changes", "custom-agent") +
    btn("Publish locally", "publish", "primary") +
    sub(
      "The demo understands votes, downloads, light or dark backgrounds and dates like 2027-01-15.",
    )
  );
}
function extensions() {
  return (
    h("Made by you") +
    ["Beat Markers", "Liquid Chrome"]
      .map(
        (name, i) =>
          "<article>" +
          h(name) +
          sub(
            (i ? "Effect · v2.1" : "Panel · v1.3") +
              " · Shared with " +
              state.shared.filter((t) => t.tool === name).length,
          ) +
          row(
            '<a class="btn" href="/x/' +
              (i ? "liquid-chrome" : "beat-markers") +
              '">Live preview</a>' +
              btn("Copy link", "tool-link:" + i, "action"),
          ) +
          row(
            input("recipient" + i, "Name or email") +
              btn("Share", "share-tool:" + i),
          ) +
          "</article>",
      )
      .join("") +
    h("In this project") +
    sub(state.installed.join(" · ") || "No extensions enabled.") +
    btn("Review project extensions", "bundle")
  );
}
function display(c: Cut) {
  const p = mode === "customize" ? custom : state.page;
  let out =
    (publicReview() ? "" : h(p.heading)) +
    (p.note ? "<p>" + esc(p.note) + "</p>" : "") +
    viewer(c);
  if (p.deadline && Number.isFinite(Date.parse(p.deadline)))
    out += sub(
      Math.max(0, Math.ceil((Date.parse(p.deadline) - Date.now()) / 86400000)) +
        " days to launch · " +
        p.deadline,
    );
  if (p.vote)
    out += row(
      h("Which cut?") +
        ["Main", "Alternate"]
          .map((name) =>
            btn(
              name +
                " · " +
                Object.values(state.votes).filter((v) => v === name).length,
              "vote:" + name,
              state.votes.You === name ? "selected" : "",
            ),
          )
          .join("") +
        btn("Switch cut", "switch", "quiet"),
      "wrap",
    );
  if (p.download && !publicReview()) out += btn("Download frame", "download");
  return out;
}
let alternate = false;
function render() {
  if (isTool) {
    if (!$(".ext-head"))
      extensionPage(app, currentTool() === "Liquid Chrome", currentTool());
    return;
  }
  const oldScroll = $(".scroll")?.scrollTop || 0;
  const page = mode === "customize" ? custom : state.page;
  document.body.classList.toggle("light", !page.dark);
  let stage = display(alternate ? state.history[1].cut : head()),
    side = "";
  const split = (a: Cut, b: Cut, l: string, r: string) =>
    '<div class="split"><div class="stack">' +
    h(l) +
    film(a) +
    '</div><div class="stack">' +
    h(r) +
    film(b) +
    "</div></div>";
  if (!owner && state.access === "Restricted") {
    stage = h("This review is private.");
    side = sub("Ask the owner for access.");
  } else
    switch (mode) {
      case "devices":
        stage = viewer(editor) + h("Editing offline on " + device) + controls();
        side = devices();
        break;
      case "history":
        side = history();
        break;
      case "compare": {
        const b = branch();
        stage =
          split(head(), b.submitted!, "Main", b.name) +
          h("Viewer") +
          viewer(b.submitted!);
        side = comparison();
        break;
      }
      case "version": {
        const v = version();
        stage = split(head(), v.cut, "Main", v.name);
        side =
          h(v.name) +
          sub(v.author) +
          props
            .filter((k) => head()[k] !== v.cut[k])
            .map((k) =>
              row(h(labels[k]) + sub(head()[k] + " → " + v.cut[k]), "spread"),
            )
            .join("") +
          btn("Branch from here", "branch:" + id) +
          btn("Restore…", "restore:" + id) +
          btn("Back to History", "history");
        break;
      }
      case "edit": {
        const b = branch();
        stage =
          viewer(editor) +
          split(
            b.submitted ?? head(),
            editor,
            b.submitted ? "Last suggestion" : "Main",
            "My edits",
          );
        side =
          h(b.name) +
          sub(b.status) +
          (b.feedback ? "<p>" + esc(b.feedback) + "</p>" : "") +
          controls() +
          btn("Save privately", "save-edit") +
          branchDiscussion(true) +
          sub(b.name + " → Main") +
          btn(
            b.submitted ? "Submit update" : "Submit branch",
            "suggest",
            "primary",
          ) +
          btn("Back", owner ? "history" : "comments", "quiet");
        break;
      }
      case "share":
        side = access();
        break;
      case "customize":
        side = customize();
        break;
      case "extensions":
        side = extensions();
        break;
      case "bundle":
        side =
          h("This project uses two extensions") +
          sub(
            "Beat Markers reads audio and adds markers. Liquid Chrome changes the look of text.",
          ) +
          btn("Enable both in demo", "both", "primary") +
          btn("Open without them", "comments");
        break;
      default:
        side = notes();
    }
  const section = ["edit", "compare", "version"].includes(mode)
    ? "history"
    : mode === "customize"
      ? "share"
      : mode === "bundle"
        ? "extensions"
        : mode;
  const focusTabs = app.querySelector('[role="tab"]:focus') !== null;
  const nav = owner
    ? '<nav role="tablist" aria-label="Project sections">' +
      ["Comments", "History", "Sync", "Share", "Extensions"]
        .map((name) => {
          const target = name === "Sync" ? "devices" : name.toLowerCase();
          const selected = section === target;
          return `<button id="tab-${target}" role="tab" aria-selected="${selected}" aria-controls="aero-view aero-sidebar" tabindex="${selected ? 0 : -1}" data-act="${target}">${name}</button>`;
        })
        .join("") +
      "</nav>"
    : "";
  const panel = owner
    ? ` role="tabpanel" aria-labelledby="tab-${esc(section)}"`
    : "";
  const reviewPage = publicReview();
  app.classList.toggle("public-review", reviewPage);
  app.classList.toggle("hide-comments", reviewPage && !commentsVisible);
  const reviewHeader = () =>
    '<header><img src="/wordmark.svg" class="review-wordmark" alt="Powermove"><div class="grow"></div><h1>' +
    esc(page.heading) +
    "</h1>" +
    (canSuggest() ? btn("Make edits", "branch:") : "") +
    btn("Copy link", "copy") +
    icon(
      "comments",
      commentsVisible ? "Hide comments" : "Show comments",
      "toggle-comments",
      commentsVisible ? "selected" : "",
    ) +
    (page.download ? icon("download", "Download frame", "download") : "");
  const header = reviewPage
    ? reviewHeader()
    : '<header><img src="/wordmark.svg" class="review-wordmark" alt="Powermove"><span class="hide-small">' +
      sub("Local demo") +
      '</span><div class="grow"></div><h1>Launch Film</h1>' +
      (owner
        ? '<a class="btn" href="/launch-film/revisions" target="_blank" rel="noopener">Revision preview</a>' +
          '<a class="btn" href="/launch-film" target="_blank">View link</a>'
        : !isTool && canSuggest()
          ? btn("Make edits", "branch:")
          : "");
  app.innerHTML =
    header +
    '</header><div class="workspace"><section class="stage">' +
    nav +
    '<div class="viewer" id="aero-view"' +
    panel +
    ">" +
    stage +
    "</div>" +
    '</section><aside id="aero-sidebar"' +
    panel +
    ">" +
    side +
    "</aside></div>";
  const activeTab = app.querySelector<HTMLElement>(
    '[role="tab"][aria-selected="true"]',
  );
  if (activeTab) {
    if (focusTabs) activeTab.focus({ preventScroll: true });
    const bar = activeTab.parentElement!;
    if (bar.scrollWidth > bar.clientWidth)
      bar.scrollLeft =
        activeTab.offsetLeft - (bar.clientWidth - activeTab.offsetWidth) / 2;
  }
  if ($(".scroll")) $(".scroll").scrollTop = oldScroll;
  setFrame(frame);
}
function navigate() {
  stop();
  const [page, key] = location.hash.slice(1).split("/");
  id = decodeURIComponent(key || "");
  mode = page || (owner ? "devices" : "comments");
  if (!owner && !(mode === "edit" && canSuggest())) mode = "comments";
  if (mode === "edit" && (!branch() || branch().status === "Merged"))
    mode = "comments";
  if (
    (mode === "compare" && branch()?.status !== "In review") ||
    (mode === "version" && !version())
  )
    mode = "history";
  if (mode === "devices" && ["Mac", "iPad", "iPhone"].includes(id)) device = id;
  editor = { ...(mode === "edit" ? branch().cut : head()) };
  custom = { ...state.page };
  choices = {};
  render();
}
async function createBranch(v: string, assist = false) {
  if (!canSuggest()) return;
  const key = crypto.randomUUID(),
    name = $("#branchName") ? value("branchName") : "";
  const base = state.history.find((x) => x.id === v)?.cut ?? head();
  await send({
    type: "branch",
    id: key,
    cut: base,
    name: name || "My edits " + (state.branches.length + 1),
  });
  if (assist) {
    const request = [
      draft,
      ...state.notes.filter((n) => tags.includes(n.id)).map((n) => n.text),
    ].join(" ");
    const cut = { ...base };
    if (/up|higher|sky|room/i.test(request)) cut.position = 225;
    if (/down|lower/i.test(request)) cut.position = 910;
    if (/smaller|shrink/i.test(request)) cut.size = Math.max(32, cut.size - 16);
    if (/larger|bigger/i.test(request)) cut.size = Math.min(180, cut.size + 16);
    await send({ type: "edit", id: key, cut });
    toast(
      JSON.stringify(cut) === JSON.stringify(base)
        ? "Adjust the title manually for this request."
        : "Sample title edit ready for review.",
    );
  }
  go("edit/" + key);
}
async function action(command: string) {
  const [what, key] = command.split(":");
  if (what === "play") {
    play();
    return;
  }
  stop();
  switch (what) {
    case "seek":
      setFrame(+key);
      break;
    case "expand":
      expanded = expanded === key ? "" : key;
      break;
    case "plus": {
      const picker = document.createElement("input");
      picker.type = "file";
      picker.multiple = true;
      picker.onchange = () => {
        try {
          const next = [...files, ...Array.from(picker.files ?? [])];
          checkAttachments(next);
          files = next;
          render();
          $("#draft")?.focus();
        } catch (e) {
          toast((e as Error).message);
        }
      };
      picker.click();
      return;
    }
    case "remove-file":
      files.splice(Number(key), 1);
      break;
    case "reply":
      if (image || files.length)
        throw Error("Post or remove the attachments first.");
      reply = key;
      break;
    case "toggle-comments":
      commentsVisible = !commentsVisible;
      break;
    case "filter":
      filter = !filter;
      break;
    case "tag":
      tags = tags.includes(key)
        ? tags.filter((t) => t !== key)
        : [...tags, key];
      draft = draft.replace(/@[^\s@]*$/, "");

      break;
    case "discard":
      image = "";
      break;
    case "capture":
      render();
      await capture((png) => {
        if (png) image = png;
        render();
      });
      return;
    case "post": {
      const text = [
        ...tags.map(
          (t) =>
            "@" +
            items()
              .find((i) => i.id === t)
              ?.label.split("  ")[0],
        ),
        draft.trim(),
      ]
        .filter(Boolean)
        .join(" ");
      if (!text && !image && !files.length)
        throw Error("Add a comment or an attachment.");
      if (reply) await send({ type: "reply", id: reply, text });
      else {
        const attachment = image
          ? (await post("/image", { image })).id
          : undefined;
        await send(
          {
            type: "comment",
            note: {
              id: crypto.randomUUID(),
              text:
                text || (image ? "See marked frame." : "See attached files."),
              image: attachment,
              frame,
              source: "Web review",
              author: "You",
            },
          },
          await uploads(),
        );
        files = [];
      }
      reply = "";
      draft = "";
      image = "";
      tags = [];

      filter = false;
      break;
    }
    case "resolve":
      await send({ type: "resolve", id: key, resolved: !filter });
      break;
    case "toggle-sync":
      await send({ type: "projectSync", enabled: !state.projectSync.enabled });
      break;
    case "save-device":
      await send({
        type: "save",
        name: device + " title edit",
        author: "You · " + device,
        cut: editor,
        remote: true,
      });
      toast("Open Sync on the Mac to review the new version.");
      break;
    case "offline": {
      const key = crypto.randomUUID();
      if (JSON.stringify(editor) === JSON.stringify(head()))
        throw Error("Make a title edit first.");
      await send({
        type: "branch",
        id: key,
        cut: head(),
        name: device + " offline edit",
      });
      await send({ type: "edit", id: key, cut: editor });
      await send({
        type: "suggest",
        id: key,
      });
      go("compare/" + key);
      return;
    }
    case "restore":
      if (confirm("Restore the title as a new version?")) {
        await send({ type: "restore", id: key });
        go("history");
        return;
      }
      break;
    case "assist":
    case "branch":
      await createBranch(key, what === "assist");
      return;
    case "remove-comment":
    case "branch-comment": {
      const keyName = "branch-draft-" + id;
      if (what === "remove-comment") {
        localStorage.setItem(
          keyName,
          JSON.stringify(pendingComments().filter((c) => c.id !== key)),
        );
        break;
      }
      const text = value("branch-comment");
      if (!text || text.length > 4000)
        throw Error("Write a comment of up to 4,000 characters.");
      const comment = { id: crypto.randomUUID(), frame, text };
      if (mode === "edit") {
        localStorage.setItem(
          keyName,
          JSON.stringify([...pendingComments(), comment]),
        );
      } else {
        await send({
          type: "comment",
          note: {
            ...comment,
            branchId: id,
            author: "Owner",
            source: "Web review",
          },
        });
      }
      break;
    }
    case "save-edit":
      await send({ type: "edit", id, cut: editor });
      toast("Saved privately.");
      break;
    case "suggest": {
      if (value("branch-comment"))
        throw Error("Post or clear your draft comment first.");
      await send({
        type: "suggest",
        id,
        cut: editor,
        comments: pendingComments(),
      });
      localStorage.removeItem("branch-draft-" + id);
      toast("Branch submitted for review.");
      go(owner ? "history" : "comments");
      return;
    }
    case "request":
      await send({ type: "request", id, frame, message: value("feedback") });
      go("history");
      return;
    case "main":
    case "other":
      choices[key as Key] = what === "other";
      break;
    case "merge":
      await send({ type: "merge", id, choices });
      go("history");
      return;
    case "invite":
      await send({
        type: "invite",
        name: value("person"),
        role: value("role") as Role,
      });
      break;
    case "copy":
    case "copy-tool":
    case "tool-link": {
      await navigator.clipboard.writeText(
        link(
          what === "copy-tool"
            ? path
            : what === "copy"
              ? "/launch-film"
              : +key
                ? "/x/liquid-chrome"
                : "/x/beat-markers",
        ),
      );
      toast("Local link copied.");
      return;
    }
    case "share-tool":
      await send({
        type: "share",
        tool: +key ? "Liquid Chrome" : "Beat Markers",
        name: value("recipient" + key),
      });
      break;
    case "install":
      if (!state.installed.includes(currentTool()))
        await send({ type: "install", tool: currentTool() });
      toast(currentTool() + " is enabled in the local Powermove demo.");
      break;
    case "both":
      for (const tool of ["Beat Markers", "Liquid Chrome"])
        await send({ type: "install", tool });
      go("extensions");
      return;
    case "custom-agent": {
      const q = value("ask").toLowerCase();
      let understood = false;
      for (const k of ["vote", "download"] as const)
        if (q.includes(k)) {
          custom[k] = !/remove|hide|without/.test(q);
          understood = true;
        }
      if (/light|dark/.test(q)) {
        custom.dark = q.includes("dark");
        understood = true;
      }
      const date = q.match(/\d{4}-\d\d-\d\d/);
      if (date) {
        custom.deadline = date[0];
        understood = true;
      }
      if (!understood)
        throw Error("Try “Add a vote” or use the controls above.");
      break;
    }
    case "publish":
      await send({ type: "publish", page: custom });
      toast("Updated the local review page.");
      break;
    case "vote":
      await send({ type: "vote", name: "You", choice: key });
      break;
    case "switch":
      alternate = !alternate;
      break;
    case "download": {
      const c = await paintFrame($(".film"));
      const a = document.createElement("a");
      a.download = "Launch Film.png";
      a.href = c.toDataURL();
      a.click();
      return;
    }
    default:
      go(what + (key ? "/" + encodeURIComponent(key) : ""));
      return;
  }
  render();
  if (["tag", "reply"].includes(what)) $("#draft")?.focus();
}
async function perform(f: () => Promise<void>) {
  if (busy) return;
  busy = true;
  try {
    await f();
  } catch (e) {
    toast(e instanceof Error ? e.message : "Could not save.");
  } finally {
    busy = false;
  }
}
app.onclick = (e) => {
  const b = (e.target as Element).closest<HTMLElement>("[data-act]");
  if (b) void perform(() => action(b.dataset.act!));
};
app.oninput = (e) => {
  const el = e.target as HTMLInputElement,
    k = el.id;
  if (k === "draft") {
    draft = el.value;
    el.style.height = "auto";
    el.style.height = el.scrollHeight + "px";
    $("#picker").innerHTML = picker();
  }
  if (k === "frame") {
    stop();
    setFrame(+el.value);
  }
  if (k.startsWith("cut-")) {
    const prop = k.slice(4) as Key;
    Object.assign(editor, {
      [prop]: el.type === "range" ? +el.value : el.value,
    });
    if ($("#out-" + prop)) $("#out-" + prop).textContent = el.value;
    if (el.type === "range") fillSlider(el);
    const scenes = document.querySelectorAll(".viewer .film");
    scenes[0].outerHTML = film(editor);
    if (scenes.length > 1) scenes[scenes.length - 1].outerHTML = film(editor);
  }
  if (mode === "customize" && Object.hasOwn(custom, k)) {
    Object.assign(custom, {
      [k]: el.type === "checkbox" ? el.checked : el.value,
    });
    $(".viewer").innerHTML = display(head());
    document.body.classList.toggle("light", !custom.dark);
  }
};
app.onchange = (e) => {
  const el = e.target as HTMLInputElement,
    k = el.id;
  if (k === "device") {
    device = el.value;
    render();
  }
  if (k === "access" || k.startsWith("person-"))
    void perform(async () => {
      await send(
        k === "access"
          ? { type: "access", role: el.value as Role }
          : {
              type: "invite",
              name: state.people[+k.slice(7)].name,
              role: el.value as Role,
            },
      );
      render();
    });
};
// Space is for the player, unless the keyboard reached something else.
releaseClicks();
document.addEventListener("keydown", (e) => {
  if (e.code !== "Space" || e.target !== document.body || !$("#frame")) return;
  e.preventDefault();
  void perform(() => action("play"));
});
app.onkeydown = (e) => {
  if ((e.target as HTMLElement).matches('[role="tab"]')) {
    const tabs = Array.from(
      app.querySelectorAll<HTMLButtonElement>('[role="tab"]'),
    );
    const i = tabs.indexOf(e.target as HTMLButtonElement);
    const n = tabs.length;
    const next = new Map([
      ["Home", 0],
      ["End", n - 1],
      ["ArrowLeft", (i + n - 1) % n],
      ["ArrowRight", (i + 1) % n],
    ]).get(e.key);
    if (next !== undefined) {
      e.preventDefault();
      tabs[next]?.click();
    }
    return;
  }
  if (
    (e.target as HTMLElement).id === "branch-comment" &&
    e.key === "Enter" &&
    !e.isComposing
  ) {
    e.preventDefault();
    void perform(() => action("branch-comment"));
    return;
  }
  if (
    (e.target as HTMLElement).id === "draft" &&
    e.key === "Enter" &&
    !e.shiftKey &&
    !e.isComposing
  ) {
    e.preventDefault();
    void perform(() => action("post"));
  }
};
async function boot() {
  state = await read();
  navigate();
  addEventListener("hashchange", navigate);
  setInterval(async () => {
    if (
      busy ||
      playing ||
      $("#capture") ||
      document.hidden ||
      !["comments", "history", "devices"].includes(mode) ||
      document.activeElement?.matches("input,textarea,select")
    )
      return;
    try {
      const next = await read();
      if (!busy && next.revision > state.revision) {
        state = next;
        render();
      }
    } catch {}
  }, 2200);
}
void boot().catch(
  () => (app.textContent = "Open the local Aero demo to reconnect."),
);
