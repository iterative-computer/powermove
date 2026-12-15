import { base, clip, paint } from "./scene.js";
import { icons } from "./icons.ts";
import {
  presets,
  revise,
  initialNotes,
  stamp,
  clean,
  tone,
  glyph,
  overview,
  thumbs,
  card,
  renderThumbnail,
  marker,
} from "./revisions.js";
import { releaseClicks } from "../focus";
import { intent } from "../../../../panels/agent/intent";
import { filmLight } from "./light.js";
import { runPickers } from "./run-options.js";
import { ease, still, grow, ghost, rise, slidePanel } from "./motion.js";
const $ = (k) => document.getElementById(k),
  film = $("film"),
  draft = $("draft"),
  canvas = $("ink"),
  ctx = canvas.getContext("2d"),
  logo = new Image();
const pristine = document.documentElement.cloneNode(true);
const light = filmLight(canvas, $("composer"));
const notes = JSON.parse($("data").textContent).notes ?? initialNotes;
let current = null,
  trial = null,
  showBase = false,
  frame = 180,
  timer,
  copyIndex = 0,
  stopAt = null;
const selected = () => trial || current;
const tell = (msg) => {
  clearTimeout(timer);
  $("toast").textContent = msg;
  timer = setTimeout(() => ($("toast").textContent = ""), 3900);
};
const title = (el, value) => {
  el.title = value;
  el.setAttribute("aria-label", value);
};
// One composer, two destinations: a change for Powermove or a review comment.
// The words decide; `chosen` is the reviewer's own say for this message.
const closeRun = runPickers({
  menu: $("runMenu"),
  buttons: { model: $("model"), access: $("access") },
  icons,
  opened() {
    film.pause();
    endPen(true);
    closeMenu();
  },
  picked: () => draft.focus(),
});
let commenting = false,
  chosen = null,
  noteFrame = null;
let marking = false,
  sketch = null,
  working = null,
  writing = null,
  reference = "",
  showSketch = false;
let turns = [],
  minimized = false,
  problem = null;
const agentIcon = $("agentLogo").src;
function topicOf(q) {
  return /background|backdrop|gradient/i.test(q)
    ? "background"
    : /logo|wordmark/i.test(q)
      ? "logo"
      : /orb|ball|snare/i.test(q)
        ? "orb"
        : /date|release day/i.test(q)
          ? "date"
          : /kicker|eyebrow|small text|above the title|subtitle|tagline/i.test(
                q,
              )
            ? "kicker"
            : /title|headline|text|copy/i.test(q)
              ? "title"
              : "";
}
function parseTurn(raw, parent) {
  let q = markedRequest(raw, sketch).trim(),
    topic = topicOf(q) || turns.at(-1)?.topic || topicOf(parent?.request || "");
  if (!topicOf(q) && topic && !sketch) q = topic + " " + q;
  q = q.replace(/\b(larger|bigger|smaller) by (\d+)%/gi, "$2% $1");
  q = q.replace(
    /\b(a bit|slightly|a little|a touch)\s+(larger|bigger|smaller)/gi,
    "10% $2",
  );
  const patch = revise(q, parent?.scene || base, sketch?.frame ?? frame);
  patch.request = raw.trim();
  return { patch, topic: topic || "title" };
}
function differences(a, b) {
  const entries = [];
  function add(key, label, phrase, show = (x) => x) {
    if (a[key] !== b[key])
      entries.push({
        key,
        label,
        phrase,
        from: show(a[key]),
        to: show(b[key]),
      });
  }
  const pct = (x) => Math.round(x * 100) + "%",
    px = (x) => x + " px";
  add("ink", "Title color", "I changed the title color.");
  add(
    "size",
    "Title size",
    "I made the title " + (b.size > a.size ? "larger." : "smaller."),
    px,
  );
  add(
    "y",
    "Title position",
    "I moved the title " +
      (b.y > a.y ? "down " : "up ") +
      Math.abs(b.y - a.y) +
      " px.",
    px,
  );
  add("title", "Title", "I changed the title to “" + b.title + "”.");
  add("tone", "Background", "I changed the background to " + b.tone + ".");
  add(
    "date",
    "Date size",
    "I made the date " + (b.date > a.date ? "larger." : "smaller."),
    px,
  );
  add(
    "landing",
    "Orb landing",
    b.landing === 4
      ? "I synced the landing to the snare."
      : "I moved the landing " +
          (b.landing > a.landing ? "later." : "earlier."),
    (x) => x.toFixed(2) + " s",
  );
  add("orb", "Orb scale", "I resized the orb.", pct);
  add("logo", "Logo scale", "I resized the logo.", pct);
  add(
    "kicker",
    "Text above title",
    b.kicker
      ? "I restored the line above the title."
      : "I hid the line above the title.",
    (v) => (v ? "Visible" : "Hidden"),
  );
  return entries;
}
function describeRevision(item) {
  return differences(base, item.scene)
    .map((d) =>
      d.key === "ink"
        ? "Title color changed to " + colorName(d.to)
        : d.label + " · " + d.from + " → " + d.to,
    )
    .join("  /  ");
}
function colorName(color) {
  return (
    {
      "#80c7ff": "blue",
      "#ff792e": "orange",
      "#ff5e53": "red",
      "#ffffff": "white",
      "#ffc396": "amber",
      "#ffda58": "yellow",
      "#ff96ca": "pink",
      "#97fac4": "green",
      "#c5abff": "purple",
      "#141211": "black",
    }[color] || color
  );
}
function turnHTML(t) {
  const changes = t.item ? differences(t.before, t.item.scene) : [];
  const response =
    t.error ||
    changes
      .map((d) =>
        d.key === "ink"
          ? "I changed the title to " + colorName(d.to) + "."
          : d.phrase,
      )
      .join(" ");
  const result = changes
    .map((d) => {
      if (d.key === "title" || d.key === "kicker" || d.key === "tone")
        return "";
      const color = d.key === "ink";
      const value = (v) =>
        (color && /^#[a-f0-9]{6}$/i.test(v)
          ? '<i style="background:' + v + '"></i>'
          : "") + clean(color ? v.toUpperCase() : v);
      return (
        '<div class="receipt">' +
        value(d.from) +
        " <span>→</span> " +
        value(d.to) +
        "</div>"
      );
    })
    .join("");
  return (
    '<div class="turn"><div class="bubbleRow"><div class="bubble">' +
    clean(t.prompt) +
    '</div></div><div class="from"><img alt="" src="' +
    agentIcon +
    '">Powermove' +
    (t.item
      ? '<button data-jump="' +
        t.item.frame +
        '" title="Jump to that frame">' +
        glyph +
        stamp(t.item.frame) +
        "</button>"
      : "") +
    '</div><p class="answer">' +
    clean(response) +
    "</p>" +
    result +
    "</div>"
  );
}
function resetTurns() {
  turns = [];
  minimized = false;
  problem = null;
}
function syncSend() {
  const text = draft.value.trim(),
    // Attachments and a running draft are always for the agent.
    agentOnly = !!(marking || sketch || reference || trial || problem);
  if (!draft.value) noteFrame = null;
  // The comment's time follows the playhead until the first character pins it.
  else noteFrame ??= frame;
  commenting =
    !agentOnly &&
    (chosen
      ? chosen === "comment"
      : !!text && intent(text, [...new Set(notes.map((n) => n.name))]) === "comment");
  // Wait for a whole word before guessing aloud.
  $("route").hidden = agentOnly || !(chosen || /\S\s|\S{5}/.test(draft.value));
  $("route").textContent = commenting
    ? "Comment at " + stamp(noteFrame ?? frame)
    : "Ask Powermove";
  $("route").title = commenting
    ? "Ask Powermove instead"
    : "Leave it as a comment instead";
  title(
    $("send"),
    commenting
      ? "Post comment"
      : (trial || problem) && !minimized
        ? "Send message"
        : "Preview revision",
  );
  draft.maxLength = commenting ? 1500 : 320;
  $("composer").classList.toggle("commenting", commenting);
}
$("route").onclick = () => {
  chosen = commenting ? "ask" : "comment";
  resize();
  draw();
  draft.focus();
};
function startComment() {
  chosen = "comment";
  closeMenu();
  resize();
  draw();
  draft.focus();
}
function syncChat() {
  const active = !!(trial || problem),
    open = active && !minimized,
    form = $("composer");
  syncSend();
  document.body.classList.toggle("chat", open);
  $("session").hidden = !open;
  if (open) sidebar(true);
  const dest = open ? $("chatDock") : $("group");
  if (form.parentNode !== dest) dest.appendChild(form);
  form.hidden = active && minimized;
  $("resume").hidden = !(active && minimized);
  $("cancel").hidden = active;
  $("mode").hidden = !selected();
  $("previewText").hidden = !selected();
  $("draftState").hidden = !selected() && !(active && minimized);
  $("after").setAttribute("aria-pressed", String(!showBase));
  $("compare").textContent = "Original";
  $("undoStep").hidden = !trial;
  $("messages").innerHTML =
    turns.map(turnHTML).join("") + (problem ? turnHTML(problem) : "");
  $("messages").scrollTop = $("messages").scrollHeight;
  $("summary").hidden = true;
  $("summary").textContent = "";
  $("share").disabled = active;
  $("notes").setAttribute("aria-label", open ? "Private draft" : "Review");
  if (open) title($("commentsBtn"), "Back to review");
}
function leaveChat() {
  minimized = true;
  closeMenu();
  update();
}
function discardChat() {
  film.pause();
  stopAt = null;
  showSketch = false;
  sketch = null;
  reference = "";
  trial = null;
  resetTurns();
  showBase = false;
  draft.value = "";
  resize();
  update();
}
function undoTurn() {
  if (!turns.length) return;
  film.pause();
  stopAt = null;
  problem = null;
  const removed = turns.pop();
  trial = turns.at(-1)?.item || null;
  showBase = false;
  showSketch = false;
  seek(trial?.frame ?? removed.item.frame);
  update();
  tell("Last change undone.");
}

