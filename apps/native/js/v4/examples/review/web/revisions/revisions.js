// Local preview rules for Launch Film. No external agent or project access.
import { base, paint } from "./scene.js";
import { icons } from "./icons.ts";
const presets = [
  "Make the title blue",
  "Make the title 25% bigger",
  "Make the background blue",
  "Change the title to “Made to move.”",
  "Move the title down 50 px",
  "Remove the small text above the title",
  "Land the orb on the snare",
  "Make the date smaller",
  "Make the logo bigger",
];
function revise(request, scene, frame) {
  const s = { ...scene },
    v = request.trim(),
    q = v.toLowerCase(),
    changes = [],
    add = (k, b, label) => {
      if (s[k] !== b) {
        s[k] = b;
        changes.push(label);
      }
    };
  const factor = q.match(/(\d+(?:\.\d+)?)\s*%/),
    p = factor ? Math.min(80, +factor[1]) / 100 : 0.25;
  const smaller = /smaller|shrink|reduce|decrease|tinier/.test(q),
    bigger = /bigger|larger|grow|increase|enlarge|scale up/.test(q);
  const scale = smaller ? 1 - p : bigger ? 1 + p : 1,
    limit = (n, a, b) => Math.max(a, Math.min(b, n)),
    sz = (key, lo, hi, title) => {
      let size = limit(Math.round(s[key] * scale), lo, hi);
      add(key, size, title + " " + s[key] + " → " + size + " px");
    };
  let at = frame;
  const title = v.match(
    /(?:title|headline|text|copy)\s+(?:to|say|read|with|should say|should read|to read|to say)\s+["“‘'](.+?)["”’']\s*[.!]?$/i,
  );
  const color = Object.keys({
    blue: 1,
    black: 1,
    amber: 1,
    orange: 1,
    white: 1,
    red: 1,
    yellow: 1,
    green: 1,
    pink: 1,
    purple: 1,
  }).find((x) => q.includes(x));
  if (title) {
    if (title[1].length > 52) throw Error("Try a title under 53 characters.");
    add("title", title[1], "Title changed to “" + title[1] + "”");
    at = 180;
  } else if (/background|backdrop|gradient/.test(q)) {
    if (["blue", "black", "orange", "amber"].includes(color))
      add(
        "tone",
        color === "orange" ? "amber" : color,
        "Background changed to " + color,
      );
    if (at < 20 || at > 430) at = 180;
  } else if (/orb|ball|snare/.test(q)) {
    if (/snare|beat|sync/.test(q))
      add("landing", 4, "Orb lands on the snare · 0:04");
    else if (/earlier|later/.test(q)) {
      const n = limit(s.landing + (/earlier/.test(q) ? -0.2 : 0.2), 3.25, 4.25);
      add("landing", n, "Orb lands at " + n.toFixed(2) + " s");
    }
    if (scale !== 1)
      add(
        "orb",
        limit(s.orb * scale, 0.4, 2),
        "Orb scaled to " + Math.round(limit(s.orb * scale, 0.4, 2) * 100) + "%",
      );
    at = changes.some((x) => x.startsWith("Orb lands")) ? 120 : 75;
  } else if (/date|release day/.test(q)) {
    sz("date", 16, 85, "Date");
    at = 270;
  } else if (/logo|wordmark/.test(q)) {
    const n = limit(s.logo * scale, 0.4, 1.75);
    add("logo", n, "Logo scaled to " + Math.round(n * 100) + "%");
    at = 378;
  } else if (
    /kicker|eyebrow|small text|above the title|subtitle|tagline/.test(q)
  ) {
    if (/hide|remove|delete|without/.test(q))
      add("kicker", false, "Removed the line above the title");
    if (/show|bring back|restore/.test(q))
      add("kicker", true, "Restored the line above the title");
    at = 180;
  } else if (/title|text|headline|type|copy|make it|move it/.test(q)) {
    if (at < 162 || at > 312) at = 180;
    if (scale !== 1) sz("size", 58, 148, "Title");
    if (
      /\b(up|down|higher|lower|raise|lift)\b/.test(q) &&
      !q.includes("scale up")
    ) {
      const n = Number(q.match(/(\d+)\s*(?:px|pixels)/)?.[1] || 45);
      const y = limit(s.y + (/lower|down/.test(q) ? n : -n), -5, 104);
      add(
        "y",
        y,
        "Title moved " + Math.abs(y - s.y) + " px " + (y < s.y ? "up" : "down"),
      );
    }
    if (color) {
      const colors = {
        blue: "#80c7ff",
        orange: "#ff792e",
        red: "#ff5e53",
        white: "#ffffff",
        amber: "#ffc396",
        yellow: "#ffda58",
        pink: "#ff96ca",
        green: "#97fac4",
        purple: "#c5abff",
        black: "#141211",
      };
      add("ink", colors[color], "Title changed to " + color);
    }
  }
  if (!changes.length)
    throw Error(
      "No change yet. Pick an example or try “Make the title 25% bigger”.",
    );
  if (Object.keys(base).every((k) => s[k] === base[k]))
    throw Error("That matches the original. Try another change.");
  return { request: v, scene: s, frame: at, summary: changes.join(" · ") };
}
const initialNotes = [
  {
    id: "d",
    number: 2,
    comments: [{ name: "Rui", text: "The timing feels right now." }],
    name: "Dana",
    ...revise("Can the orb land on the snare instead?", base, 120),
  },
  {
    id: "r",
    number: 1,
    name: "Rui",
    ...revise("Make the date smaller than the title.", base, 270),
  },
];
const stamp = (n) => "0:" + String(Math.floor(n / 30)).padStart(2, "0");
const clean = (s) =>
  String(s)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
function tone(n) {
  return n.name === "Dana"
    ? "--who:#1187ed;--ink:#ff873c;--wash:#ff6a101c"
    : n.name === "Rui"
      ? "--who:#24b688;--ink:#58d6a5;--wash:#1cb77a1c"
      : "--who:#db5918;--ink:#ff9b66;--wash:#ed671421";
}
const glyph =
  '<svg viewBox="0 0 16 16" aria-hidden="true" fill="currentColor"><path d="M4 2.9Q4 1.9 5 2.5L13 7.3Q14 8 13 8.7L5 13.5Q4 14.1 4 13.1Z"/></svg>';
function overview(n) {
  const s = n.scene,
    all = [];
  function push(key, title, from, to) {
    if (s[key] !== base[key]) all.push({ key, title, from, to });
  }
  function resize(key, object, unit, m = 1) {
    push(
      key,
      (s[key] < base[key] ? "Shrink " : "Enlarge ") + object,
      Math.round(base[key] * m) + unit,
      Math.round(s[key] * m) + unit,
    );
  }
  push(
    "landing",
    s.landing === 4
      ? "Sync orb to snare"
      : s.landing > base.landing
        ? "Delay orb landing"
        : "Land orb earlier",
    base.landing.toFixed(2) + " s",
    s.landing.toFixed(2) + " s",
  );
  resize("orb", "orb", "%", 100);
  resize("date", "release date", " px");
  resize("logo", "logo", "%", 100);
  push("title", "Rewrite title", base.title, s.title);
  resize("size", "title", " px");
  push("ink", "Recolor title", base.ink, s.ink);
  push(
    "y",
    "Move title " + (s.y < base.y ? "up" : "down"),
    base.y + " px",
    s.y + " px",
  );
  push("kicker", "Hide text above title", "Visible", "Hidden");
  push("tone", "Change background", base.tone, s.tone);
  const keys =
    n.frame < 150
      ? ["landing", "orb"]
      : n.frame >= 330
        ? ["logo"]
        : n.frame === 270
          ? ["date"]
          : ["title", "size", "ink", "y", "kicker"];
  const primary = all.find((ch) => keys.includes(ch.key)) ||
    all[0] || { title: "Review change", from: "Original", to: "Preview" };
  return { ...primary, more: Math.max(0, all.length - 1), all };
}
const thumbs = new WeakMap();
// Comments and revisions share one card: who and when, what they said, an
// optional proposed change, then replies and a decision. A revision is a
// comment that carries a change.
function card(n, active = false, expanded = false, unsent = "") {
  const previews = n.plain ? null : thumbs.get(n),
    id = clean(n.id);
  const status = n.status || "open",
    number = String(n.number).padStart(2, "0");
  const replies = n.comments || [],
    name = clean(n.name);
  const subject = n.plain ? " at " + stamp(n.frame) : " on revision " + number;
  const btn = (action, label, title, icon, atts = "") =>
    '<button type="button" data-id="' +
    id +
    '" data-action="' +
    action +
    '" title="' +
    title +
    '" aria-label="' +
    title +
    subject +
    '" ' +
    atts +
    ">" +
    icons[icon] +
    label +
    "</button>";
  const discussion = expanded
    ? '<section class="conversation" aria-label="' +
      (n.plain ? "Replies" : "Comments on revision " + number) +
      '">' +
      replies
        .map(
          (r) =>
            '<div class="response" style="' +
            tone(r) +
            '"><span class="avatar">' +
            clean(r.name[0]) +
            "</span><div><b>" +
            clean(r.name) +
            "</b><p>" +
            clean(r.text) +
            "</p></div></div>",
        )
        .join("") +
      '<form class="say" data-note="' +
      id +
      '"><textarea rows="1" maxlength="1500" placeholder="Reply…" aria-label="' +
      (n.plain ? "Reply to comment" : "Comment on revision " + number) +
      '" id="reply-' +
      id +
      '">' +
      clean(unsent) +
      '</textarea><button type="submit" title="Post reply" aria-label="Post reply" ' +
      (!unsent.trim() ? "disabled" : "") +
      ">" +
      icons.send +
      "</button></form></section>"
    : "";
  const state =
    status === "open"
      ? ""
      : '<span class="state ' +
        status +
        '">' +
        (status === "resolved" ? "Resolved" : "Denied") +
        "</span>";
  const head =
    '<div class="itemHead"><span class="avatar">' +
    name[0] +
    '</span><span class="author">' +
    name +
    "</span><time>" +
    stamp(n.frame) +
    "</time>" +
    (n.plain ? "" : '<span class="kind">Revision ' + number + "</span>") +
    '<span class="spacer"></span>' +
    state +
    "</div>";
  const talk = btn(
    "discuss",
    replies.length
      ? String(replies.length) + (replies.length === 1 ? " reply" : " replies")
      : "Reply",
    expanded ? "Hide replies" : "Reply",
    "comment",
    'aria-expanded="' + expanded + '"',
  );
  if (n.plain) {
    const act =
      status === "open"
        ? btn("resolved", "Resolve", "Resolve comment", "check")
        : btn("open", "Reopen", "Reopen comment", "back");
    return (
      '<article class="revision plainNote' +
      (status === "open" ? "" : " settled") +
      '" data-card="' +
      id +
      '" style="' +
      tone(n) +
      '">' +
      head +
      '<button type="button" class="jump" data-id="' +
      id +
      '" aria-label="' +
      clean(
        "Go to comment by " +
          n.name +
          " at " +
          stamp(n.frame) +
          ". " +
          n.request,
      ) +
      '"><span class="bodyText">' +
      clean(n.request) +
      '</span></button><div class="actions">' +
      talk +
      '<span class="spacer"></span>' +
      act +
      "</div>" +
      discussion +
      "</article>"
    );
  }
  const info = overview(n);
  const dot = (hex) =>
    '<i style="background:' +
    (/^#[a-f0-9]{6}$/i.test(hex) ? hex : "#eee") +
    '"></i>';
  const val = (value) => (info.key === "ink" ? dot(value) : clean(value));
  const delta =
    '<span class="values' +
    (info.key === "ink" ? " swatch" : "") +
    '"><span>' +
    val(info.from) +
    '</span><span class="arrow">→</span><b>' +
    val(info.to) +
    "</b>" +
    (info.more ? "<small>+" + info.more + "</small>" : "") +
    "</span>";
  const decision =
    status === "open"
      ? btn("denied", "Deny", "Deny revision", "x") +
        btn("resolved", "Resolve", "Mark resolved", "check")
      : btn("open", "Reopen", "Reopen", "back");
  const text = info.all
    .map((d) => d.title + " " + d.from + " → " + d.to)
    .join(", ");
  const label =
    "Revision " +
    number +
    " by " +
    n.name +
    " at " +
    stamp(n.frame) +
    ". " +
    text;
  return (
    '<article data-card="' +
    id +
    '" style="' +
    tone(n) +
    '" class="revision' +
    (active ? " selected" : "") +
    (status === "open" ? "" : " settled") +
    '">' +
    head +
    '<button type="button" class="open" aria-haspopup="dialog" data-id="' +
    id +
    '" title="' +
    clean(label) +
    '" aria-label="' +
    clean("Review " + label) +
    '" aria-pressed="' +
    active +
    '"><span class="bodyText">' +
    clean(n.request) +
    '</span><span class="change"><span class="art" aria-hidden="true"><img alt="" src="' +
    previews.after +
    '"><img class="prior" alt="" src="' +
    previews.before +
    '"><span class="swapLabel">Original</span><span class="play">' +
    glyph +
    '</span></span><span class="changeText"><span class="changeTitle">' +
    clean(info.title) +
    "</span>" +
    delta +
    "</span></span></button>" +
    '<div class="actions">' +
    talk +
    (n.sketch
      ? '<span class="attached" title="Has a drawing">' + icons.pen + "</span>"
      : "") +
    (n.reference
      ? '<span class="attached" title="Has a reference image">' +
        icons.photo +
        "</span>"
      : "") +
    '<span class="spacer"></span>' +
    decision +
    "</div>" +
    discussion +
    "</article>"
  );
}
function renderThumbnail(c, n, before, logo) {
  const key = overview(n).key;
  const z =
    key === "date" ? 3.8 : key === "landing" ? 1.32 : key === "orb" ? 1.45 : 1;
  const cy = key === "date" ? 612 : key === "landing" ? 405 : 405;
  const width = c.canvas.width;
  c.save();
  c.scale(width / 1440, width / 1440);
  c.translate(790, 337);
  c.scale(z, z);
  c.translate(-720, -cy);
  paint(c, n.frame / 30, before ? base : n.scene, logo);
  c.restore();
}
function marker(n) {
  return (
    '<button class="marker" data-id="' +
    n.id +
    '" style="' +
    tone(n) +
    ";left:" +
    n.frame / 4.5 +
    '%" title="' +
    clean(n.name + " · " + stamp(n.frame) + " · " + n.request) +
    '" aria-label="Preview ' +
    clean(n.name) +
    " at " +
    stamp(n.frame) +
    '">' +
    clean(n.name[0]) +
    "</button>"
  );
}

export {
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
};