function drawMarks(g, mark) {
  g.save();
  g.lineCap = "round";
  g.lineJoin = "round";
  for (const points of mark.strokes) {
    if (!points.length) continue;
    g.beginPath();
    g.moveTo(...points[0]);
    g.lineTo(points[0][0] + 0.01, points[0][1]);
    for (const pt of points.slice(1)) g.lineTo(...pt);
    g.strokeStyle = "#1709009a";
    g.lineWidth = 9;
    g.stroke();
    g.strokeStyle = "#ff772c";
    g.lineWidth = 6;
    g.stroke();
  }
  g.restore();
}
function sketchTarget(mark) {
  let pts = mark.strokes.flat(),
    y = pts.reduce((a, p) => a + p[1], 0) / pts.length;
  if (mark.frame < 135) return "orb";
  if (mark.frame >= 333) return "logo";
  if (mark.frame >= 240 && y > 555) return "date";
  return y < 358 ? "kicker" : "title";
}
function markedRequest(text, mark) {
  if (
    !mark ||
    /\b(title|headline|copy|orb|ball|logo|background|kicker|date|text|subtitle|tagline|gradient|wordmark)\b/i.test(
      text,
    )
  )
    return text;
  return sketchTarget(mark) + " " + text;
}
function paintTools() {
  $("undoPen").disabled = $("clearPen").disabled = !working?.strokes.length;
  $("annotate").setAttribute("aria-pressed", String(marking));
  canvas.classList.toggle("draw", marking);
  document.body.classList.toggle("marking", marking);
  $("pencilBar").hidden = !marking;
  $("scrub").disabled = $("play").disabled = marking;
  $("extras").innerHTML =
    (sketch
      ? '<span class="chip"><button type="button" data-tool="draw" title="Edit drawing">' +
        icons.pen +
        "<span>Drawing</span><time>" +
        stamp(sketch.frame) +
        '</time></button><button type="button" class="drop" data-tool="erase" aria-label="Remove drawing">' +
        icons.x +
        "</button></span>"
      : "") +
    (reference
      ? '<span class="chip"><button type="button" data-tool="reference"><img alt="" src="' +
        reference +
        '"><span>Reference</span></button><button type="button" class="drop" data-tool="remove" aria-label="Remove reference">' +
        icons.x +
        "</button></span>"
      : "");
  syncSend();
  const n = selected();
  $("viewInk").hidden = !n?.sketch;
  $("viewInk").textContent = showSketch ? "Hide annotation" : "Annotation";
  $("viewRef").hidden = !n?.reference;
  $("post").disabled =
    !!draft.value.trim() || showBase || marking || !!sketch || !!reference;
}
function startPen() {
  film.pause();
  stopAt = null;
  showSketch = false;
  closeMenu();
  working = sketch
    ? JSON.parse(JSON.stringify(sketch))
    : { frame, strokes: [] };
  marking = true;
  seek(working.frame);
  paintTools();
}
function endPen(save) {
  if (!marking) return;
  if (save) sketch = working.strokes.length ? working : null;
  working = null;
  marking = false;
  writing = null;
  paintTools();
  draw();
}
function coords(e) {
  const b = canvas.getBoundingClientRect();
  return [
    Math.round(1440 * clip((e.clientX - b.left) / b.width)),
    Math.round(810 * clip((e.clientY - b.top) / b.height)),
  ];
}
canvas.onpointerdown = (e) => {
  if (!marking || writing || e.button !== 0) return;
  canvas.setPointerCapture(e.pointerId);
  writing = { id: e.pointerId, points: [coords(e)] };
  working.strokes.push(writing.points);
  paintTools();
  draw();
};
canvas.onpointermove = (e) => {
  if (!marking || writing?.id !== e.pointerId) return;
  const xy = coords(e),
    last = writing.points.at(-1);
  if (Math.hypot(xy[0] - last[0], xy[1] - last[1]) > 2) {
    writing.points.push(xy);
    draw();
  }
};
canvas.onpointerup =
  canvas.onpointercancel =
  canvas.onlostpointercapture =
    (e) => {
      if (writing?.id === e.pointerId) writing = null;
    };
$("undoPen").onclick = () => {
  working.strokes.pop();
  paintTools();
  draw();
};
$("clearPen").onclick = () => {
  working.strokes = [];
  paintTools();
  draw();
};
$("cancelPen").onclick = () => endPen(false);
$("finishPen").onclick = () => {
  endPen(true);
  draft.focus();
};
$("annotate").onclick = () => (marking ? endPen(true) : startPen());
$("viewInk").onclick = () => {
  film.pause();
  showSketch = !showSketch;
  seek(selected().sketch.frame);
  paintTools();
};
function viewImage(src) {
  $("refImage").src = src;
  $("refDialog").showModal();
}
$("viewRef").onclick = () => viewImage(selected().reference);
$("closeRef").onclick = () => $("refDialog").close();
$("extras").onclick = (e) => {
  const op = e.target.closest("[data-tool]")?.dataset.tool;
  if (op === "draw") startPen();
  if (op === "erase") sketch = null;
  if (op === "reference") viewImage(reference);
  if (op === "remove") reference = "";
  paintTools();
  draw();
};
$("referenceFile").onchange = (e) => {
  const file = e.target.files?.[0];
  e.target.value = "";
  if (!file) return;
  if (
    !["image/png", "image/jpeg", "image/webp"].includes(file.type) ||
    file.size > 6 * 1024 * 1024
  ) {
    tell("Choose a PNG, JPEG or WebP up to 6 MB.");
    return;
  }
  const reader = new FileReader();
  reader.onload = () => {
    reference = reader.result;
    paintTools();
    draft.focus();
  };
  reader.onerror = () => tell("Could not load this image.");
  reader.readAsDataURL(file);
};
function closeMenu() {
  closeRun();
  $("suggestions").hidden = true;
  $("examples").setAttribute("aria-expanded", "false");
}

function draw() {
  let item = selected();
  paint(ctx, frame / 30, item && !showBase ? item.scene : base, logo);
  light();
  const marks = marking
    ? working
    : sketch || (showSketch ? item?.sketch : null);
  if (marks && marks.frame === frame) drawMarks(ctx, marks);
  $("elapsed").style.width = frame / 4.5 + "%";
  $("now").textContent = stamp(frame);
  $("scrub").value = frame;
  $("scrub").setAttribute("aria-valuetext", stamp(frame));
  $("agentTime").textContent = stamp(frame);
  draft.placeholder = marking
    ? "Draw on the frame, then tap Done…"
    : sketch
      ? "What should change here?"
      : trial || problem
        ? "Message Powermove…"
        : showBase
          ? "Describe a change to the original…"
          : commenting
            ? "Comment at " + stamp(frame) + "…"
            : current
              ? "Build on this revision or comment…"
              : "Ask for a change or leave a comment…";
}
function seek(n) {
  frame = Math.max(0, Math.min(450, n));
  if (film.readyState) film.currentTime = frame / 30;
  draw();
}
function play() {
  if (marking) return;
  showSketch = false;
  paintTools();
  if (frame >= 449) seek(0);
  film
    .play()
    .catch(() => tell("Open the downloaded file in a browser for playback."));
}
function toggle() {
  stopAt = null;
  film.paused ? play() : film.pause();
}
function previewScene(n) {
  if (!n) return;
  film.pause();
  seek(Math.max(0, n.frame - 26));
  stopAt = Math.min(449, n.frame + 24);
  play();
}
function loop() {
  if (film.paused) return;
  frame = Math.round(film.currentTime * 30);
  if (stopAt !== null && frame >= stopAt) {
    film.pause();
    stopAt = null;
    seek(selected()?.frame ?? frame);
    return;
  }
  draw();
  requestAnimationFrame(loop);
}
film.onplay = () => {
  if (film.paused) return;
  $("play").innerHTML = icons.pause;
  title($("play"), "Pause");
  loop();
};
film.onpause = () => {
  if (!film.paused) return;
  $("play").innerHTML = icons.play;
  title($("play"), "Play");
};
film.onended = () => {
  frame = 450;
  draw();
};
film.onloadedmetadata = () => seek(frame);
if (film.readyState) seek(frame);
logo.onload = refreshFrames;
logo.src = document.querySelector(".pmWordmark").src;
document.fonts?.ready.then(refreshFrames);
$("scrub").oninput = (e) => {
  stopAt = null;
  film.pause();
  seek(+e.target.value);
};
$("play").onclick = film.onclick = toggle;
$("sound").onclick = () => {
  film.muted = !film.muted;
  $("sound").innerHTML = film.muted ? icons.mute : icons.speaker;
  title($("sound"), film.muted ? "Unmute" : "Mute");
};
$("full").onclick = async () => {
  try {
    if (document.fullscreenElement) await document.exitFullscreen();
    else await document.documentElement.requestFullscreen();
  } catch {
    document.body.classList.toggle("focusMode");
  }
};
document.onfullscreenchange = () => {
  $("full").innerHTML = document.fullscreenElement
    ? icons.minimize
    : icons.expand;
  title(
    $("full"),
    document.fullscreenElement ? "Exit full screen" : "Full screen",
  );
};
// The layout class lags behind while the panel slides; this is the truth.
let panelOpen = !document.body.classList.contains("hiddenComments");
function sidebar(open) {
  $("commentsBtn").setAttribute("aria-pressed", String(open));
  title($("commentsBtn"), open ? "Hide review" : "Show review");
  if (open === panelOpen) return;
  panelOpen = open;
  slidePanel(document.querySelector("main"), document.querySelector("aside"), open, (shown) =>
    document.body.classList.toggle("hiddenComments", !shown),
  );
}
$("commentsBtn").onclick = () => {
  if ((trial || problem) && !minimized) leaveChat();
  else sidebar(!panelOpen);
};
$("hideChat").onclick = leaveChat;
$("resume").onclick = () => {
  minimized = false;
  update();
  draft.focus();
};
$("undoStep").onclick = undoTurn;
$("discard").onclick = discardChat;
$("messages").onclick = (e) => {
  const b = e.target.closest("[data-jump]");
  if (b) {
    film.pause();
    stopAt = null;
    seek(Number(b.dataset.jump));
  }
};
$("after").onclick = () => {
  film.pause();
  stopAt = null;
  showBase = false;
  update();
};
function ensurePreview(n) {
  if (n.plain) return;
  if (thumbs.has(n)) return;
  const scratch = document.createElement("canvas");
  scratch.width = 672;
  scratch.height = 378;
  const context = scratch.getContext("2d");
  const shot = (before) => {
    renderThumbnail(context, n, before, logo);
    return scratch.toDataURL("image/jpeg", 0.95);
  };
  thumbs.set(n, { before: shot(true), after: shot(false) });
}
function refreshFrames() {
  for (const n of notes) thumbs.delete(n);
  update();
}
const list = $("thread");
function wipe(target, percent) {
  const img = target.querySelector(".prior"),
    label = target.querySelector(".swapLabel");
  img.style.maskPosition = 100 - percent + "% 0";
  label.style.opacity = percent > 52 ? "1" : "0";
}
list.onpointermove = (ev) => {
  if (ev.pointerType === "touch") return;
  const b = ev.target.closest("button.open");
  if (!b) return;
  const box = b.querySelector(".art").getBoundingClientRect();
  const overArt =
    ev.clientX >= box.left &&
    ev.clientX <= box.right &&
    ev.clientY >= box.top &&
    ev.clientY <= box.bottom;
  wipe(
    b,
    overArt
      ? Math.max(0, Math.min(100, ((ev.clientX - box.left) / box.width) * 100))
      : 0,
  );
};
list.onpointerout = (ev) => {
  const b = ev.target.closest("button.open");
  if (b && !b.contains(ev.relatedTarget)) wipe(b, 0);
};

const expanded = new Set(),
  unsent = new Map(),
  statusOf = (n) => n.status || "open";
let filter = "open";
const visibleNotes = () =>
  notes.filter(
    (n) =>
      filter === "all" ||
      statusOf(n) === filter ||
      (filter === "comments" && n.plain) ||
      (filter === "revisions" && !n.plain),
  );
const pop = $("reviewPop"),
  audio = $("clipAudio"),
  clipCtx = $("clipView").getContext("2d");
let reviewing = null,
  prior = false,
  repeating = true,
  sectionStart = 0,
  sectionEnd = 0,
  clipFrame = 0,
  token = 0,
  clipPlaying = false,
  notice = 0;
const reviewQueue = () => visibleNotes().filter((n) => !n.plain);
const popCounter = (f) =>
  stamp(f) + "." + String(Math.floor(((f % 30) * 100) / 30)).padStart(2, "0");
function fitField(field, submit) {
  field.style.height = "auto";
  field.style.height = Math.min(74, field.scrollHeight) + "px";
  submit.disabled = !field.value.trim();
}
function enterSends(e) {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    if (e.target.value.trim()) e.target.form.requestSubmit();
  }
}
$("popText").onkeydown = enterSends;
function postComment() {
  const n = {
    plain: true,
    name: "You",
    id: "c" + Date.now() + "-" + copyIndex++,
    frame: noteFrame ?? frame,
    request: draft.value.trim(),
    comments: [],
  };
  notes.unshift(n);
  chosen = null;
  draft.value = "";
  resize();
  draft.blur();
  sidebar(true);
  switchFilter("open");
  tell("Comment added at " + popCounter(n.frame));
}
function jumpComment(n) {
  if (marking) return;
  film.pause();
  stopAt = null;
  if (!trial && !problem) {
    current = null;
    showBase = false;
    showSketch = false;
  }
  expanded.add(n.id);
  seek(n.frame);
  update();
  list
    .querySelector?.('.jump[data-id="' + n.id + '"]')
    ?.scrollIntoView({ block: "nearest" });
}
function rangeFor(n) {
  const areas = {
    landing: [84, 144],
    orb: [0, 150],
    date: [240, 323],
    logo: [330, 444],
    title: [134, 332],
    size: [134, 332],
    ink: [134, 332],
    y: [134, 332],
    kicker: [129, 342],
  };
  const bounds = overview(n).all.map(
    (d) => areas[d.key] || [n.frame - 45, n.frame + 45],
  );
  return [
    Math.max(0, Math.min(n.frame - 15, ...bounds.map((b) => b[0]))),
    Math.min(450, Math.max(n.frame + 15, ...bounds.map((b) => b[1]))),
  ];
}
function paintPop(f) {
  if (!reviewing) return;
  clipFrame = Math.min(sectionEnd - 1, Math.max(sectionStart, Math.round(f)));
  paint(clipCtx, clipFrame / 30, prior ? base : reviewing.scene, logo);
  if (
    !prior &&
    reviewing.sketch &&
    Math.abs(reviewing.sketch.frame - clipFrame) < 13
  )
    drawMarks(clipCtx, reviewing.sketch);
  $("clipTime").textContent = popCounter(clipFrame);
  $("clipScrub").value = clipFrame;
  $("clipScrub").style.setProperty(
    "--at",
    (clipFrame - sectionStart) / Math.max(1, sectionEnd - 1 - sectionStart),
  );
}
function setPlay(flag) {
  clipPlaying = flag;
  $("clipPlay").innerHTML = flag ? icons.pause : icons.play;
  title($("clipPlay"), flag ? "Pause" : "Play");
}
function pausePop() {
  ++token;
  audio.pause();
  setPlay(false);
}
function playPop() {
  if (!reviewing) return;
  if (clipFrame >= sectionEnd - 1) paintPop(sectionStart);
  const gen = ++token,
    from = clipFrame;
  let silent = false,
    origin = 0;
  setPlay(true);
  const tick = (now) => {
    if (gen !== token || !reviewing || !clipPlaying) return;
    if (!origin) origin = now;
    let f = silent ? from + (now - origin) * 0.03 : audio.currentTime * 30;
    if (f >= sectionEnd || (!silent && audio.ended)) {
      pausePop();
      paintPop(repeating ? sectionStart : sectionEnd - 1);
      if (repeating) playPop();
      return;
    }
    paintPop(f);
    requestAnimationFrame(tick);
  };
  if (!audio.src) {
    audio.src = film.src;
    audio.muted = film.muted;
  }
  audio.currentTime = from / 30;
  audio
    .play()
    .then(() => {
      if (gen === token) requestAnimationFrame(tick);
    })
    .catch(() => {
      if (gen !== token) return;
      silent = true;
      $("clipSound").innerHTML = icons.mute;
      title($("clipSound"), "Audio unavailable. Press play to retry.");
      requestAnimationFrame(tick);
    });
}
function soundIcon() {
  $("clipSound").innerHTML = audio.muted ? icons.mute : icons.speaker;
  title($("clipSound"), audio.muted ? "Unmute" : "Mute");
}
$("clipPlay").onclick = $("clipView").onclick = () =>
  clipPlaying ? pausePop() : playPop();
$("clipSound").onclick = () => {
  audio.muted = !audio.muted;
  soundIcon();
};
$("clipRepeat").onclick = () => {
  repeating = !repeating;
  $("clipRepeat").setAttribute("aria-pressed", String(repeating));
};
$("clipScrub").oninput = (e) => {
  pausePop();
  paintPop(+e.target.value);
};
function comparePop(original) {
  prior = original;
  $("popBase").setAttribute("aria-pressed", String(prior));
  $("popNew").setAttribute("aria-pressed", String(!prior));
  paintPop(clipFrame);
}
$("popBase").onclick = () => comparePop(true);
$("popNew").onclick = () => comparePop(false);
function byline(n, at = "") {
  return (
    '<div class="popBy" style="' +
    tone(n) +
    '"><span class="avatar">' +
    clean(n.name[0]) +
    "</span>" +
    clean(n.name) +
    (at ? "<time>" + at + "</time>" : "") +
    "</div>"
  );
}
function drawDiscussion() {
  const replies = reviewing.comments || [];
  // The request opens the thread, so it counts as a comment too.
  $("popCount").innerHTML = "Comments <span>" + (replies.length + 1) + "</span>";
  $("popReplies").innerHTML = replies
    .map(
      (r) =>
        '<div class="popReply">' +
        byline(r) +
        "<p>" +
        clean(r.text) +
        "</p></div>",
    )
    .join("");
}
$("popText").oninput = () => {
  if (!reviewing) return;
  unsent.set(reviewing.id, $("popText").value);
  fitField($("popText"), $("popSend"));
};
$("popForm").onsubmit = (e) => {
  e.preventDefault();
  const text = $("popText").value.trim();
  if (!reviewing || !text) return;
  (reviewing.comments ??= []).push({ name: "You", text });
  $("popText").value = "";
  $("popText").oninput();
  unsent.delete(reviewing.id);
  drawDiscussion();
  renderList();
  const posted = $("popReplies").lastElementChild;
  if (posted) grow(posted, { duration: 200 });
  $("popScroll").scrollTop = $("popScroll").scrollHeight;
  $("popText").focus();
};
function openPop(n) {
  if (!n || n.plain) return;
  film.pause();
  stopAt = null;
  closeMenu();
  pausePop();
  const prior = pop.open && reviewing !== n ? reviewing : null;
  reviewing = n;
  const queue = reviewQueue(),
    i = queue.indexOf(n);
  const info = overview(n);
  $("popTitle").textContent = $("popTitle").title = info.title;
  $("popNum").textContent = "Revision " + String(n.number).padStart(2, "0");
  $("popPrev").disabled = i <= 0;
  $("popNext").disabled = i === queue.length - 1;
  $("popRequest").innerHTML =
    byline(n, popCounter(n.frame)) + "<p>" + clean(n.request) + "</p>";
  $("popChanges").innerHTML = info.all
    .map(
      (d) =>
        '<div class="delta"><span class="what">' +
        clean(d.title) +
        "</span><span>" +
        clean(d.from) +
        '</span><span class="arrow">→</span><b>' +
        clean(d.to) +
        "</b></div>",
    )
    .join("");
  const open = statusOf(n) === "open";
  $("popDeny").hidden = $("popResolve").hidden = !open;
  $("popReopen").hidden = open;
  $("popReopen").textContent = open
    ? "Reopen"
    : (n.status === "resolved" ? "Resolved" : "Denied") + " · Reopen";
  drawDiscussion();
  $("popText").value = unsent.get(n.id) || "";
  [sectionStart, sectionEnd] = rangeFor(n);
  $("clipScrub").min = sectionStart;
  $("clipScrub").max = sectionEnd - 1;
  $("clipEnd").textContent = popCounter(sectionEnd);
  if (!pop.open) pop.showModal();
  else if (prior) {
    // Moving through the queue slides the next revision in from its side.
    const d = Math.sign(i - queue.indexOf(prior)) || 1;
    for (const el of pop.querySelectorAll(".popBody, #popTitle, #popNum"))
      if (!still())
        el.animate(
          [
            { opacity: 0, transform: `translateX(${d * 14}px)` },
            { opacity: 1, transform: "none" },
          ],
          { duration: 220, easing: ease },
        );
  }
  $("popScroll").scrollTop = 0;
  fitField($("popText"), $("popSend"));
  clipFrame = sectionStart;
  comparePop(false);
  playPop();
  soundIcon();
}
function movePop(d) {
  const q = reviewQueue();
  const next = q[q.indexOf(reviewing) + d];
  if (next) openPop(next);
}
$("popPrev").onclick = () => movePop(-1);
$("popNext").onclick = () => movePop(1);
function dismiss() {
  if (!reviewing) return;
  pausePop();
  reviewing = null;
  clearTimeout(notice);
  $("popToast").hidden = true;
  $("popText").value = "";
  pop.close();
}
$("popClose").onclick = dismiss;
pop.oncancel = (e) => {
  e.preventDefault();
  dismiss();
};
pop.onclick = (e) => {
  if (e.target !== pop) return;
  const b = pop.getBoundingClientRect();
  if (
    e.clientX < b.left ||
    e.clientX > b.right ||
    e.clientY < b.top ||
    e.clientY > b.bottom
  )
    dismiss();
};
function popDecide(status) {
  const n = reviewing;
  if (!n) return;
  const queue = reviewQueue(),
    index = queue.indexOf(n),
    previous = statusOf(n);
  const next = queue[index + 1] || queue[index - 1];
  n.status = status;
  clearHiddenPreview();
  update();
  const msg =
    overview(n).title + " · " + (status === "open" ? "reopened" : status);
  const undo = () => {
    n.status = previous;
    update();
    $("popToast").hidden = true;
    openPop(n);
  };
  if (next && previous === "open" && filter === "open") {
    openPop(next);
    $("popToast").hidden = false;
    $("popMsg").textContent = msg;
    $("popUndo").onclick = undo;
    clearTimeout(notice);
    notice = setTimeout(() => {
      $("popToast").hidden = true;
    }, 4800);
  } else {
    dismiss();
    tell(msg);
    const btn = document.createElement("button");
    btn.textContent = "Undo";
    btn.onclick = () => {
      undo();
      $("toast").textContent = "";
    };
    $("toast").append(btn);
  }
}
$("popResolve").onclick = () => popDecide("resolved");
$("popDeny").onclick = () => popDecide("denied");
$("popReopen").onclick = () => popDecide("open");
function popupKey(e) {
  if (
    e.ctrlKey ||
    e.altKey ||
    e.metaKey ||
    e.shiftKey ||
    e.target.closest("textarea,input,select,[contenteditable]")
  )
    return;
  if (e.code === "Space" && !e.target.closest("button:not(#popClose)")) {
    e.preventDefault();
    $("clipPlay").onclick();
  }
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault();
    movePop(e.key === "ArrowDown" ? 1 : -1);
  }
  if (
    !e.repeat &&
    !prior &&
    statusOf(reviewing) === "open" &&
    ["r", "d"].includes(e.key)
  ) {
    e.preventDefault();
    popDecide(e.key === "r" ? "resolved" : "denied");
  }
}

// What the last render showed, so the next one can animate the difference.
let shown = null;
// Parts of a card that open and close with it.
const folds = ".ask, .conversation";
function snapshot() {
  const cards = [...list.querySelectorAll("article[data-card]")];
  const tall = new Map();
  for (const c of cards) {
    tall.set(c, c.getBoundingClientRect().height);
    for (const t of c.querySelectorAll(folds))
      tall.set(t, t.getBoundingClientRect().height);
  }
  return {
    tall,
    filter,
    order: cards.map((c) => c.dataset.card),
    cards: new Map(cards.map((c) => [c.dataset.card, c])),
    talks: new Map(
      cards.map((c) => [c.dataset.card, c.querySelector(".conversation")]),
    ),
    parts: new Map(
      cards.map((c) => [
        c.dataset.card,
        new Map([...c.querySelectorAll(folds)].map((el) => [el.className, el])),
      ]),
    ),
    replies: new Map(
      cards.map((c) => [c.dataset.card, c.querySelectorAll(".response").length]),
    ),
  };
}
function animateList(before) {
  const after = snapshot();
  const fresh = after.order.filter((id) => !before.cards.has(id));
  const swapped = before.filter !== after.filter;
  // Cards that left this view fold away where they were.
  if (!swapped)
    before.order.forEach((id, i) => {
      if (after.cards.has(id)) return;
      const next = before.order.slice(i + 1).find((v) => after.cards.has(v));
      const old = before.cards.get(id);
      ghost(old, list, next ? after.cards.get(next) : list.querySelector(".nothing"), before.tall.get(old));
    });
  fresh.forEach((id, i) => rise(after.cards.get(id), Math.min(i, 6) * 28));
  for (const id of after.order) {
    if (!before.cards.has(id)) continue;
    const card = after.cards.get(id),
      talk = after.talks.get(id),
      now = after.parts.get(id),
      then = before.parts.get(id);
    for (const [kind, el] of now) if (!then.has(kind)) grow(el);
    for (const [kind, el] of then)
      if (!now.has(kind)) {
        // Put a closing part back in its old place among the card's children.
        const index = [...before.cards.get(id).children].indexOf(el);
        ghost(el, card, card.children[index] ?? null, before.tall.get(el));
      }
    if (talk && then.has(talk.className)) {
      const added = after.replies.get(id) - before.replies.get(id);
      if (added > 0)
        [...talk.querySelectorAll(".response")]
          .slice(-added)
          .forEach((r, i) => grow(r, { duration: 200, delay: i * 30 }));
    }
  }
}
function renderList() {
  const visible = visibleNotes();
  $("count").textContent = String(visible.length);
  $("keys").hidden = !visible.some((n) => !n.plain) || filter !== "open";
  const before = shown && snapshot();
  list.innerHTML =
    visible
      .map((n) =>
        card(n, current === n && !trial, expanded.has(n.id), unsent.get(n.id)),
      )
      .join("") ||
    '<div class="nothing">No ' +
      filter +
      " " +
      (["comments", "revisions"].includes(filter) ? "" : "items") +
      '<button type="button" id="viewAll">View all</button></div>';
  $("markers").innerHTML = visible.map(marker).join("");
  if (before) animateList(before);
  shown = true;
}
function clearHiddenPreview() {
  if (
    current &&
    !visibleNotes().includes(current) &&
    !trial &&
    !sketch &&
    !marking &&
    !reference &&
    !draft.value.trim()
  ) {
    film.pause();
    stopAt = null;
    current = null;
    showBase = false;
    showSketch = false;
  }
}
function switchFilter(value) {
  filter = value;
  $("filter").value = value;
  clearHiddenPreview();
  update();
  list.scrollTop = 0;
}
$("filter").onchange = (ev) => switchFilter(ev.target.value);
function reviewReady() {
  return (
    !trial &&
    !problem &&
    !marking &&
    !sketch &&
    !reference &&
    !draft.value.trim() &&
    !$("sharing").open &&
    !$("refDialog").open
  );
}
function revealCurrent() {
  list
    .querySelector?.(".revision.selected")
    ?.scrollIntoView({ block: "nearest", inline: "nearest" });
}
function stepRevision(dir) {
  const queue = reviewQueue();
  if (!queue.length) return;
  let i = queue.indexOf(current);
  i =
    i < 0
      ? dir === 1
        ? 0
        : queue.length - 1
      : Math.min(queue.length - 1, Math.max(0, i + dir));
  const next = queue[i];
  if (next !== current) {
    openRevision(next);
    revealCurrent();
  }
}
function decide(n, next) {
  const old = statusOf(n),
    queue = reviewQueue(),
    i = queue.indexOf(n);
  const wasActive = current === n,
    advance =
      !n.plain &&
      filter === "open" &&
      next !== "open" &&
      reviewReady() &&
      (!current || wasActive) &&
      i >= 0;
  const following = advance ? queue[i + 1] || queue[i - 1] : null;
  n.status = next;
  if (following) {
    openRevision(following);
    revealCurrent();
  } else {
    clearHiddenPreview();
    update();
  }
  const msg = next === "open" ? "reopened" : next;
  tell((n.plain ? "Comment" : overview(n).title) + " · " + msg);
  const undo = document.createElement("button");
  undo.textContent = "Undo";
  undo.onclick = () => {
    n.status = old;
    if ((wasActive || advance) && visibleNotes().includes(n) && reviewReady()) {
      openRevision(n);
      revealCurrent();
    } else {
      clearHiddenPreview();
      update();
    }
    tell("Decision undone.");
  };
  $("toast").append(undo);
}
function focusReply(id) {
  const field = $("reply-" + id);
  if (!field) return;
  field.focus({ preventScroll: true });
  field.setSelectionRange(field.value.length, field.value.length);
  // Wait for the thread to finish opening so the field is fully in view.
  const opening = field.closest(".conversation")?.getAnimations() ?? [];
  Promise.all(opening.map((a) => a.finished))
    .catch(() => {})
    .then(() => field.isConnected && field.scrollIntoView({ block: "nearest", behavior: opening.length ? "smooth" : "auto" }));
}
list.oninput = (e) => {
  const field = e.target,
    form = field.closest(".say");
  if (!form) return;
  unsent.set(form.dataset.note, field.value);
  form.querySelector("button").disabled = !field.value.trim();
  field.style.height = "auto";
  field.style.height = Math.min(94, field.scrollHeight) + "px";
};
list.onkeydown = (e) => {
  if (
    e.target.closest(".say") &&
    e.key === "Enter" &&
    !e.shiftKey &&
    !e.isComposing
  ) {
    e.preventDefault();
    if (e.target.value?.trim()) e.target.form.requestSubmit();
  }
};
list.onsubmit = (e) => {
  e.preventDefault();
  const id = e.target.dataset.note,
    n = notes.find((n) => n.id === id);
  const text = unsent.get(id)?.trim();
  if (!n || !text) return;
  (n.comments ??= []).push({ name: "You", text });
  unsent.delete(id);
  renderList();
  focusReply(id);
};

function update() {
  paintTools();
  notes.forEach(ensurePreview);
  let item = selected();
  renderList();
  $("draftState").hidden = !item;
  $("post").hidden = !trial;
  $("previewText").textContent = trial
    ? "Play change"
    : current
      ? current.name + "’s revision"
      : "";
  $("compare").textContent = showBase ? "Show revision" : "Show original";
  $("compare").setAttribute("aria-pressed", String(showBase));
  $("summary").hidden = !trial;
  $("summary").textContent = trial?.summary || "";
  $("cancel").textContent = trial ? "Discard" : "Close";
  $("share").disabled = !!trial;
  title(
    $("share"),
    trial ? "Suggest or discard your revision before sharing" : "Share review",
  );
  syncChat();
  $("send").disabled = !draft.value.trim();
  draw();
}
function openRevision(n) {
  if (trial || problem || marking || sketch || reference) {
    tell("Suggest or discard your draft revision first.");
    return;
  }
  film.pause();
  showBase = false;
  stopAt = null;
  current = n;
  showSketch = false;
  seek(n.frame);
  update();
  $("suggestions").hidden = true;
}
for (const k of ["thread", "markers"])
  $(k).onclick = (e) => {
    if (e.target.id === "viewAll") {
      switchFilter("all");
      return;
    }
    if (e.target.closest(".conversation")) return;
    let b = e.target.closest("[data-id]") || e.target.closest("[data-card]");
    if (!b) return;
    let n = notes.find((v) => v.id === (b.dataset.id || b.dataset.card));
    if (!n) return;
    const action = b.dataset.action;
    if (action === "discuss") {
      if (expanded.has(n.id)) expanded.delete(n.id);
      else expanded.add(n.id);
      renderList();
      if (expanded.has(n.id)) focusReply(n.id);
      return;
    }
    if (["resolved", "denied", "open"].includes(action)) {
      decide(n, action);
      return;
    }
    if (n.plain) jumpComment(n);
    else openPop(n);
  };
$("compare").onclick = () => {
  film.pause();
  stopAt = null;
  showBase = true;
  update();
};
$("cancel").onclick = () => {
  film.pause();
  stopAt = null;
  showSketch = false;
  sketch = null;
  reference = "";
  if (trial || problem) {
    trial = null;
    resetTurns();
  } else current = null;
  showBase = false;
  draft.value = "";
  resize();
  update();
};
$("previewText").onclick = () => previewScene(selected());
function resize() {
  draft.style.height = "auto";
  draft.style.height = Math.min(78, draft.scrollHeight) + "px";
  $("send").disabled = !draft.value.trim();
  paintTools();
}
draft.oninput = () => {
  if (!draft.value) chosen = null;
  resize();
};
draft.onfocus = () => {
  film.pause();
  endPen(true);
  closeMenu();
};
draft.onkeydown = (e) => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    if (draft.value.trim()) $("composer").requestSubmit();
  }
};
$("composer").onsubmit = (e) => {
  e.preventDefault();
  endPen(true);
  if (!draft.value.trim()) return;
  if (commenting) {
    postComment();
    return;
  }
  chosen = null;
  try {
    if (/^undo( that| last change)?[.!]?$/i.test(draft.value.trim()) && trial) {
      draft.value = "";
      resize();
      undoTurn();
      return;
    }
    const parent = trial || (showBase ? null : current),
      { patch, topic } = parseTurn(draft.value, parent);

    trial = {
      ...patch,
      sketch: sketch || parent?.sketch || null,
      reference: reference || parent?.reference || "",
      name: "You",
      summary: patch.summary,
    };
    turns.push({
      item: trial,
      prompt: patch.request,
      before: parent?.scene || base,
      topic,
    });
    problem = null;
    minimized = false;
    sketch = null;
    reference = "";
    showSketch = false;
    film.pause();
    stopAt = null;
    showBase = false;
    draft.value = "";
    resize();
    $("suggestions").hidden = true;
    seek(trial.frame);
    update();
    draft.focus();
  } catch (err) {
    if (
      !err.message.includes("No change") &&
      !err.message.includes("Try a title") &&
      !err.message.includes("matches the original")
    )
      throw err;
    problem = {
      prompt: draft.value.trim(),
      error: err.message.includes("No change")
        ? "I can preview text, colors, size, position and timing in this demo."
        : err.message,
    };
    draft.value = "";
    minimized = false;
    film.pause();
    resize();
    update();
    draft.focus();
  }
};
$("post").onclick = () => {
  if (
    marking ||
    sketch ||
    reference ||
    !trial ||
    draft.value.trim() ||
    showBase
  )
    return;
  const note = {
    scene: trial.scene,
    frame: trial.frame,
    sketch: trial.sketch,
    reference: trial.reference,
    name: "You",
    number: notes.filter((n) => !n.plain).length + 1,
    id: "v" + Date.now() + "-" + copyIndex++,
    request: describeRevision(trial),
  };
  resetTurns();
  notes.unshift(note);
  current = note;
  trial = null;
  showBase = false;
  film.pause();
  sidebar(true);
  switchFilter("open");
  tell("Revision suggested. The original is unchanged.");
};
$("examples").onclick = () => {
  film.pause();
  endPen(true);
  closeRun();
  $("suggestions").hidden = !$("suggestions").hidden;
  $("examples").setAttribute("aria-expanded", String(!$("suggestions").hidden));
};
$("suggestions").innerHTML =
  '<button type="button" id="uploadRef">' +
  icons.photo +
  "Attach reference image</button><strong>Try a change</strong>" +
  presets
    .map(
      (s, i) =>
        '<button type="button" data-preset="' +
        i +
        '">' +
        clean(s) +
        "</button>",
    )
    .join("") +
  "<small>Offline demo · Sample edits only</small>";
$("suggestions").onclick = (e) => {
  if (e.target.closest("#uploadRef")) {
    closeMenu();
    $("referenceFile").click();
    return;
  }
  let b = e.target.closest("[data-preset]");
  if (b) {
    draft.value = presets[+b.dataset.preset];
    draft.focus();
    resize();
    $("suggestions").hidden = true;
  }
};
document.addEventListener("click", (e) => {
  if (!e.target.closest("#examples,#suggestions,#model,#access,#runMenu"))
    closeMenu();
});
releaseClicks();
document.onkeydown = (e) => {
  if (pop.open) {
    popupKey(e);
    return;
  }
  if (e.key === "Escape" && chosen && e.target === draft) {
    if (!draft.value) chosen = null;
    draft.blur();
    resize();
    draw();
    return;
  }
  if (
    e.key === "c" &&
    !e.repeat &&
    !e.ctrlKey &&
    !e.metaKey &&
    !e.altKey &&
    !trial &&
    !problem &&
    !marking &&
    !sketch &&
    !reference &&
    !$("sharing").open &&
    !$("refDialog").open &&
    !e.target.closest("textarea,input,select,[contenteditable]")
  ) {
    e.preventDefault();
    startComment();
    return;
  }
  if (e.target.closest(".say")) return;
  if (
    e.key === "Escape" &&
    (trial || problem) &&
    !minimized &&
    !marking &&
    $("suggestions").hidden &&
    !$("refDialog").open
  ) {
    leaveChat();
    return;
  }
  if (e.key === "Escape") {
    endPen(false);
    closeMenu();
    document.body.classList.remove("focusMode");
    return;
  }
  if (
    marking ||
    $("refDialog").open ||
    e.ctrlKey ||
    e.metaKey ||
    e.altKey ||
    $("sharing").open ||
    e.target.closest("button,textarea,input,a")
  )
    return;
  if (e.target.closest("select,[contenteditable]")) return;
  if (
    !e.shiftKey &&
    reviewReady() &&
    $("commentsBtn").getAttribute("aria-pressed") === "true" &&
    !document.body.classList.contains("focusMode") &&
    $("suggestions").hidden
  ) {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      stepRevision(e.key === "ArrowDown" ? 1 : -1);
      return;
    }
    if (
      !e.repeat &&
      current &&
      statusOf(current) === "open" &&
      visibleNotes().includes(current) &&
      !showBase &&
      ["r", "d"].includes(e.key)
    ) {
      e.preventDefault();
      decide(current, e.key === "r" ? "resolved" : "denied");
      return;
    }
  }
  if (e.code === "Space") {
    e.preventDefault();
    toggle();
  }
  if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
    e.preventDefault();
    film.pause();
    seek(frame + (e.key === "ArrowRight" ? 1 : -1) * (e.shiftKey ? 30 : 1));
  }
};
$("download").href = film.src;
title($("download"), "Download the original film");
$("share").onclick = () => {
  film.pause();
  $("sharing").showModal();
};
$("close").onclick = () => $("sharing").close();
$("save").onclick = () => {
  // Export only submitted notes and decisions. Never serialize in-progress
  // text, unsent replies, playback state or a private agent conversation.
  const doc = pristine.cloneNode(true),
    get = (k) => doc.querySelector("#" + k);
  get("data").textContent = JSON.stringify({ notes }).replaceAll(
    "<",
    "\\u003c",
  );
  const url = URL.createObjectURL(
    new Blob(["<!doctype html>\n", doc.outerHTML], {
      type: "text/html;charset=utf-8",
    }),
  );
  const a = document.createElement("a");
  a.href = url;
  a.download = "Launch-Film-Review.html";
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 30000);
  $("sharing").close();
};
endPen(false);
sidebar(true);
update();
