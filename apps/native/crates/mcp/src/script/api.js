// The `pm` library a script edits with (declared in api.d.ts). Each function
// is one host tool call, made with the same access, revision and Undo rules
// as a direct call. `__registry` is prepended by the host.
"use strict";
{
  const raw = globalThis.__call;
  const begin = globalThis.__start;
  // What a script returns with its logs (pm_runtime_v8::OUTPUT_BYTES, w255:
  // 64 KB): the compact reads and pages are sized inside it.
  const RETURN_BYTES = 64 * 1024, RETURN_KB = RETURN_BYTES / 1024;
  // A read over this comes back lean by default: what to act on.
  const LEAN_BYTES = 8 * 1024;
  delete globalThis.__call;
  delete globalThis.__start;
  // Parallel reads: the host runs them off the script's thread and settles
  // each by its ticket, so `Promise.all` over them runs them together.
  const waiting = new Map();
  // A media file's probe doesn't change while a script runs (w247: three
  // reels probed the one file 547 times and passed the 2000 calls a script
  // may make): each probe is asked once a script.
  const probed = new Map();
  // The document's reads (the timeline, the project state) are answered
  // again from the last read while nothing has changed it: any call not on
  // this list may change the document and clears them (w247: three reels
  // read the timeline 739 times).
  const read = new Map();
  const PURE = new Set(["get_timeline", "get_project_state", "probe_media", "transcribe_media", "media_waveform", "sample_media_frames", "list_media", "check_project", "render_frames", "script.state", "script.code3d", "script.progress", "script.card", "script.show", "script.watch", "script.result", "script.skills", "media_contact_sheet", "list_commands", "get_panel_state", "get_panel_layout"]);
  const CACHED = new Set(["get_timeline", "get_project_state"]);
  Object.defineProperty(globalThis, "__settle", {
    value: (id, ok, text) => {
      const w = waiting.get(id);
      if (!w) return;
      waiting.delete(id);
      if (ok) w.resolve(JSON.parse(text));
      else w.reject(new Error(text));
    },
  });
  const REG = __registry;
  const fail = (message) => {
    throw new Error(message);
  };
  const checkDropped = (tool, r) => {
    if (r && typeof r === "object" && r.status === "dropped") {
      fail(r.reason ?? `${tool} was dropped.`);
    }
    return r;
  };
  const needId = (id, what) => {
    if (typeof id !== "string" || !id) fail(`${what} did not return an id.`);
    return id;
  };
  const list = (ids) => (Array.isArray(ids) ? [...ids] : [ids]);
  // Frame handles: only opaque host frame ids stay here; image bytes never
  // enter the V8 heap.
  const frameIds = new WeakMap();
  const framesOf = (r, labels) =>
    (r.__images ?? []).map((image, i) => {
      const { label, time } = labels(i);
      const frame = Object.freeze({ label, time });
      frameIds.set(frame, image.id);
      return frame;
    });
  const near = (written, values) => {
    const w = String(written).toLowerCase();
    return values
      .map((v) => [v, String(v).toLowerCase()])
      .sort(([, a], [, b]) => (a.includes(w) || w.includes(a) ? -1 : 0) - (b.includes(w) || w.includes(b) ? -1 : 0))
      .map(([v]) => v)
      .slice(0, 8);
  };
  const effectInfo = (id) => REG.effects.find((e) => e.id === id);
  const transitionInfo = (id) => REG.transitions.find((t) => t.id === id);
  const unknownEffect = (id) =>
    fail(`No effect "${id}". Did you mean ${near(id, REG.effects.map((e) => e.id)).map((v) => JSON.stringify(v)).join(", ")}? pm.effects.list() lists them all.`);
  const unknownTransition = (id) =>
    fail(`No transition "${id}". Installed: ${REG.transitions.map((t) => JSON.stringify(t.id)).join(", ")}.`);

  // Effect parameters: reference parameters (layer, asset, path) go in the
  // effect's inputs; values are checked against the registry's ranges.
  const split = (info, params) => {
    const values = {};
    const inputs = {};
    for (const [key, value] of Object.entries(params ?? {})) {
      if (value === undefined) continue;
      const p = info.params.find((q) => q.key === key);
      if (!p) fail(`${info.id} has no parameter "${key}". Its parameters: ${info.params.map((q) => q.key).join(", ")}.`);
      if (p.type === "layer") inputs[key] = { layerId: value, stage: "effects" };
      else if (p.type === "asset") inputs[key] = { kind: "asset", assetId: value };
      else if (p.type === "path") inputs[key] = { kind: "path", layerId: value.layer, pathId: value.path };
      else {
        if (typeof value === "number" && ((p.min !== undefined && value < p.min) || (p.max !== undefined && value > p.max))) {
          fail(`${info.id}.${key} is ${p.min}–${p.max}${p.unit ? " " + p.unit : ""}; got ${value}.`);
        }
        if (p.options && !p.options.some((o) => o.value === value)) {
          fail(`${info.id}.${key} is one of ${p.options.map((o) => `${o.value} (${o.label})`).join(", ")}; got ${JSON.stringify(value)}.`);
        }
        values[key] = value;
      }
    }
    return { values, inputs };
  };
  const instanceOf = (e) => ("effect" in e && "layer" in e ? { layer: e.layer, id: e.id } : fail("Pass an effect from pm.effects.add or pm.effects.on."));
  const ease = (e) => e;
  const source = (s) => ("asset" in s ? { assetId: s.asset } : "path" in s ? { path: s.path } : { layerId: s.clip });
  const windowArgs = (o) => ({ ...(o.start !== undefined ? { start: o.start } : {}), ...(o.end !== undefined ? { end: o.end } : {}) });
  // Times to the millisecond: a read stays small enough to return or keep.
  const ms = (t) => (typeof t === "number" ? Math.round(t * 1000) / 1000 : t);
  const words = (segments) => segments.flatMap((s) => (s.words ?? []).map((w) => (Array.isArray(w) ? { text: w[0], start: ms(w[1]), end: ms(w[2]) } : { ...w, start: ms(w.start), end: ms(w.end) })));
  const tuple = (w) => (Array.isArray(w) ? [w[0], ms(w[1]), ms(w[2])] : [w.text, ms(w.start), ms(w.end)]);
  // A word read back from any of its forms: an object, a tuple
  // [text, start, end], or an indexed tuple [i, text, start, end, speaker?]
  // (pm.media.words, pm.media.dialogue); `i` its index (else its position).
  const wordOf = (w, i) => {
    if (!Array.isArray(w)) return { i: Number.isInteger(w.i) ? w.i : Number.isInteger(w.index) ? w.index : i, ...w };
    if (typeof w[0] === "number" && typeof w[1] === "string") return { i: w[0], text: w[1], start: w[2], end: w[3], ...(typeof w[4] === "number" ? { speaker: w[4] } : {}) };
    return { i, text: w[0], start: w[1], end: w[2] };
  };
  const AV = /\.(mp4|mov|m4v|mkv|webm|avi|mxf|mts|m2ts|mpg|mpeg|3gp|wmv|flv|wav|mp3|aac|m4a|flac|ogg|oga|opus|aif|aiff|caf|wma)$/i;
  const LOG = { appleLog: [12, 9], sLog3: [6, 10], vLog: [7, 11], logC3: [8, 12], logC4: [9, 13] };
  const GAMUT = { appleWideGamut: 12, sGamut3: 5, sGamut3Cine: 6, vGamut: 7, awgGen3: 8, awgGen4: 9, bt2020: 2, displayP3: 1, bt709: 0 };
  const LOOKS = {
    natural: { contrast: 6, saturation: 102 },
    cinematic: { contrast: 18, saturation: 88, temperature: 4, liftBlue: 0.035, liftGreen: 0.01, gainRed: 1.05, gainBlue: 0.96 },
    warm: { temperature: 18, tint: 3, saturation: 104, gainRed: 1.04 },
    cool: { temperature: -18, saturation: 96, liftBlue: 0.03 },
    punchy: { contrast: 26, saturation: 118, pivot: 0.42 },
    muted: { contrast: -8, saturation: 70, liftMaster: 0.03 },
    blackAndWhite: { saturation: 0, contrast: 20 },
  };
  const NEUTRAL = { contrast: 0, saturation: 100, temperature: 0, tint: 0, pivot: 0.435, gainRed: 1, gainGreen: 1, gainBlue: 1, gainMaster: 1 };
  const MUSIC_NAME = /\b(music|bgm|bed|soundtrack|score|backing|ambient|tone|jingle|beat|loop)\b/i;

  const encoding = (v) => {
    const c = v?.color ?? {};
    const log = ["appleLog", "sLog3", "vLog", "logC3", "logC4"].includes(c.transfer) ? c.transfer : null;
    return { primaries: c.primaries ?? "unspecified", transfer: c.transfer ?? "displayE", matrix: c.matrix ?? "bt709", range: c.range ?? "limited", bitDepth: c.bitDepth ?? 8, hdr: c.hdr ?? null, log };
  };
  const probe = (r) => {
    const v = (r.video ?? [])[0];
    const a = (r.audio ?? [])[0];
    return {
      duration: r.duration ?? 0, container: r.format ?? "", bitrateKbps: r.bitrateKbps ?? null,
      video: v ? { codec: v.codec ?? "", width: v.width ?? 0, height: v.height ?? 0, fps: v.fps ?? 0, alpha: !!v.alpha } : null,
      audio: a ? { codec: a.codec ?? "", channels: a.channels ?? 0, sampleRate: a.sampleRate ?? 0 } : null,
      raw: r,
    };
  };
  const wave = (r) => ({
    // A clip's silences in composition time; an asset's in source time.
    silences: (r.compositionSilences ?? r.silences ?? []).map((s) => [s[0], s[1]]),
    integratedLufs: r.loudness?.integratedLufs ?? null,
    loudnessRangeLu: r.loudness?.loudnessRangeLu ?? null,
    peakDb: r.loudness?.peakDb ?? null,
    clipping: !!r.loudness?.clipping,
    levels: r.levels ?? null,
    raw: r,
  });
  const layer = (s) => {
    const l = {
      id: s.id, index: s.index, name: s.name ?? "", type: s.type, start: s.from, end: s.end, duration: s.duration,
      group: s.group ?? null, parent: s.parent ?? null, locked: !!s.locked, visible: s.visible !== false, solo: !!s.solo,
    };
    if (s.smartControls !== undefined) l.agentControls = l.smartControls = s.smartControls;
    if (s.labelColor !== undefined) l.labelColor = s.labelColor;
    if (s.assetId !== undefined) {
      l.asset = s.assetId;
      // A clip always says where in its media it plays (w238: agents'
      // types read sourceIn/sourceOut as possibly undefined).
      l.sourceIn = s.sourceIn ?? 0;
      l.speed = s.speed ?? 1;
      l.sourceOut = typeof s.sourceOut === "number" ? s.sourceOut : Number((l.sourceIn + (s.duration ?? 0) * l.speed).toFixed(6));
      l.hasAudio = s.type === "audio" || !!s.embeddedAudio;
    }
    return l;
  };
  // pm.project.outline: one short line a layer, for an agent's first read.
  // A full pm.layers.get is some 3 KB of mostly default values.
  const OUTLINE_DETAIL = 150;
  const OUTLINE_DEFAULTS = { opacity: 100, "scale.x": 100, "scale.y": 100, "scale.z": 100, perspective: 50, "c.gain": 1, "c.audioGain": 1 };
  // A composition's background as one colour (its fill is an object once set).
  const fillText = (fill) => typeof fill === "string" ? fill : fill?.stops?.length ? (fill.type === "solid" ? String(fill.stops[0].color).toLowerCase() : `${fill.type} gradient ${fill.stops.map((s) => s.color).join(" to ")}`) : "";
  const num3 = (v) => (typeof v === "number" ? String(Math.round(v * 1000) / 1000) : String(v));
  const outlineValue = (v) => {
    if (typeof v === "number") return num3(v);
    if (typeof v === "string") return JSON.stringify(v.length > 160 ? `${v.slice(0, 160)}…` : v);
    if (typeof v === "boolean") return String(v);
    const text = JSON.stringify(v) ?? "null";
    return text.length > 160 ? `${text.slice(0, 160)}…` : text;
  };
  // What a 3D layer shows, in place of its whole stored scene node.
  const OUTLINE_3D = {
    clearcoatRoughness: 0.03, emissive: "#000000", emissiveIntensity: 1, ior: 1.5, opacity: 1, specular: 1, visible: true,
    "light.angle": 45, "light.decay": 2, "light.penumbra": 0.4, "light.color": "#FFFFFF", "camera.near": 0.01, "camera.far": 1000, "camera.zoom": 1,
    "environment.ambientColor": "#FFFFFF", "environment.exposure": 1,
    "materialOptions.castsShadows": "on", "materialOptions.acceptsShadows": true, "materialOptions.acceptsLights": true, "materialOptions.appearsInReflections": true,
  };
  const outline3d = (kind, data) => {
    if (kind === "light") return `3D ${data.light?.type ?? "sun"} light`;
    if (kind === "camera") return `3D camera${data.environment?.background ? `, background ${data.environment.background}` : ""}`;
    const o = data.object ?? {}, s = o.source ?? {};
    for (const k of ["world", "fog", "terrain", "scatter"]) if (o[k]) return `3D ${k}${o[k].preset ? ` ${o[k].preset}` : ""}${o[k].model ? ` of ${o[k].model} on ${o[k].surface}` : ""}`;
    if (s.code) return `3D model from code (${s.code.length} characters; pm.read3d reads it, pm.make3d changes it)`;
    if (s.primitive) return `3D ${s.primitive} ${JSON.stringify(s.parameters ?? {})}`;
    if (o.modeling) return `3D model, recipe ${JSON.stringify({ solid: o.modeling.solid }).slice(0, 300)}`;
    if (s.mesh) return `3D mesh of ${Math.round((s.mesh.indices?.length ?? s.mesh.positions?.length ?? 0) / 3)} triangles`;
    return `3D ${s.assetId ? `imported model ${s.assetId}` : s.nature ?? (s.lathe ? "turned shape" : "extruded shape")}`;
  };
  const outlineLine = (l, item, names) => {
    const parts = [`${l.id} ${JSON.stringify(l.name)} ${l.type} ${num3(l.start)}–${num3(l.end)}`];
    const flags = [l.visible ? null : "hidden", l.locked ? "locked" : null, l.solo ? "solo" : null, l.group ? `in ${l.group}` : null, l.parent ? `parent ${l.parent}` : null].filter(Boolean);
    if (flags.length) parts[0] += ` (${flags.join(", ")})`;
    if (l.asset) parts.push(`media ${l.asset} ${JSON.stringify(names.get(l.asset) ?? "")}${l.type === "image" ? "" : ` source ${num3(l.sourceIn)}–${num3(l.sourceOut)}${l.speed !== 1 ? ` speed ${num3(l.speed)}` : ""}${l.hasAudio ? "" : " (no sound)"}`}`);
    if (!item) return parts.join(" | ");
    const props = item.properties ?? [];
    const effects = item.effects ?? [];
    const expressed = (p) => `expression ${outlineValue(p.expression)}${p.error ? ` (fails: ${p.error})` : ""}`;
    const keyed = (p) => {
      const keys = p.keyframes ?? [];
      const at = (k) => `${num3(k.compositionTime ?? k.time)}s ${outlineValue(k.value)}`;
      return keys.length > 6 ? `keys ${keys.slice(0, 3).map(at).join(", ")} … ${at(keys[keys.length - 1])} (${keys.length})` : `keys ${keys.map(at).join(", ")}`;
    };
    const own = new Set(props.map((p) => p.path));
    const content = [];
    const studio = String(item.content?.definition ?? "").match(/^powermove\.3d\.(object|light|camera)$/)?.[1];
    if (studio) content.push(outline3d(studio, item.content.data ?? {}));
    for (const [key, raw] of studio ? [] : Object.entries(item.content ?? {})) {
      if (["asset", "w", "h", "fit"].includes(key) && l.asset) continue;
      if (own.has(`c.${key}`)) continue;
      const v = raw && typeof raw === "object" && !Array.isArray(raw) && "v" in raw ? raw.v : raw;
      if (v === null || v === undefined || v === false || v === "" || (Array.isArray(v) && !v.length)) continue;
      content.push(Array.isArray(v) ? `${key} ×${v.length}` : `${key} ${outlineValue(v)}`);
    }
    if (content.length) parts.push(content.join(", "));
    const changed = [];
    for (const p of props) {
      if (effects.some((e) => p.path.startsWith(`${e.id}.`)) || p.path.startsWith("anchor.")) continue;
      if (studio && !(p.keyframes ?? []).length && !p.expression && (p.value === OUTLINE_3D[p.path.replace(/^m\./, "")]
        || p.path.startsWith("camera.target") && item.content.data?.camera?.autoOrient === "off")) continue;
      if ((p.keyframes ?? []).length) changed.push(`${p.path} ${keyed(p)}`);
      else if (p.expression) changed.push(`${p.path} ${expressed(p)}`);
      else if (p.value !== (OUTLINE_DEFAULTS[p.path] ?? 0) && p.value !== null && p.value !== undefined) changed.push(`${p.path} ${outlineValue(p.value)}`);
    }
    if (changed.length) parts.push(changed.join(", "));
    for (const e of effects) {
      const info = effectInfo(e.type);
      const set = props.filter((p) => p.path.startsWith(`${e.id}.`)).filter((p) => (p.keyframes ?? []).length || p.expression || p.value !== info?.params.find((q) => q.key === p.path.slice(e.id.length + 1))?.default)
        .map((p) => `${p.path.slice(e.id.length + 1)} ${(p.keyframes ?? []).length ? keyed(p) : p.expression ? expressed(p) : outlineValue(p.value)}`);
      parts.push(`effect ${e.type} (${e.id}${e.enabled === false ? ", off" : ""})${set.length ? `: ${set.join(", ")}` : ""}`);
    }
    for (const edge of ["in", "out"]) if (item.transitions?.[edge]) parts.push(`transition ${edge} ${item.transitions[edge].type ?? ""} ${num3(item.transitions[edge].dur ?? 0)} s`);
    return parts.join(" | ");
  };
  const matches = (l, f) => {
    if (!f) return true;
    if (f.type !== undefined && !(Array.isArray(f.type) ? f.type : [f.type]).includes(l.type)) return false;
    if (f.name !== undefined) {
      if (f.name instanceof RegExp ? !f.name.test(l.name) : !l.name.toLowerCase().includes(String(f.name).toLowerCase())) return false;
    }
    if (f.at !== undefined && !(l.start <= f.at && f.at < l.end)) return false;
    if (f.group !== undefined && l.group !== f.group) return false;
    // clips: true keeps video and audio clips (w242: agents asked for it).
    if (f.clips === true && !(typeof l.asset === "string" && (l.type === "video" || l.type === "audio") && typeof l.sourceIn === "number")) return false;
    return true;
  };
  const unspoken = (ranges, wlist) => {
    if (!wlist) return ranges.map(([s, e]) => [s, e]);
    const out = [];
    for (const [s, e] of ranges) {
      let start = s;
      for (const w of wlist.filter((w) => w.end > s && w.start < e).sort((a, b) => a.start - b.start)) {
        if (w.start - 0.05 > start) out.push([start, w.start - 0.05]);
        start = Math.max(start, w.end + 0.05);
      }
      if (e > start) out.push([start, e]);
    }
    return out;
  };
  // Word edges aligned to where the audio goes quiet (silences of 0.3 s or
  // more at -40 dB, same time base as the words): speech models stretch a
  // word over the pause after it or start the next one late. A word that
  // ends within 0.3 s of a silence (or inside it) ends where it starts; one
  // that starts inside or within 0.3 s after it starts where it ends; one
  // timed across a whole silence is split there, keeping its larger side.
  // Words wholly inside a silence are left as they are.
  const fitToAudio = (wlist, silences) => {
    const ws = wlist.map((w) => ({ ...w })).sort((a, b) => a.start - b.start);
    for (const [q0, q1] of silences) {
      const across = ws.find((w) => w.start < q0 - 1e-3 && w.end > q1 + 1e-3);
      if (across) {
        if (q0 - across.start >= across.end - q1) across.end = q0;
        else across.start = q1;
      }
      const before = ws.filter((w) => w.start < q0 - 1e-3).pop();
      if (before && before.end >= q0 - 0.3 && before.end <= q1 + 1e-3 && !ws.some((w) => w.start > before.end && w.start < q0)) before.end = q0;
      const after = ws.find((w) => w.start >= q0 - 1e-3 && w.end > q1 + 1e-3);
      if (after && after.start <= q1 + 0.3 && !ws.some((w) => w !== after && w.end > q1 && w.end < after.start)) after.start = q1;
    }
    return ws;
  };
  // Measured quiet from a 10 ms peak envelope (dBFS): the recording's floor
  // is its 10th-percentile level; quiet is within 20 dB of it and no louder
  // than -38 dBFS (a noisy floor gets 6 dB), so no voice is there.
  const quietOf = (lv) => {
    const db = lv.db;
    const sorted = db.filter(Number.isFinite).slice().sort((a, b) => a - b);
    const floor = sorted.length ? sorted[Math.floor(sorted.length * 0.1)] : -100;
    const thr = floor > -44 ? floor + 6 : Math.min(floor + 20, -38);
    const at = (t) => {
      const i = Math.round((t - lv.start) * lv.rate);
      return i >= 0 && i < db.length ? db[i] : null;
    };
    // Speaking level: within 12 dB of the speech, never under -45 dBFS, nearer the speech than the floor.
    const speech = sorted.length ? sorted[Math.floor(sorted.length * 0.85)] : -100;
    const sound = Math.max(speech - 12, -45, (speech + floor) / 2);
    return { db, start: lv.start, rate: lv.rate, step: 1 / lv.rate, floor, thr, sound, at, quiet: (t) => { const v = at(t); return v !== null && v <= thr; } };
  };
  // Quiet stretches of `min` seconds or more, [start, end] in the envelope's time.
  const quietRuns = (q, min = 0.3) => {
    const out = [];
    let from = null;
    q.db.forEach((v, i) => {
      const t = q.start + i / q.rate;
      if (v <= q.thr) from ??= t;
      else if (from !== null) {
        if (t - from >= min) out.push([from, t]);
        from = null;
      }
    });
    if (from !== null && q.start + q.db.length / q.rate - from >= min) out.push([from, q.start + q.db.length / q.rate]);
    return out;
  };
  // An edge moved onto measured quiet within [lo, hi]: the nearest quiet
  // 10 ms within 0.75 s if it is at most 0.12 s away; else, between words
  // said in one breath, the deepest dip within 0.12 s if it is -44 dBFS or
  // quieter. Otherwise not placed, with why.
  const snapEdge = (q, t, lo, hi) => {
    if (hi < lo - 1e-6) return { ok: false, why: "there is no room between the words" };
    const c = Math.min(hi, Math.max(lo, t));
    let found = null;
    for (let d = 0; d <= 0.75 + 1e-9 && found === null; d += q.step) {
      for (const x of d ? [c - d, c + d] : [c]) {
        if (x >= lo - 1e-9 && x <= hi + 1e-9 && q.quiet(x)) {
          found = x;
          break;
        }
      }
    }
    if (found !== null && Math.abs(found - c) <= 0.12 + 1e-9) return { ok: true, at: found, quiet: true };
    let dip = null;
    for (let x = Math.max(lo, c - 0.12); x <= Math.min(hi, c + 0.12) + 1e-9; x += q.step) {
      const v = q.at(x);
      if (v !== null && (dip === null || v < dip.db)) dip = { at: x, db: v };
    }
    if (dip && dip.db <= -44) return { ok: true, at: dip.at, quiet: false };
    return { ok: false, why: found !== null ? `the nearest quiet is ${Math.abs(found - c).toFixed(2)} s away` : `it sits in running sound (deepest dip ${dip ? dip.db : "unknown"} dBFS)` };
  };
  // Seconds from t to the nearest sound in one direction (up to 1 s).
  const toSpeech = (q, t, dir) => {
    for (let d = 0; d <= 1; d += q.step) if (!q.quiet(t + dir * d)) return d;
    return 1;
  };
  // Sentences from timed words: a word ending in . ? ! or … closes one
  // (titles like "Mr." don't); a transcript with no such marks, or a run-on
  // over 12 s (fast speech often loses its marks), splits at pauses of 0.7 s
  // or more.
  const ABBREV = /^(mr|mrs|ms|dr|st|vs|etc|jr|sr|mt|no)\.$/i;
  const sentencesOf = (wlist) => {
    const ws = [...wlist].filter((w) => String(w.text).trim()).sort((a, b) => a.start - b.start);
    const closes = (w) => /[.?!…]["'”’)\]]*$/.test(w.text.trim()) && !ABBREV.test(w.text.trim());
    const marked = ws.some(closes);
    const out = [];
    let cur = [];
    ws.forEach((w, i) => {
      cur.push(w);
      const next = ws[i + 1];
      if (marked ? closes(w) : !next || next.start - w.end >= 0.7) {
        out.push(cur);
        cur = [];
      }
    });
    if (cur.length) out.push(cur);
    const split = out.flatMap((s) => {
      if (!marked || s[s.length - 1].end - s[0].start <= 12) return [s];
      const parts = [[s[0]]];
      for (let i = 1; i < s.length; i++) {
        if (s[i].start - s[i - 1].end >= 0.7) parts.push([]);
        parts[parts.length - 1].push(s[i]);
      }
      return parts;
    });
    return split.map((s) => ({ start: s[0].start, end: s[s.length - 1].end, text: s.map((w) => w.text.trim()).join(" "), words: s.length }));
  };
  // Words that point back to something said earlier (a reel's opening
  // can't lean on them), on lower-case words with the punctuation dropped.
  const BACK_REFERENCE = /^(?:(?:so|and|but|because|cause|also|then|like|well|now|yeah|okay)\s+)*(?:(?:like|as)\s+(?:i|we|you)\s+(?:said|mentioned|was saying|were saying|told you)|(?:i|we)\s+(?:said|mentioned)\s+(?:before|earlier)|(?:that's|that is|this is|which is)\s+why|going back to|back to what|remember\s+(?:when|what|how)|(?:he|she|they)\s+(?:said|says|just said)|the same thing|that one|this one|again)\b/;
  // A range moved onto whole sentences: it starts on the sentence its start
  // falls in (the hook is never dropped) and ends on the last that ends in it
  // (1 s of slack), with 0.12 s of air kept clear of the neighbouring words;
  // a range shorter than one sentence takes the nearest.
  const snapSentences = (range, wlist) => {
    const pad = 0.12;
    const [a, b] = range;
    if (!(b > a)) fail(`A range needs start < end; got [${a}, ${b}].`);
    const ss = sentencesOf(wlist);
    if (!ss.length) fail("No words to snap to: transcribe the media first (pm.media.transcribe).");
    const nearest = (list, f) => list.reduce((best, s) => (f(s) < f(best) ? s : best));
    // The sentence the chosen start falls in (or the next one, when it falls
    // between sentences): a hook is never dropped.
    const first = ss.find((s) => s.end > a + 1e-6) ?? nearest(ss, (s) => Math.abs(s.start - a));
    const later = ss.filter((s) => s.end > first.start);
    const last = later.filter((s) => s.end <= b + 1).pop() ?? nearest(later, (s) => Math.abs(s.end - b));
    const ws = [...wlist].sort((x, y) => x.start - y.start);
    const before = ws.filter((w) => w.end <= first.start + 1e-6).pop();
    const after = ws.find((w) => w.start >= last.end - 1e-6);
    const start = Math.max(0, before ? Math.max(first.start - pad, (before.end + first.start) / 2) : first.start - pad);
    const end = after ? Math.min(last.end + pad, (last.end + after.start) / 2) : last.end + pad;
    const inside = ss.filter((s) => s.start >= first.start && s.end <= last.end);
    return {
      start: Number(start.toFixed(3)), end: Number(end.toFixed(3)),
      sentences: inside.length, first: first.text, last: last.text,
      text: inside.map((s) => s.text).join(" "),
    };
  };

  // A cut range: [start, end] or { start, end, kind, reason, words, check }.
  // The options' kind/reason/check describe ranges that carry none.
  const CUT_KINDS = ["pause", "filler", "retake", "aside", "other"];
  const noted = (ranges, o) => ranges.map((r, i) => {
    const n = Array.isArray(r) ? {} : (r ?? {});
    const [s, e] = Array.isArray(r) ? r : [n.start, n.end];
    if (typeof s !== "number" || typeof e !== "number") fail(`pm.timeline.cut: range ${i} needs start and end seconds ([start, end] or { start, end, kind, reason }).`);
    // "restart" is a retake that the gate tries other ways to cut (w229).
    const asked = n.kind ?? o?.kind;
    if (asked !== undefined && asked !== "restart" && !CUT_KINDS.includes(asked)) fail(`pm.timeline.cut: kind is one of ${CUT_KINDS.join(", ")} or restart; got "${asked}".`);
    const kind = asked === "restart" ? "retake" : asked;
    const check = n.check ?? o?.check;
    const note = {};
    if (kind !== undefined) note.kind = kind;
    const reason = n.reason ?? o?.reason;
    if (reason) note.reason = String(reason);
    if (n.words !== undefined) note.words = String(n.words);
    if (check) note.check = check === true ? "unsure" : check;
    if (n.exact ?? o?.exact) note.exact = true;
    // An edge pinned where asked: not a join of its own (where a cut runs on
    // into the next clip) or one pm.cuts.adjust keeps still.
    if (Array.isArray(n.pin) && (n.pin[0] === true || n.pin[1] === true)) note.pin = [n.pin[0] === true, n.pin[1] === true];
    // A short crossfade where a held filler runs into a word kept (w241).
    if (typeof n.fade === "number" && n.fade > 0 && n.fade <= 0.05) Object.assign(note, { fade: n.fade, fadeEdge: n.fadeEdge === "start" ? "start" : "end" });
    return { s, e, note };
  });
  // Transcript words keep a pause (or an undescribed range) to its unspoken
  // parts; a filler, retake or aside cut takes the words it names.
  const unspokenNoted = (items, wlist) => items.flatMap((it) =>
    (it.note.exact || (it.note.kind && it.note.kind !== "pause") ? [[it.s, it.e]] : unspoken([[it.s, it.e]], wlist)).map(([s, e]) => ({ s, e, note: it.note })));

  // pm.ui: the editor's surfaces as data. Reads no tool answers (the stored
  // keymap, settings) and `present` go through host `script.ui`.
  const uiCall = (args) => JSON.parse(raw("script.ui", JSON.stringify(args)));
  const control = (op, args = {}) => JSON.parse(raw("script.control", JSON.stringify({ op, args })));
  // Built-ins that ship their source as an extension (fork_builtin_extension).
  // Settings ships source too but is reserved for Powermove.
  const UI_SCREENS = ["home", "recents", "trash", "store"];
  const UI_FORKS = [...UI_SCREENS, "panel-header", "timeline", "inspector", "layer-effects", "viewer", "assets", "fxbrowser", "color", "easing", "outliner", "agent", "export", "toolbar", "status-bar"];
  // Native panels with no shipped extension source (pm_shell::layout::PANELS less the forkable ones).
  const UI_NATIVE = ["gradient-controls", "takes", "shader", "perf", "notes", "scopes", "mixer", "captions", "transcript", "workspaces"];
  // The v4 extension API (api/v4/builtin.ts) that reaches each surface without forking it.
  const UI_EXTEND = {
    ...Object.fromEntries(UI_SCREENS.map(id => [id, `pm.controls.mount on screen.${id}, screen.${id}.sidebar or screen.${id}.content. Fork ${id} to write a complete ScreenView with live state and actions. Recents and Trash override Home.`])),
    timeline: "timeline.chrome({ rowHeight, clipRadius, gutterWidth, rulerHeight, keyframeSize }), timeline.paint(clips => shapes) for clip colour and marks, slots timeline.toolbar|header|top|bottom|footer, menus timeline:context",
    viewer: "overlays.viewer, tools.register (viewer tools and gizmos), slots viewer.hud|top|bottom|controls.left|controls.right, menus viewer:context",
    inspector: "slots inspector.header|top|bottom, menus inspector:context",
    "layer-effects": "slots layerEffects.top|bottom, effects.register",
    assets: "slots assets.toolbar|top|bottom, menus assets:context, media.importFiles",
    fxbrowser: "effects.register, transitions.register, slots effects.top|bottom, menus effects:context",
    color: "slots color.top|bottom",
    easing: "slots easing.top|bottom",
    outliner: "slots outliner.top|bottom",
    agent: "slots agent.toolbar|top|bottom",
    export: "slots export.top|bottom",
    layout: "workspace.openPanel|closePanel|focusPanel|setLayout in an extension; or pm.ui.place",
    keymap: "commands.register({ id, title, key }) binds an extension command's key; or pm.ui.bind",
    commands: "commands.register (palette and keys), menuBar.contribute (menu bar)",
    menus: "menuBar.contribute(menu, items), menus.contribute(location, ctx => items) for panel, layer, timeline, viewer, assets, inspector, effects, home, toolbar and statusBar context menus",
    toolbar: "toolbar.contribute({ id, label, icon, zone, onClick }) adds a button; toolbar.modify(target, patch) restyles title|tools|add|tasks|agent|export|panelLibrary; toolbar.contributeAddItem adds to +; slots toolbar.leading|center|trailing. For glass groups use pm.controls.mount on toolbar.leading|center|afterAdd|trailing or chrome.topBar with kind glass and children. pm.controls.unmount removes a group. Set material liquidGlass or flat on toolbar.<id> or glass.toolbar to change the background.",
    statusBar: "statusBar.contribute({ id, side, text, onClick }), statusBar.modify(state|offline|dimensions|workspace, patch), slots statusBar.left|center|right",
    themes: "themes.register({ id, title, tokens, controls, scopes }) and themes.activate(id) restyle the whole window: tokens are pm-design field names (\"colors.accent\": \"#rrggbb\", \"metrics.gap\": 8); controls restyle control families in the GPUI kit and V4's drawn kit alike: checkbox.ink (and on.ink), progress.track/.fill, disclosure.ink, row.selected.fill; controls.slider.native.fill sets the system slider's track fill; scopes[\"timeline\" | \"inspector\" | \"panel\" | \"panel:<id>\"].controls restyles a surface or one panel. themes.activate is a request: the person's choice (look.choose, look.reset) stands over it. pm.ui.read(\"themes\") returns the selection, effective values and diagnostics; timeline.chrome for timeline geometry",
    settings: "none: Settings is reserved for Powermove",
    extensions: "pm.extensions.fork / rebase / publish, pm.extensions.store.*",
  };
  const UI_PANEL_EXTEND = (id) => UI_EXTEND[id] ?? `slots panel:${id}.top|bottom, panelHeader.contribute("${id}", …) and panelHeader.modify, menus panel:context`;
  // Which app commands belong to which surface, by id.
  const UI_COMMAND_SURFACE = (c) =>
    c.startsWith("timeline.") ? "timeline"
      : c.startsWith("viewer.") || c.startsWith("transport.") || ["play", "pause", "gotoStart", "gotoEnd", "toggleLoop", "stepFrames", "fitView", "fitComposition", "fitComp"].includes(c) ? "viewer"
        : c.startsWith("color.") ? "color"
          : c === "shortcuts" ? "keymap"
            : null;
  const UI_CHROME = [
    ...UI_SCREENS.map(id => [id, "screen", id[0].toUpperCase() + id.slice(1), { read: true, act: false, place: false, fork: true, extend: true }, [UI_EXTEND[id]]]),
    ["layout", "layout", "Layout (docks and panels)", { read: true, act: false, place: true, fork: false, extend: true }, ["The layout is data, not code: write it whole with pm.ui.place(\"layout\", layout)."]],
    ["keymap", "keymap", "Keyboard Shortcuts", { read: true, act: true, place: false, fork: false, extend: true }, ["Keys are data: pm.ui.bind(keys, command). Not a panel to place."]],
    ["commands", "commands", "Commands (menu bar, palette, keys)", { read: true, act: true, place: false, fork: false, extend: true }, ["Commands on the person's view and transport answer ran:false (pm.ui.present on an explicit ask). Add new ones with commands.register in an extension."]],
    ["menus", "menus", "Menu bar and context menus", { read: true, act: true, place: false, fork: false, extend: true }, ["The shipped menus are native: add items with menuBar.contribute / menus.contribute; run any item through pm.ui.act(\"commands\", id)."]],
    ["toolbar", "toolbar", "Window toolbar", { read: true, act: false, place: false, fork: true, extend: true }, ["Fork toolbar to edit its declaration; read pm.ui.tree() for current items and change routes. Extensions can also contribute and modify buttons."]],
    ["statusBar", "statusBar", "Status bar", { read: true, act: false, place: false, fork: true, extend: true }, ["Fork status-bar to edit its source, or use statusBar.contribute / statusBar.modify in an extension."]],
    ["themes", "themes", "Themes and looks", { read: true, act: false, place: false, fork: false, extend: true }, ["A look is an extension: themes.register + themes.activate (reversible on disable); timeline.chrome for timeline geometry."]],
    ["settings", "settings", "Settings", { read: true, act: true, place: false, fork: false, extend: false }, ["Reserved for Powermove: read it as data; the keymap is its writable part (pm.ui.bind). Other settings are the person's to change."]],
    ["extensions", "extensions", "Extensions", { read: true, act: true, place: false, fork: true, extend: true }, ["Place extension panels by their ids. Customize the Store screen through the store fork or screen.store mounts."]],
  ];
  const uiCommands = (call) => (call("list_commands", {}).commands ?? []);
  // Writes or edits staged files. Everything that can be done is; what cannot
  // is one error saying where, so only that is sent again.
  const extensionFiles = (op, entries) => {
    const wrong = [], done = [];
    for (const [path, args] of entries) {
      const r = control(`extensions.files.${op}`, { path, ...args });
      done.push(path);
      for (const f of r.failed ?? []) wrong.push(`${path}, ${f}`);
      for (const p of r.problems ?? []) wrong.push(`${path} does not parse, ${p}`);
    }
    if (wrong.length) fail(`${wrong.join("\n")}\nEverything else was written and stays: mend only this with pm.extensions.edit.`);
    return done;
  };
  // What publishing did, about the extensions it published: the app's other
  // diagnostics are not this run's to carry.
  const publishedBriefly = (r, changes) => {
    const plain = (s) => String(s ?? "").toLowerCase().replace(/[^a-z0-9]+/g, " ").trim();
    const ids = changes.filter((c) => c.action !== "removed").map((c) => c.id);
    const rows = (r.health ?? []).filter((row) => ids.includes(row.id));
    const live = rows.find((row) => row.nativeDiagnostics)?.nativeDiagnostics;
    const health = {};
    for (const row of rows) {
      const states = Object.values(row.health ?? {}).filter((h) => h && typeof h === "object");
      const bad = states.filter((h) => h.state !== "ok");
      health[row.id] = row.enabled === false ? "off" : bad.length ? bad.map((h) => h.error ?? h.message ?? h.state).join("; ") : "ok";
    }
    const errors = (live?.errors ?? []).filter((e) => ids.some((id) => ` ${plain(e.source)} ${plain(e.message)} `.includes(` ${plain(id)} `))).map((e) => e.message);
    return {
      changeSetId: r.changeSetId ?? null,
      published: changes.map((c) => `${c.id} ${c.action}`),
      health,
      // Each new effect drawn over a reference clip: whether it changed the
      // picture, or left it black or broken.
      ...(r.probes ? { probes: r.probes } : {}),
      ...(errors.length ? { errors: [...new Set(errors)].slice(0, 5) } : {}),
    };
  };
  const uiNorm = (k) => String(k).toLowerCase().replace(/\s+/g, "");

  const stateCall = (args) => JSON.parse(raw("script.state", JSON.stringify(args)));
  const skillsCall = (args) => JSON.parse(raw("script.skills", JSON.stringify(args)));
  const skillsApi = Object.freeze({
    list: () => skillsCall({ op: "list" }),
    read: (name, o = {}) => Array.isArray(name)
      ? skillsCall({ op: "read", names: [...name], page: o.page ?? 1 }).text
      : skillsCall({ op: "read", name, ...(name === "all" ? { page: o.page ?? 1 } : {}) }).text,
    learn: (name, preference) => void skillsCall({ op: "learn", name, preference }),
  });
  const stateApi = Object.freeze({
    get: (key) => {
      const r = stateCall({ op: "get", key });
      if (r.warning) console.warn(r.warning);
      return r.found ? r.value : undefined;
    },
    // Never throws (w242): a value it cannot keep comes back with a warning,
    // logged too, and the script's edits stay.
    set: (key, value) => {
      let r;
      try { r = stateCall({ op: "set", key, value: value === undefined ? null : value }); } catch (e) { r = { ok: false, warning: `pm.state.set: ${String(e?.message ?? e).replace(/^.*?Error: /, "")}` }; }
      if (r?.warning) console.warn(r.warning);
      return r;
    },
    remove: (key) => void stateCall({ op: "remove", key }),
    keys: () => stateCall({ op: "keys" }).keys ?? [],
    clear: () => void stateCall({ op: "clear" }),
  });
  // The last oversized returned value, backed by host `script.result`.
  const resultCall = (args) => JSON.parse(raw("script.result", JSON.stringify(args)));
  const resultApi = Object.freeze({
    last: () => resultCall({ op: "last" }).value ?? undefined,
    get: (id) => {
      if (!Number.isInteger(id) || id === 0) fail(`pm.result.get(id): id is a resultId from 1, or -1 for the last, got ${JSON.stringify(id)}.`);
      return resultCall({ op: "get", id }).value ?? undefined;
    },
    ids: () => resultCall({ op: "ids" }).ids ?? [],
    page: (n) => {
      if (n !== undefined && !(Number.isInteger(n) && n >= 1)) fail(`pm.result.page(n): n is a page number from 1, got ${JSON.stringify(n)}.`);
      return resultCall({ op: "page", page: n ?? 1 });
    },
  });

  // Session-local tracking (best-effort through pm.state when room allows)
  // for duck base gains and music beds placed via pm.audio.bed.
  // The reframe reads of this script, written to pm.state once at the end
  // of the call that made them (each write is a host call).
  const REFRAME = { memo: null, dirty: false };
  const safeStateGet = (k) => {
    try { return stateApi.get(k); } catch { return undefined; }
  };
  const safeStateSet = (k, v) => {
    try { stateApi.set(k, v); } catch { /* ignore if user filled pm.state */ }
  };

  // Run-time argument checks: TypeScript's types end at `as any` and at ids
  // read from text, so every id and MediaSource a pm function takes is
  // checked before its tool call. A wrong shape names the function, the
  // parameter, what it expects and what it got (shape only, never values).
  const shape = (v, deep = true) => {
    if (v === null) return "null";
    if (Array.isArray(v)) return deep ? `[${v.slice(0, 3).map((x) => shape(x, false)).join(", ")}${v.length > 3 ? ", …" : ""}]` : "array";
    if (typeof v !== "object") return typeof v;
    if (!deep) return "object";
    const keys = Object.keys(v);
    return keys.length ? `{ ${keys.slice(0, 6).map((k) => `${k}: ${shape(v[k], false)}`).join(", ")}${keys.length > 6 ? ", …" : ""} }` : "{}";
  };
  const isId = (v) => typeof v === "string" && v.length > 0;
  const isObj = (v) => v !== null && typeof v === "object" && !Array.isArray(v);
  // `leading` is line height as a multiple of the size (1.15 by default), not
  // pixels: 282 at size 231 made a line 282 sizes tall, a raster so large the
  // renderer shrank the whole layer to fit its texture limit and drew it soft.
  const leadingCheck = (style) => {
    const l = style?.leading;
    if (l === undefined) return;
    if (typeof l === "number" && Number.isFinite(l) && l > 0 && l <= 10) return;
    const size = typeof style.size === "number" && style.size > 0 ? style.size : null;
    const hint = typeof l === "number" && l > 10 && size ? ` For ${l}px lines at size ${size}, pass leading: ${+(l / size).toFixed(3)}.` : "";
    throw new Error(`leading is the line height as a multiple of the text size (1.15 by default), above 0 and at most 10; got ${l}.${hint}`);
  };
  // The objects pm hands out, recognised by their own fields.
  const isLayerObj = (v) => isObj(v) && isId(v.id) && typeof v.type === "string" && "start" in v;
  const isMediaObj = (v) => isObj(v) && isId(v.id) && "kind" in v && "usedBy" in v;
  const isCompObj = (v) => isObj(v) && isId(v.id) && typeof v.open === "boolean" && "fps" in v;
  const EXPECT = {
    layer: "LayerId (a string from pm.layers.list())",
    media: "MediaId (a string from pm.media.list())",
    composition: "CompositionId (a string from pm.compositions.list())",
    source: "{ asset: MediaId }, { clip: LayerId } or { path: \"/absolute/file\" }",
  };
  const badArg = (where, kind, v) => fail(`${where}: expected ${EXPECT[kind]}, got ${shape(v)}.`);
  const asLayer = (where, v) => (isId(v) ? v : isLayerObj(v) ? v.id : badArg(where, "layer", v));
  const asMedia = (where, v) =>
    isId(v) ? v : isMediaObj(v) ? v.id : isObj(v) && isId(v.asset) && !("clip" in v) ? v.asset : badArg(where, "media", v);
  const asComposition = (where, v) => (isId(v) ? v : isCompObj(v) ? v.id : badArg(where, "composition", v));
  // `lookup(id)` says whether a bare id is a media asset, a layer, or both.
  const asSource = (where, v, lookup) => {
    if (isObj(v)) {
      // A clip or a media asset pm handed out is itself, by its id: never
      // its own asset or path fields read as the { asset } / { path } forms.
      if (isLayerObj(v)) return { clip: v.id };
      if (isMediaObj(v)) return { asset: v.id };
      const a = "asset" in v, c = "clip" in v;
      if (a && !c && isId(v.asset)) return { asset: v.asset };
      // A file by absolute path, read without importing it.
      if (!a && !c && typeof v.path === "string" && v.path.startsWith("/")) return { path: v.path };
      if (c && !a && isId(v.clip)) return { clip: v.clip };
    } else if (isId(v)) {
      const { media: m, layer: l } = lookup(v);
      if (m && !l) return { asset: v };
      if (l && !m) return { clip: v };
      fail(`${where}: "${v}" is ${m ? "both a media asset and a layer" : "neither a media asset nor a layer in this composition"}; pass { asset: id } or { clip: id }.`);
    }
    return badArg(where, "source", v);
  };

  // Helpers one composition's handle lends reels.make for another (not API).
  const INTERNAL = "__internal";
  const deepFreeze = (o) => {
    for (const v of Object.values(o)) if (v && typeof v === "object") deepFreeze(v);
    return Object.freeze(o);
  };

  // Builds a lexically scoped `pm` handle bound to `compId` (null = open comp).
  // No mutable global scope: safe under concurrent `Promise.all`.
  // Internal: blurred fills follow their pieces, in a handle's composition.
  const SYNC_FILLS = Symbol("syncFills");
  const makePm = (compId) => {
    const scoped = (tool, args) =>
      compId !== null
        && REG.compositionTools.includes(tool)
        && (args ?? {}).compositionId === undefined
        && !(tool === "export_video" && (args ?? {}).jobId !== undefined)
        ? { ...(args ?? {}), compositionId: compId }
        : args ?? {};
    const call = (tool, args) => {
      if (!PURE.has(tool)) read.clear();
      const memo = tool === "probe_media" ? probed : CACHED.has(tool) ? read : null;
      if (!memo) return checkDropped(tool, JSON.parse(raw(tool, JSON.stringify(scoped(tool, args)))));
      const asked = JSON.stringify(scoped(tool, args));
      const key = `${tool} ${asked}`;
      if (!memo.has(key)) memo.set(key, raw(tool, asked));
      return checkDropped(tool, JSON.parse(memo.get(key)));
    };
    const run = (tool, args) => new Promise((resolve) => resolve(call(tool, args)));
    const parallel = (tool, args) =>
      new Promise((resolve, reject) => {
        if (!PURE.has(tool)) read.clear();
        const id = begin(tool, JSON.stringify(scoped(tool, args)));
        waiting.set(id, {
          resolve: (r) => {
            try { resolve(checkDropped(tool, r)); } catch (e) { reject(e); }
          },
          reject,
        });
      });
    // A line on the script's progress channel while it runs (w238: reels.make
    // ran 3 minutes silent): the agent's client shows it as the call's
    // progress. Hosts without one ignore it.
    // An export's progress as a line, each 5% (or each update with no total).
    const exportProgress = (r, said, set) => {
      const p = r.progress;
      if (!p || typeof p.frames !== "number") return;
      const pct = p.totalFrames ? Math.floor((100 * p.frames) / p.totalFrames) : null;
      const step = pct === null ? p.frames : Math.floor(pct / 5);
      if (step === said) return;
      set(step);
      progress(`Export: ${pct === null ? `${p.frames} frames` : `${pct}% (${p.frames}/${p.totalFrames} frames${typeof p.secondsRemaining === "number" ? `, about ${p.secondsRemaining} s left` : ""})`}`, p.frames, p.totalFrames);
    };
    const progress = (message, done, total) => {
      try { raw("script.progress", JSON.stringify({ message: String(message), ...(typeof done === "number" ? { done } : {}), ...(typeof total === "number" ? { total } : {}) })); } catch { /* no progress channel here */ }
    };
    const settled = async (tool, args) => {
      for (;;) {
        const r = await parallel(tool, args);
        if (r.status !== "transcribing" && r.status !== "running") return r;
      }
    };
    const edit = async (commands, label) => call("apply_commands", label ? { commands, label } : { commands });
    const one = async (command) => {
      const result = await edit([command]);
      const first = (result.results ?? [])[0];
      return first?.data ?? {};
    };
    const video = (args) => {
      const r = call("edit_video", args);
      return r.clip ?? r;
    };
    // A cut put back is cut again: ranges too short to take there are held,
    // like any the gate holds, so the caller puts the first cut back.
    const cutAgain = (args) => {
      try { return video({ operation: "cut", ...args }); } catch (error) {
        const why = String(error?.message ?? error);
        if (!/nothing was cut/i.test(why)) throw error;
        return { cut: [], cutIds: [], held: [{ range: args.ranges[0], note: why.slice(why.search(/nothing was cut/i)) }] };
      }
    };
    const waitFor = (tool, args) => {
      for (;;) {
        const r = call(tool, args);
        if (r.status !== "transcribing" && r.status !== "running") return r;
        if (r.jobId && tool === "generate_captions") args = { jobId: r.jobId };
      }
    };
    const commentThreads = () => {
      const when = (ms) => new Date(typeof ms === "number" ? ms : 0).toISOString();
      return (call("get_project_state", { indexOnly: true, layerLimit: 1, comments: true }).commentThreads ?? []).map((t) => ({
        ...t,
        layer: t.layer ? { ...t.layer, name: t.layer.name ?? "" } : null,
        createdAt: when(t.createdAt), updatedAt: when(t.updatedAt), resolvedBy: t.resolvedBy ?? null,
        drawing: t.drawing === true,
        files: (t.files ?? []).map((f) => ({ name: f.name ?? "", type: f.type ?? "", path: f.path ?? null, note: f.note ?? null, ...(f.messageId ? { messageId: f.messageId } : {}) })),
        messages: (t.messages ?? []).map((m) => ({ id: m.id, author: m.author === "agent" ? "agent" : "user", name: m.name ?? "", text: m.text ?? "", at: when(m.at) })),
      }));
    };
    const commentThread = (id) => commentThreads().find((t) => t.id === id) ?? fail(`No comment ${JSON.stringify(id)}. pm.comments.list({ status: "all" }) lists them.`);
    // A composition's layers: this handle's, or `comp`'s when given.
    const strips = (comp) => {
      const out = [];
      let offset = 0;
      for (;;) {
        const page = call("get_timeline", { offset, limit: 500, ...(comp ? { compositionId: comp } : {}) });
        out.push(...page.strips);
        if (page.nextOffset == null) return out;
        offset = page.nextOffset;
      }
    };
    const layers = async (filter) => strips().map(layer).filter((l) => matches(l, filter));
    const local = (layerId, keys) => {
      const from = strips().find((x) => x.id === layerId)?.from ?? 0;
      return keys.map((k) => ({ ...k, time: k.time - from }));
    };
    const compositions = () => {
      const s = JSON.parse(raw("get_project_state", JSON.stringify({ indexOnly: true, layerLimit: 1 })));
      return (s.compositions ?? []).map((c) => ({ id: c.id, name: c.name ?? "", width: c.width ?? c.w, height: c.height ?? c.h, fps: c.fps, duration: c.duration ?? c.dur, open: c.open === true }));
    };
    const currentCompId = () => compId ?? compositions().find((c) => c.open)?.id ?? "";
    const media = () => {
      const out = [];
      let offset = 0;
      for (;;) {
        const page = call("list_media", { offset, limit: 200 });
        out.push(...page.assets.map((a) => ({
          id: a.id ?? a.assetId, name: a.name ?? "", kind: a.kind ?? "", duration: a.duration ?? a.dur ?? null, status: a.status ?? (a.missing ? "missing" : "ok"),
          path: a.sourcePath ?? null, usedBy: (a.references ?? a.layers ?? []).map((r) => (typeof r === "string" ? r : r.layerId)),
        })));
        if (page.nextOffset == null) return out;
        offset = page.nextOffset;
      }
    };
    // The scale (percent) at which a clip's picture fills a W×H frame, as
    // reframe sets it: the base a punch-in is measured from.
    const pictureSize = (content, W, H) => {
      const num = (x, d) => (typeof x === "number" ? x : typeof x?.v === "number" ? x.v : d);
      let [vw, vh] = [num(content.w, W), num(content.h, H)];
      if ((content.fit?.v ?? content.fit) === "contain" && content.asset) {
        const v = (call("probe_media", { assetId: content.asset }).video ?? [])[0];
        if (v?.width && v?.height) {
          const [sw, sh] = Math.abs(v.rotation ?? 0) % 180 === 90 ? [v.height, v.width] : [v.width, v.height];
          const k = Math.min(vw / sw, vh / sh);
          [vw, vh] = [sw * k, sh * k];
        }
      }
      return [vw, vh];
    };
    const fillScale = (content, W, H) => {
      const [vw, vh] = pictureSize(content, W, H);
      return Number((100 * Math.max(W / vw, H / vh)).toFixed(2));
    };
    // Caption presets' band (stored style over these): size, leading, lines,
    // placement and offset decide where a cue's block sits.
    const CAPTION_BASE = { size: 54, leading: 1.2, placement: "bottom", offsetY: 0, safeMargin: 8, maxLines: 2, stroke: 3, box: false, boxPadding: 14 };
    const CAPTION_PRESETS = {
      boxed: { size: 48, box: true }, whisper: { size: 38, leading: 1.3, maxLines: 1, safeMargin: 7 },
      spotlight: { size: 64, leading: 1.1, placement: "middle", offsetY: 220 },
      pop: { size: 82, leading: 1.05, placement: "middle", offsetY: 160, stroke: 7 }, paper: { size: 46, leading: 1.25, boxPadding: 16 },
    };
    const captionBand = (style, H) => {
      const st = { ...CAPTION_BASE, ...(CAPTION_PRESETS[style.preset] ?? {}), ...style };
      // A highlighted word grows by highlightScale (pop: 116%), so the band
      // the words can reach does too (w227: pop captions touched an inset).
      const grow = st.highlight ? Math.max(1, (st.highlightScale ?? 100) / 100) : 1;
      const h = st.size * st.leading * st.maxLines * grow + 2 * st.stroke + (st.box ? 2 * st.boxPadding : 0);
      const safe = (H * st.safeMargin) / 100;
      const y0 = (st.placement === "top" ? safe : st.placement === "middle" ? H / 2 - h / 2 : H - safe - h) + st.offsetY;
      return { y0, y1: y0 + h, style: st };
    };
    // A word's width in em in a bold display face (w232: "RELATIONSHIPS."
    // in pop at 145.78 px with the highlight ran off both edges): per-letter
    // advances, a little wide so a fit is never optimistic.
    const EM_UPPER = { A: 0.72, B: 0.68, C: 0.7, D: 0.74, E: 0.6, F: 0.58, G: 0.74, H: 0.74, I: 0.3, J: 0.55, K: 0.7, L: 0.56, M: 0.88, N: 0.74, O: 0.78, P: 0.65, Q: 0.78, R: 0.68, S: 0.64, T: 0.62, U: 0.73, V: 0.7, W: 0.98, X: 0.7, Y: 0.68, Z: 0.62 };
    const EM_LOWER = { a: 0.6, b: 0.63, c: 0.56, d: 0.63, e: 0.6, f: 0.38, g: 0.63, h: 0.62, i: 0.28, j: 0.28, k: 0.6, l: 0.28, m: 0.92, n: 0.62, o: 0.62, p: 0.63, q: 0.63, r: 0.42, s: 0.54, t: 0.4, u: 0.62, v: 0.58, w: 0.84, x: 0.58, y: 0.58, z: 0.52 };
    const cased = (text, st) => (st.textCase === "upper" ? text.toUpperCase() : st.textCase === "lower" ? text.toLowerCase() : text);
    const wordEm = (text, st) => {
      let em = 0;
      for (const ch of cased(String(text), st)) em += EM_UPPER[ch] ?? EM_LOWER[ch] ?? (/[0-9]/.test(ch) ? 0.64 : /[.,:;'’!|]/.test(ch) ? 0.3 : /[-–]/.test(ch) ? 0.42 : ch === " " ? 0.27 : 0.6);
      const weight = st.weight ?? 600;
      return em * (weight >= 800 ? 1 : weight >= 600 ? 0.96 : 0.92) + ((st.tracking ?? 0) / 1000) * Math.max(0, [...String(text)].length - 1);
    };
    // A captions layer's style as stored, plain values (a stored key may
    // be { v }), over the preset and the base.
    const captionStyleOf = (d) => {
      const raw = d.content?.style ?? {};
      const flat = Object.fromEntries(Object.entries(raw).map(([k, x]) => [k, isObj(x) && "v" in x ? x.v : x]));
      return { ...CAPTION_BASE, weight: 600, ...(CAPTION_PRESETS[flat.preset] ?? {}), ...flat };
    };
    // The widest size every cue fits at: each word, the highlighted one grown
    // by highlightScale, inside the column (maxWidth of the frame, never past
    // its 6% side margins), and the cue's words in maxLines lines.
    const captionFit = (st, cues, W, width) => {
      const col = Math.min(width ?? (W * (st.maxWidth ?? 80)) / 100, W * 0.88);
      const grow = st.highlight ? Math.max(1, (st.highlightScale ?? 100) / 100) : 1;
      const stroke = 2 * (st.stroke ?? 0) + (st.box ? 2 * (st.boxPadding ?? 0) : 0);
      const fits = (size, text) => {
        const ws = String(text).trim().split(/\s+/).filter(Boolean);
        if (!ws.length) return true;
        const px = ws.map((w) => wordEm(w, st) * size);
        const space = 0.27 * size;
        // Any word may be the highlighted one: the widest grows.
        const big = Math.max(...px) * (grow - 1);
        if (Math.max(...px) * grow + stroke > col) return false;
        // A one-line band (placed between a face and an inset) holds the
        // cue's words on one line; else wrapping is the renderer's.
        if ((st.maxLines ?? 2) > 1) return true;
        let lines = 1, run = 0;
        for (const x of px) {
          const add = run ? run + space + x : x;
          if (run && add + big + stroke > col) { lines++; run = x; } else run = add;
        }
        return lines <= Math.max(1, st.maxLines ?? 2);
      };
      let worst = null, size = st.size;
      for (const c of cues) {
        if (fits(size, c.text)) continue;
        let [lo, hi] = [8, size];
        for (let k = 0; k < 18; k++) { const m = (lo + hi) / 2; if (fits(m, c.text)) lo = m; else hi = m; }
        if (lo < size) { size = lo; worst = c; }
      }
      const longest = cues.flatMap((c) => String(c.text).trim().split(/\s+/)).reduce((m, w) => (wordEm(w, st) > wordEm(m, st) ? w : m), "");
      const widest = (text) => String(text).trim().split(/\s+/).reduce((m, w) => (wordEm(w, st) > wordEm(m, st) ? w : m), "");
      return { fits: size >= st.size - 1e-6, size: Math.floor(size * 100) / 100, column: Math.round(col), worst: worst ? widest(worst.text) : null, longest };
    };
    const fitCaptions = async (layer, width) => {
      const comp = openComp();
      if (!comp?.width) return null;
      const [d] = await getLayers([layer]);
      const st = captionStyleOf(d);
      const cues = await pm.captions.cues(layer);
      const f = captionFit(st, cues, comp.width, width);
      if (f.fits) return { size: st.size, column: f.column, shrunk: false };
      await one({ type: "edit_captions", target: layer, op: "style", style: { size: f.size } });
      return { size: f.size, was: st.size, column: f.column, shrunk: true, word: f.worst, note: `"${cased(f.worst, st)}" didn't fit the ${f.column} px column at ${st.size} px with the highlight: the captions came down to ${f.size} px.` };
    };
    // Picture-in-picture insets the clips show, in composition pixels: each
    // asset's frames over the source its pieces play, mapped through each
    // piece's framing (centred, scaled).
    const insetsOver = async (clips, o = {}) => {
      const comp = openComp();
      if (!comp?.width) return { insets: [], faces: [] };
      const all = strips();
      const pieces = clips.map((id) => all.find((x) => x.id === id)).filter((x) => x?.assetId && x.type === "video");
      const out = [], faces = [];
      for (const asset of [...new Set(pieces.map((x) => x.assetId))]) {
        const mine = pieces.filter((x) => x.assetId === asset);
        const ins = mine.map((x) => x.sourceIn).filter((v) => typeof v === "number");
        const outs = mine.map((x) => x.sourceOut).filter((v) => typeof v === "number");
        // whole: the media's whole length, one read kept for every later
        // call (a baked-in inset sits where it sits all through).
        const span = !o.whole && ins.length && outs.length ? { start: Math.min(...ins), end: Math.max(...outs) } : {};
        let found, faceFound;
        try {
          const r = call("sample_media_frames", { assetId: asset, ...span, count: 8, insets: true });
          [found, faceFound] = [r.insets ?? [], r.faces ?? []];
        } catch {
          continue;
        }
        if (!found.length && !faceFound.length) continue;
        for (const d of await getLayers(mine.map((x) => x.id))) {
          const v = (path, dflt) => { const q = d.properties.find((x) => x.path === path)?.value; return typeof q === "number" ? q : dflt; };
          const [px, py, sx, sy] = [v("position.x", comp.width / 2), v("position.y", comp.height / 2), v("scale.x", 100) / 100, v("scale.y", 100) / 100];
          let vw, vh;
          try { [vw, vh] = pictureSize(d.content ?? {}, comp.width, comp.height); } catch { continue; }
          const place = (r) => ({ x0: px + (r.x0 - 0.5) * vw * sx, y0: py + (r.y0 - 0.5) * vh * sy, x1: px + (r.x1 - 0.5) * vw * sx, y1: py + (r.y1 - 0.5) * vh * sy });
          for (const r of found) out.push(place(r));
          for (const r of faceFound) faces.push(place(r));
        }
      }
      // One rectangle per inset (or face): the union of where the pieces put it.
      const mergeAll = (list) => {
        const merged = [];
        for (const r of list) {
          const m = merged.find((k) => r.x0 < k.x1 && k.x0 < r.x1 && r.y0 < k.y1 && k.y0 < r.y1);
          if (m) Object.assign(m, { x0: Math.min(m.x0, r.x0), y0: Math.min(m.y0, r.y0), x1: Math.max(m.x1, r.x1), y1: Math.max(m.y1, r.y1) });
          else merged.push({ ...r });
        }
        // Inside the frame (a punched-in face runs past it).
        return merged.map((r) => ({ x0: Math.round(Math.max(0, r.x0)), y0: Math.round(Math.max(0, r.y0)), x1: Math.round(Math.min(comp.width, r.x1)), y1: Math.round(Math.min(comp.height, r.y1)) }))
          .filter((r) => r.x1 > r.x0 && r.y1 > r.y0);
      };
      return { insets: mergeAll(out), faces: mergeAll(faces) };
    };
    // Faces and insets under each video piece of the edit, in composition
    // pixels (w238: one union over a reel's whole media span put a guest's
    // face everywhere, so its captions went above it for the whole reel).
    // Each piece's own frames are sampled once and kept by media range in
    // pm.state, so a re-flow after an adjust reads them without sampling.
    const FACE_CACHE = "__piece_faces";
    const faceCache = () => { const v = safeStateGet(FACE_CACHE); return Array.isArray(v) ? v : []; };
    const pieceOf = (cache, x) => {
      const a = x.sourceIn, b = typeof x.sourceOut === "number" ? x.sourceOut : x.sourceIn + x.duration * (x.speed ?? 1);
      return cache.find((c) => c.asset === x.assetId && Math.min(b, c.src[1]) - Math.max(a, c.src[0]) >= 0.6 * (b - a) - 1e-3);
    };
    const videoPieces = () => strips().filter((x) => x.type === "video" && x.assetId && x.visible !== false && typeof x.sourceIn === "number").sort((a, b) => a.from - b.from);
    const pieceFaces = async (o = {}) => {
      const comp = openComp();
      if (!comp?.width) return [];
      const pieces = videoPieces();
      const cache = faceCache();
      if (o.cachedOnly && pieces.some((x) => !pieceOf(cache, x))) return null;
      let grew = false;
      const r3 = (v) => Number(v.toFixed(3));
      const rect = (q) => ({ x0: r3(q.x0), y0: r3(q.y0), x1: r3(q.x1), y1: r3(q.y1) });
      // One frame each (a piece is one framing), read off the script's
      // thread four at a time (w238: 38 reads of 3 frames one after another
      // took 31 s of a reel set; the face finder runs about 0.4 s a frame).
      // count: frames read per piece (w245: one frame missed a face that
      // moved, and a caption moved onto the mouth); a piece read with fewer
      // is read again.
      const count = Math.max(1, Math.min(4, o.count ?? 1));
      const todo = pieces.filter((x) => (pieceOf(cache, x)?.n ?? 1) < count || !pieceOf(cache, x));
      for (let k = 0; k < todo.length; k += 6) {
        await Promise.all(todo.slice(k, k + 6).map(async (x) => {
          const a = x.sourceIn, b = typeof x.sourceOut === "number" ? x.sourceOut : x.sourceIn + x.duration * (x.speed ?? 1);
          const r = await parallel("sample_media_frames", { assetId: x.assetId, start: a, end: b, count, insets: true })
            .catch(() => (count > 1 ? parallel("sample_media_frames", { assetId: x.assetId, start: a, end: b, count: 1, insets: true }).catch(() => null) : null));
          const old = pieceOf(cache, x);
          if (old) cache.splice(cache.indexOf(old), 1);
          cache.push({ asset: x.assetId, src: [r3(a), r3(b)], n: count, faces: (r?.faces ?? []).map(rect), insets: (r?.insets ?? []).map(rect) });
          grew = true;
        }));
      }
      if (grew) safeStateSet(FACE_CACHE, cache.slice(-120));
      const details = new Map((pieces.length ? await getLayers(pieces.map((x) => x.id)) : []).map((d) => [d.id, d]));
      const texts = new Map();
      if (o.text !== false) {
        const key = currentCompId();
        for (let k = 0; k < pieces.length; k += 6) {
          await Promise.all(pieces.slice(k, k + 6).map(async (x) => {
            const d = details.get(x.id);
            if (!d) return;
            try { texts.set(x.id, await pieceText(x, d, comp.width, comp.height, o.cachedOnly === true, key)); } catch { /* no picture read: faces and insets only */ }
          }));
        }
        flushReframe();
      }
      return pieces.map((x) => {
        const hit = pieceOf(cache, x), d = details.get(x.id);
        if (!hit || !d) return { id: x.id, from: x.from, end: x.end, faces: [], insets: texts.get(x.id) ?? [] };
        const v = (path, dflt) => { const q = d.properties.find((p) => p.path === path)?.value; return typeof q === "number" ? q : dflt; };
        const [px, py, sx, sy] = [v("position.x", comp.width / 2), v("position.y", comp.height / 2), v("scale.x", 100) / 100, v("scale.y", 100) / 100];
        let vw, vh;
        try { [vw, vh] = pictureSize(d.content ?? {}, comp.width, comp.height); } catch { return { id: x.id, from: x.from, end: x.end, faces: [], insets: [] }; }
        const place = (q) => ({ x0: Math.round(Math.max(0, px + (q.x0 - 0.5) * vw * sx)), y0: Math.round(Math.max(0, py + (q.y0 - 0.5) * vh * sy)),
          x1: Math.round(Math.min(comp.width, px + (q.x1 - 0.5) * vw * sx)), y1: Math.round(Math.min(comp.height, py + (q.y1 - 0.5) * vh * sy)) });
        const ok = (q) => q.x1 > q.x0 && q.y1 > q.y0;
        // Text drawn into the footage that plays in frame (subtitles, a
        // banner, a tag, w252) is kept clear of like an inset.
        const insets = [...hit.insets.map(place).filter(ok), ...(texts.get(x.id) ?? [])];
        const within = (f, q) => f.x0 >= q.x0 - 8 && f.x1 <= q.x1 + 8 && f.y0 >= q.y0 - 8 && f.y1 <= q.y1 + 8;
        return { id: x.id, from: x.from, end: x.end, faces: hit.faces.map(place).filter(ok).filter((f) => !insets.some((q) => within(f, q))), insets };
      });
    };
    // The band a captions style draws (composition pixels), shifted by dy.
    const bandRect = (st, W, H, dy = 0) => {
      const b = captionBand(st, H);
      const colW = (W * (b.style.maxWidth ?? 80)) / 100, cx = W / 2 + (b.style.offsetX ?? 0);
      return { x0: cx - colW / 2, x1: cx + colW / 2, y0: b.y0 + dy, y1: b.y1 + dy };
    };
    // Where captions may sit: clear of what a vertical platform draws over
    // its top 12% and bottom 20%.
    const safeZone = (W, H) => (H > W ? [H * 0.12, H * 0.8] : [H * 0.05, H * 0.95]);
    // Brow to mouth. In a close-up the face fills the frame, so captions
    // may cross the chin, never this.
    const faceCore = (q) => ({ ...q, y1: Math.round(q.y0 + 0.82 * (q.y1 - q.y0)) });
    // A face or inset is in a band when they overlap or come within `m` of
    // the height (1% to count as in it); a band moved clear keeps 3%.
    const bandHits = (r, list, H, m = 0.03) => list.some((q) => q.x0 < r.x1 && r.x0 < q.x1 && q.y0 - H * m < r.y1 && r.y0 < q.y1 + H * m);
    // Per cue, not per layer (w238): the captions keep their band, and only
    // a cue that plays while a face or inset is in that band moves, to the
    // nearest band clear of it inside the safe zone (hold keyframes on the
    // layer's position.y, so the set keeps one band). Returns the moves.
    const placeCuesByFace = async (layer, set = {}) => {
      const comp = openComp();
      if (!comp?.height) return { moved: [], over: [] };
      const [W, H] = [comp.width, comp.height];
      const d = await getLayers(layer);
      const st = captionStyleOf(d);
      const cues = await pm.captions.cues(layer);
      const pf = set.lock ? [] : await pieceFaces();
      const [lo, hi] = safeZone(W, H);
      const prop = d.properties.find((p) => p.path === "position.y");
      const base = typeof set.baseY === "number" ? set.baseY : (prop?.keyframes?.length ? prop.keyframes[0].value : prop?.value) ?? H / 2;
      const moved = [], over = [];
      // Locked (pm.captions.place lock: true): one position for every cue.
      for (const c of set.lock ? [] : cues) {
        const mid = (c.start + c.end) / 2;
        const piece = pf.find((p) => p.from <= mid + 1e-3 && p.end > mid - 1e-3);
        // In a mostly clear lower band (set.lowerOnly, w247) only a face
        // moves a cue; a cue in the lower half moves within it when it can
        // (never over the head unless the whole lower half is taken).
        const keep = piece ? (set.lowerOnly ? piece.faces : [...piece.insets, ...piece.faces]) : [];
        // Only a face or inset the band runs into, not one it sits just under.
        // A band the agent asked for moves a cue only off a true overlap.
        if (!keep.length || !bandHits(bandRect(st, W, H), keep, H, set.asked ? 0 : 0.01)) continue;
        // Never onto a face (w245: a cue moved onto the speaker's mouth): the
        // faces of every piece playing within half a second of it count too.
        const faces = pf.filter((p) => p.from < c.end + 0.5 && p.end > c.start - 0.5).flatMap((p) => p.faces);
        let clearAt = [];
        for (let k = 1; k <= 80; k++) {
          for (const s of [1, -1]) {
            const r = bandRect(st, W, H, s * k * H * 0.01);
            if (r.y0 >= lo - 1 && r.y1 <= hi + 1 && !bandHits(r, [...keep, ...faces], H, set.asked ? 0 : 0.03)) clearAt.push(Math.round(s * k * H * 0.01));
          }
        }
        const low = (dy) => { const r = bandRect(st, W, H, dy); return (r.y0 + r.y1) / 2 >= (lo + hi) / 2; };
        if (low(0) && clearAt.some(low)) clearAt = clearAt.filter(low);
        if (!clearAt.length) over.push({ cue: c.id, at: Number(c.start.toFixed(3)), text: c.text });
        else moved.push({ cue: c.id, start: c.start, end: c.end, by: clearAt[0], clearAt: new Set(clearAt), text: c.text });
      }
      // One other band for every cue that moves where one clears them all
      // (the nearest such), so moved cues don't hop between heights.
      const shared = moved.length > 1 ? [...moved[0].clearAt].sort((x, y) => Math.abs(x) - Math.abs(y)).find((dy) => moved.every((m) => m.clearAt.has(dy))) : undefined;
      if (shared !== undefined) for (const m of moved) m.by = shared;
      // A moved cue glides to its band and back, never jumps (w242: hold
      // keys snapped captions between the band and the chest): an eased
      // move of CUE_GLIDE in the quiet before the cue when there is room,
      // else across its first moment, and back the same way after it.
      const CUE_GLIDE = 0.24;
      const sorted = [...cues].sort((a, b) => a.start - b.start);
      const keys = [];
      let y = base;
      const glide = (from, to, value) => {
        if (Math.abs(value - y) < 0.5) return;
        const t0 = Math.max(0, from), t1 = Math.max(t0 + 0.06, to);
        if (!keys.length && t0 > 1e-4) keys.push({ time: 0, value: base });
        if (keys.length && keys[keys.length - 1].time > t0 - 1e-4) keys[keys.length - 1].ease = "easeInOut";
        else keys.push({ time: Number(t0.toFixed(4)), value: y, ease: "easeInOut" });
        keys.push({ time: Number(t1.toFixed(4)), value });
        y = value;
      };
      // The moves in time order, next to each other merged when at one band.
      const runs = [];
      for (const m of moved.sort((a, b) => a.start - b.start)) {
        const last = runs[runs.length - 1];
        if (last && last.by === m.by && m.start - last.end < CUE_GLIDE * 2) last.end = m.end;
        else runs.push({ start: m.start, end: m.end, by: m.by });
      }
      for (const r of runs) {
        const before = sorted.filter((c) => c.end <= r.start + 1e-3).pop();
        const after = sorted.find((c) => c.start >= r.end - 1e-3);
        const roomIn = r.start - (before?.end ?? 0), roomOut = (after?.start ?? r.end + CUE_GLIDE) - r.end;
        glide(roomIn >= CUE_GLIDE * 0.5 ? r.start - Math.min(CUE_GLIDE, roomIn) : r.start - 0.04, roomIn >= CUE_GLIDE * 0.5 ? r.start : r.start + CUE_GLIDE * 0.6, base + r.by);
        glide(roomOut >= CUE_GLIDE * 0.5 ? r.end : r.end - CUE_GLIDE * 0.6, roomOut >= CUE_GLIDE * 0.5 ? r.end + Math.min(CUE_GLIDE, roomOut) : r.end + 0.04, base);
      }
      const keyed = (prop?.keyframes?.length ?? 0) > 0;
      if (keys.length) await pm.keyframes.set(layer, "position.y", keys);
      else if (keyed || Math.abs((prop?.value ?? base) - base) > 0.5) {
        if (keyed) await pm.keyframes.set(layer, "position.y", []);
        await pm.properties.set(layer, "position.y", base, { mode: "static" });
      }
      return { moved: moved.map((m) => ({ cue: m.cue, at: Number(m.start.toFixed(3)), by: m.by, text: m.text })), over, baseY: base };
    };
    // The band (an offset from where the style puts it) for a set of
    // captions layers, each { st, cues, pf, W, H }: "lower" (w238, w242:
    // one steady band below the face, clear of insets: the lower band under
    // the fewest seconds of faces and insets, nearest the style's own
    // place), "upper" (the same above the middle), or { y } (the band's top,
    // pixels or a fraction of the height).
    // The largest clear stretch of the safe zone for a set of captions
    // layers (w245), each { st, pf, W, H }: every face and inset across
    // each layer's pieces that the caption column crosses is kept off by
    // CLEAR_MARGIN of the height. Where one stretch fits the band in every
    // layer, all share it; else each layer takes its own largest. The band
    // sits in the stretch's lower part (a third of the spare room above
    // it). Null when a layer has no stretch the band fits in.
    const CLEAR_MARGIN = 0.025;
    const clearBands = (facts, W, H, lo, hi, askedTop = null) => {
      const freeOf = (f) => {
        const r = bandRect(f.st, W, H), m = H * CLEAR_MARGIN;
        const obs = f.pf.flatMap((q) => [...q.faces, ...q.insets]).filter((q) => q.x0 < r.x1 && r.x0 < q.x1).map((q) => [q.y0 - m, q.y1 + m]).sort((a, b) => a[0] - b[0]);
        const free = [];
        let y = lo;
        for (const [a, b] of obs) { if (a > y) free.push([y, Math.min(a, hi)]); y = Math.max(y, b); if (y >= hi) break; }
        if (y < hi) free.push([y, hi]);
        return free.filter(([a, b]) => b - a > 1);
      };
      const heightOf = (f) => { const r = bandRect(f.st, W, H); return r.y1 - r.y0; };
      const frees = facts.map(freeOf);
      if (!facts.some((f) => f.pf.some((q) => q.faces.length || q.insets.length))) return null;
      const placeIn = (f, [a, b]) => {
        const h = heightOf(f), y0 = askedTop === null ? a + (b - a - h) / 3 : Math.min(Math.max(askedTop, a), b - h);
        return { dy: Math.round(y0 - bandRect(f.st, W, H).y0), clearance: Math.round(Math.min(y0 - a, b - y0 - h)) };
      };
      // One stretch every layer shares.
      let common = frees[0];
      for (const fr of frees.slice(1)) common = common.flatMap(([a, b]) => fr.map(([c, d]) => [Math.max(a, c), Math.min(b, d)]).filter(([x, y]) => y > x));
      const need = Math.max(...facts.map(heightOf));
      // The largest stretch, or with a band asked, the one nearest it.
      const away = ([a, b], h) => (askedTop === null ? -(b - a) : askedTop < a ? a - askedTop : askedTop > b - h ? askedTop - (b - h) : 0);
      const shared = common.filter(([a, b]) => b - a >= need).sort((x, y) => away(x, need) - away(y, need))[0];
      const dy = [], clearance = [];
      if (shared) {
        for (const [k, f] of facts.entries()) { const pl = placeIn(f, shared); dy[k] = pl.dy; clearance[k] = pl.clearance + Math.round(H * CLEAR_MARGIN); }
        return { shared: true, dy, clearance };
      }
      for (const [k, f] of facts.entries()) {
        const own = frees[k].filter(([a, b]) => b - a >= heightOf(f)).sort((x, y) => away(x, heightOf(f)) - away(y, heightOf(f)))[0];
        if (!own) return null;
        const pl = placeIn(f, own);
        dy[k] = pl.dy; clearance[k] = pl.clearance + Math.round(H * CLEAR_MARGIN);
      }
      return { shared: false, dy, clearance };
    };
    const chooseBand = (facts, pref = "lower") => {
      const { W, H } = facts[0];
      const [lo, hi] = safeZone(W, H);
      if (isObj(pref) && typeof pref.y === "number") {
        const top = pref.y <= 1 ? pref.y * H : pref.y;
        return { dy: Math.round(top - bandRect(facts[0].st, W, H).y0), covered: null };
      }
      const covered = (dy) => facts.reduce((n, f) => n + f.cues.reduce((m, c) => {
        const mid = (c.start + c.end) / 2;
        const piece = f.pf.find((q) => q.from <= mid + 1e-3 && q.end > mid - 1e-3);
        const keep = piece ? [...piece.insets, ...piece.faces] : [];
        return m + (keep.length && bandHits(bandRect(f.st, f.W, f.H, dy), keep, f.H, 0.01) ? c.end - c.start : 0);
      }, 0), 0);
      const cands = [];
      for (let k = -80; k <= 80; k++) {
        const dy = Math.round(k * H * 0.01);
        const r = bandRect(facts[0].st, W, H, dy);
        const mid = (r.y0 + r.y1) / 2;
        if (r.y0 < lo - 1 || r.y1 > hi + 1 || (pref === "upper" ? mid >= H / 2 : mid < H / 2)) continue;
        cands.push({ dy, covered: Number(covered(dy).toFixed(2)) });
      }
      return cands.sort((x, y) => (Math.round(x.covered / 0.25) - Math.round(y.covered / 0.25)) || (Math.abs(x.dy) - Math.abs(y.dy)) || (pref === "upper" ? x.dy - y.dy : y.dy - x.dy))[0] ?? { dy: 0, covered: null };
    };
    // The lower band clear of faces and insets for most of the captions
    // (w247: no stretch of the safe zone cleared every face and inset of a
    // walking speaker, so cues hopped to the top band whenever a face came
    // into the lower one; both models' reel 3 had captions over the head):
    // the band in the lower half of the safe zone under the fewest seconds of
    // faces, then of insets, nearest the style's own place, kept for the
    // whole set (else per layer) when it is clear for at least
    // LOWER_MOSTLY_CLEAR of the cue time. Null when no lower band is.
    const LOWER_MOSTLY_CLEAR = 0.6;
    const mostlyClearLower = (facts, W, H, lo, hi) => {
      const seconds = (f, dy, kind) => f.cues.reduce((m, c) => {
        const mid = (c.start + c.end) / 2;
        const piece = f.pf.find((q) => q.from <= mid + 1e-3 && q.end > mid - 1e-3);
        const keep = piece ? (kind === "faces" ? piece.faces : [...piece.faces, ...piece.insets]) : [];
        return m + (keep.length && bandHits(bandRect(f.st, W, H, dy), keep, H, 0.01) ? c.end - c.start : 0);
      }, 0);
      const total = (f) => f.cues.reduce((m, c) => m + c.end - c.start, 0);
      const lower = (f) => {
        const out = [];
        for (let k = -80; k <= 80; k++) {
          const dy = Math.round(k * H * 0.01);
          const r = bandRect(f.st, W, H, dy);
          if (r.y0 < lo - 1 || r.y1 > hi + 1 || (r.y0 + r.y1) / 2 < (lo + hi) / 2) continue;
          out.push(dy);
        }
        return out;
      };
      const score = (dy, fs) => fs.map((f) => ({ faces: seconds(f, dy, "faces"), all: seconds(f, dy, "all"), of: total(f) }));
      const ok = (sc) => sc.every((x) => x.of <= 0 || 1 - x.all / x.of >= LOWER_MOSTLY_CLEAR);
      const rank = (a, b) => (a.sc.reduce((n, x) => n + x.faces, 0) - b.sc.reduce((n, x) => n + x.faces, 0)) || (a.sc.reduce((n, x) => n + x.all, 0) - b.sc.reduce((n, x) => n + x.all, 0)) || (Math.abs(a.dy) - Math.abs(b.dy));
      // One band for the set, when one is mostly clear in every layer;
      // else each layer's own (null for a layer with none).
      const set = lower(facts[0]).map((dy) => ({ dy, sc: score(dy, facts) })).filter((x) => ok(x.sc)).sort(rank)[0];
      if (set) return { shared: true, dy: facts.map(() => set.dy), clearFor: set.sc.map((x) => (x.of > 0 ? Number((1 - x.all / x.of).toFixed(2)) : 1)) };
      const dy = [], clearFor = [];
      for (const f of facts) {
        const own = lower(f).map((d) => ({ dy: d, sc: score(d, [f]) })).filter((x) => ok(x.sc)).sort(rank)[0];
        dy.push(own ? own.dy : null);
        clearFor.push(own ? (own.sc[0].of > 0 ? Number((1 - own.sc[0].all / own.sc[0].of).toFixed(2)) : 1) : null);
      }
      return dy.some((x) => x !== null) ? { shared: false, dy, clearFor } : null;
    };
    // Where each layer's captions go (w247: the largest clear stretch was
    // above the head in reel 3, and both models' captions went there): a
    // clear band in the safe zone's lower half; else the lower band clear
    // for most of the captions (a cue meeting a face moves within the
    // lower half); else the clear band, wherever it is; else `fallback`.
    // With the lower band asked for (lowerOnly, w260: an asked "lower"
    // locked the captions on the forehead because the clear stretch was above
    // the head), never the clear band above the middle.
    const bandPlan = (facts, W, H, lo, hi, clear, lowerMost, fallback, lowerOnly = false) => facts.map((f, k) => {
      const lowerHalf = (dy) => { const r = bandRect(f.st, W, H, dy); return (r.y0 + r.y1) / 2 >= (lo + hi) / 2; };
      if (clear && lowerHalf(clear.dy[k])) return { mode: "clear", dy: clear.dy[k] };
      if (lowerMost && lowerMost.dy[k] !== null) return { mode: "lower", dy: lowerMost.dy[k], clearFor: lowerMost.clearFor[k] };
      if (clear && !lowerOnly) return { mode: "clear", dy: clear.dy[k] };
      return { mode: "fallback", dy: fallback };
    });
    // The captions fitted into the largest clear stretch of the safe zone's
    // lower half when their band is too tall for it (w260: two lines at
    // 77 px needed 206 px under a face that left 178): on one line, or a
    // size down to FIT_FLOOR of the style's, the largest that fits. Under a
    // close-up's chin that leaves tiny captions or none, so there they
    // cross the chin (`chin`). Null when nothing fits. { patch, y0 } with
    // y0 the band's top.
    const FIT_FLOOR = 0.6;
    const fitLower = (f, W, H, lo, hi) => {
      const under = fitUnder(f, W, H, lo, hi, CLEAR_MARGIN);
      if (under && (under.patch.size ?? f.st.size) >= 0.85 * f.st.size) return under;
      const over = fitUnder({ ...f, pf: f.pf.map((q) => ({ ...q, faces: q.faces.map(faceCore) })) }, W, H, lo, hi, CLEAR_MARGIN / 2);
      return over && (over.patch.size ?? f.st.size) > (under?.patch.size ?? 0) ? { ...over, chin: true } : under;
    };
    const fitUnder = (f, W, H, lo, hi, margin) => {
      const r0 = bandRect(f.st, W, H), m = H * margin;
      const obs = f.pf.flatMap((q) => [...q.faces, ...q.insets]).filter((q) => q.x0 < r0.x1 && r0.x0 < q.x1).map((q) => [q.y0 - m, q.y1 + m]).sort((a, b) => a[0] - b[0]);
      const free = [];
      let y = lo;
      for (const [a, b] of obs) { if (a > y) free.push([y, Math.min(a, hi)]); y = Math.max(y, b); if (y >= hi) break; }
      if (y < hi) free.push([y, hi]);
      const stretch = free.filter(([a, b]) => b > a && (a + b) / 2 >= (lo + hi) / 2).sort((x, y2) => (y2[1] - y2[0]) - (x[1] - x[0]))[0];
      if (!stretch) return null;
      const st = f.st, room = stretch[1] - stretch[0];
      const grow = st.highlight ? Math.max(1, (st.highlightScale ?? 100) / 100) : 1;
      const extra = 2 * (st.stroke ?? 0) + (st.box ? 2 * (st.boxPadding ?? 0) : 0);
      const ways = [];
      for (const lines of [...new Set([Math.max(1, st.maxLines ?? 2), 1])]) {
        const byHeight = (room - extra) / ((st.leading ?? 1.2) * lines * grow);
        const byWidth = captionFit({ ...st, maxLines: lines }, f.cues, W).size;
        const size = Math.floor(Math.min(st.size, byHeight, byWidth) * 100) / 100;
        if (size >= st.size * FIT_FLOOR) ways.push({ lines, size });
      }
      const way = ways.sort((a, b) => b.size - a.size || b.lines - a.lines)[0];
      if (!way) return null;
      const patch = { ...(way.lines !== (st.maxLines ?? 2) ? { maxLines: way.lines } : {}), ...(way.size < st.size - 1e-6 ? { size: way.size } : {}) };
      const h = (() => { const r = bandRect({ ...st, ...patch }, W, H); return r.y1 - r.y0; })();
      return { patch, y0: stretch[0] + Math.max(0, room - h) / 3, stretch };
    };
    // A captions layer's placement asked for (band, lock), kept per layer
    // so a restyle or a re-flow keeps it.
    const placeKey = (layer) => `__captions_place:${layer}`;
    const placementOf = (layer) => { const v = safeStateGet(placeKey(layer)); return isObj(v) ? v : null; };
    // pm.captions.place: one steady band for the whole layer; with lock,
    // every cue stays in it (word highlighting and all, it is the same
    // captions layer); else only a cue over a face or inset glides off it.
    const placeBand = async (layer, o = {}) => {
      const comp = openComp() ?? fail("No composition is open.");
      const [W, H] = [comp.width, comp.height];
      const d = await getLayers(layer);
      if (d?.type !== "captions") fail(`pm.captions.place: ${layer} is not a captions layer.`);
      const band = o.band ?? "lower";
      if (!(band === "lower" || band === "upper" || (isObj(band) && typeof band.y === "number"))) fail(`pm.captions.place(layer, { band }): band is "lower", "upper" or { y } (the band's top in pixels, or a fraction of the height), got ${JSON.stringify(band)}.`);
      const st = captionStyleOf(d);
      const facts = [{ st, cues: await pm.captions.cues(layer), pf: await pieceFaces({ count: REEL_FACE_FRAMES }), W, H }];
      // In the clear stretch between the faces and insets (w245: with lock,
      // the least-covered band sat 13 s over a face); a band asked for ({ y })
      // goes there when clear, else to the nearest clear place.
      const [lo, hi] = safeZone(W, H);
      const askedTop = isObj(band) ? (band.y <= 1 ? band.y * H : band.y) : null;
      const clear = band === "upper" ? null : clearBands(facts, W, H, lo, hi, askedTop);
      // The lower band first (w247): a clear one, else the one clear for
      // most of the captions; an upper clear band only when neither is.
      const lowerMost = band === "lower" ? mostlyClearLower(facts, W, H, lo, hi) : null;
      // A band asked for ({ y }) is the agent's choice: it stays where asked
      // unless it really overlaps a face or inset (w258: one asked 3 px
      // under the face box was moved above the head for the clearance
      // margin). Only a true overlap moves it, and the answer says so.
      const asked = askedTop === null ? null : (() => {
        const dy = Math.round(askedTop - bandRect(st, W, H).y0);
        const r = bandRect(st, W, H, dy);
        const over = facts[0].pf.flatMap((q) => [...q.faces, ...q.insets]).filter((q) => bandHits(r, [q], H, 0));
        return { dy, over };
      })();
      const pl = asked && !asked.over.length ? { mode: "asked", dy: asked.dy }
        : band === "lower" ? bandPlan(facts, W, H, lo, hi, clear, lowerMost, null, true)[0] : clear ? { mode: "clear", dy: clear.dy[0] } : { mode: "fallback", dy: null };
      // A lower band too tall for the room under the faces: the captions
      // made to fit it rather than left on a mouth or moved over the head.
      const fit = band === "lower" && pl.mode === "fallback" ? fitLower(facts[0], W, H, lo, hi) : null;
      if (fit) {
        await one({ type: "edit_captions", target: layer, op: "style", style: fit.patch });
        Object.assign(st, fit.patch);
        Object.assign(pl, { mode: "fit", dy: Math.round(fit.y0 - bandRect(st, W, H).y0) });
      }
      const best = pl.mode === "clear" || pl.mode === "asked" || pl.mode === "fit" ? { dy: pl.dy, covered: 0 } : pl.mode === "lower" ? { dy: pl.dy, covered: null } : chooseBand(facts, band);
      const offsetY = Math.round((st.offsetY ?? 0) + best.dy);
      if (offsetY !== (st.offsetY ?? 0)) await one({ type: "edit_captions", target: layer, op: "style", style: { offsetY } });
      const set = { baseY: H / 2, lock: o.lock === true || fit !== null, band, ...(pl.mode === "asked" ? { asked: true } : {}), ...(pl.mode === "lower" && o.lock !== true ? { lowerOnly: true } : {}) };
      safeStateSet(placeKey(layer), set);
      const placed = await placeCuesByFace(layer, set);
      const r = bandRect({ ...st, offsetY }, W, H);
      const protection = o.protect === false ? null : await protectCaptions(layer).catch(() => null);
      return { layer, ...(protection ? { protection } : {}), band: [Math.round(r.y0), Math.round(r.y1)], placed: `one band at ${Math.round(r.y0)}–${Math.round(r.y1)} px (${Math.round((100 * r.y0) / H)}–${Math.round((100 * r.y1) / H)}% of the height)${set.lock ? ", locked: every cue stays there" : ""}`,
        locked: set.lock, ...(best.covered !== null ? { covered: best.covered } : {}), ...(pl.mode === "lower" ? { lowerBand: { clearFor: pl.clearFor, note: "No band in the lower half clears every face and inset: the lower band clear of them for most of the captions, where a cue meeting a face moves within the safe zone's lower half." } } : {}), ...(pl.mode === "asked" ? { asked: "kept where asked: it overlaps no face or inset" } : {}), ...(pl.mode === "fit" ? { fitted: { ...fit.patch, note: `The lower band at ${Math.round(captionBand(captionStyleOf(d), H).y1 - captionBand(captionStyleOf(d), H).y0)} px didn't fit the ${Math.round(fit.stretch[1] - fit.stretch[0])} px clear under the faces: the captions fit it${fit.chin ? " over the chin, under the mouth" : ""}${fit.patch.maxLines === 1 ? " on one line" : ""}${fit.patch.size ? ` at ${fit.patch.size} px` : ""}.` } } : {}), ...(pl.mode === "clear" ? { clear: true, clearance: clear.clearance[0], ...(askedTop !== null && Math.abs(r.y0 - askedTop) > 1 ? { askedMoved: `the band asked at ${Math.round(askedTop)}–${Math.round(askedTop + (r.y1 - r.y0))} px overlaps ${asked?.over.map((q) => `${Math.round(q.x0)},${Math.round(q.y0)}–${Math.round(q.x1)},${Math.round(q.y1)}`).join("; ") || "a face or inset"}: it sits at ${Math.round(r.y0)} px, the nearest clear place` } : {}) } : {}), movedCues: placed.moved, ...(placed.over.length ? { over: placed.over } : {}) };
    };
    // Contrast protection (w260: cinematic captions were faint
    // over a grey jacket). The picture under the band is read per video
    // piece; the words get a soft shadow where they would not read on it,
    // a dark plate where even a shadow would not do, and nothing where they
    // read already. A shadow or plate the agent set is never touched.
    const protectKey = (layer) => `__caption_protect:${layer}`;
    const srgbLum = (hex) => {
      const m = /^#?([0-9a-f]{6})/i.exec(String(hex ?? ""));
      if (!m) return 1;
      const n = parseInt(m[1], 16);
      const lin = (c) => { c /= 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; };
      return 0.2126 * lin(n >> 16) + 0.7152 * lin((n >> 8) & 255) + 0.0722 * lin(n & 255);
    };
    const hexAlpha = (hex) => (/^#[0-9a-f]{8}$/i.test(String(hex ?? "")) ? parseInt(String(hex).slice(7), 16) / 255 : 1);
    // What a style needs over a background ({ hi, spread }: the relative
    // luminance's 90th percentile and spread under the band): the contrast
    // the words get (WCAG), the contrast they need (thin words more, large
    // bold ones less), and the shadow or plate that gets them there. A dark
    // outline counts as part protection; a boxed style is its own background.
    const protectionFor = (st, bg, H) => {
      if (st.box && (st.boxOpacity ?? 72) >= 50) return null;
      const lt = srgbLum(st.fill ?? "#FFFFFF");
      // Dark words over a dark picture want a light plate; not made here.
      if (lt < 0.4) return null;
      const weight = st.weight ?? 600;
      const needed = weight <= 350 ? 6 : st.size >= 0.045 * H && weight >= 600 ? 3 : 4.5;
      const outline = (st.stroke ?? 0) >= 0.045 * st.size && hexAlpha(st.strokeColor) >= 0.6 ? 1.6 : 1;
      const contrast = ((lt + 0.05) / (bg.hi + 0.05)) * outline;
      const busy = outline === 1 && bg.spread > 0.2;
      const r2 = (v) => Number(v.toFixed(1));
      if (contrast >= needed && !busy) return { contrast: r2(contrast), needed };
      // A soft shadow darkens the picture right around each letter to about
      // half its brightness.
      const shadowed = ((lt + 0.05) / (bg.hi * 0.45 + 0.05)) * outline;
      if (shadowed >= needed) return { shadow: Math.round(Math.max(4, 0.22 * st.size)), contrast: r2(contrast), needed, reaches: r2(shadowed) };
      const a = Math.min(0.75, Math.max(0.35, 1 - ((lt + 0.05) / (needed * outline) - 0.05) / Math.max(1e-3, bg.hi)));
      const plate = Math.round(a * 20) * 5;
      return { backplate: plate, contrast: r2(contrast), needed, reaches: r2(((lt + 0.05) / (bg.hi * (1 - plate / 100) + 0.05)) * outline) };
    };
    const protectCaptions = async (layer) => {
      const comp = openComp();
      if (!comp?.width) return null;
      const [W, H] = [comp.width, comp.height];
      const d = await getLayers(layer);
      if (d?.type !== "captions") return null;
      const raw = d.content?.style ?? {};
      const plain = (k) => { const x = raw[k]; return isObj(x) && "v" in x ? x.v : x; };
      const mine = safeStateGet(protectKey(layer));
      const auto = isObj(mine) ? mine : { shadow: 0, backplate: 0 };
      // A restyle to a preset clears them (0); a value other than the one
      // set here is the agent's.
      const own = ["shadow", "backplate"].filter((k) => (plain(k) ?? 0) > 0 && plain(k) !== (auto[k] ?? 0));
      if (own.length) return { kept: `the style's own ${own.join(" and ")}` };
      const st = captionStyleOf(d);
      const all = strips();
      const cap = all.find((x) => x.id === layer);
      const pieces = videoPieces().filter((x) => !cap || (x.from < cap.end - 1e-3 && x.end > cap.from + 1e-3)).slice(0, 24);
      if (!pieces.length) return null;
      const b = captionBand(st, H);
      const colW = (W * (st.maxWidth ?? 80)) / 100, cx = W / 2 + (st.offsetX ?? 0);
      const band = { x0: cx - colW / 2, x1: cx + colW / 2, y0: b.y0, y1: b.y1 };
      const details = new Map((await getLayers(pieces.map((x) => x.id))).map((q) => [q.id, q]));
      const reads = [];
      for (let k = 0; k < pieces.length; k += 6) {
        reads.push(...(await Promise.all(pieces.slice(k, k + 6).map(async (x) => {
          const q = details.get(x.id);
          if (!q) return null;
          const v = (path, dflt) => { const p = q.properties.find((y) => y.path === path)?.value; return typeof p === "number" ? p : dflt; };
          const [px, py, sx, sy] = [v("position.x", W / 2), v("position.y", H / 2), v("scale.x", 100) / 100, v("scale.y", 100) / 100];
          let vw, vh;
          try { [vw, vh] = pictureSize(q.content ?? {}, W, H); } catch { return null; }
          const fx = (X) => (X - px) / (vw * sx) + 0.5, fy = (Y) => (Y - py) / (vh * sy) + 0.5;
          const region = [fx(band.x0), fy(band.y0), fx(band.x1), fy(band.y1)].map((t) => Math.min(1, Math.max(0, t)));
          const span = [Math.max(x.from, cap?.from ?? x.from), Math.min(x.end, cap?.end ?? x.end)];
          // The band under no picture: the composition's black.
          if (!(region[2] > region[0] && region[3] > region[1])) return { x, span, bg: { hi: 0, spread: 0 } };
          const a = x.sourceIn, e = typeof x.sourceOut === "number" ? x.sourceOut : x.sourceIn + x.duration * (x.speed ?? 1);
          const r = await parallel("sample_media_frames", { assetId: x.assetId, start: a, end: e, count: 3, luma: [region] }).catch(() => null);
          const frames = (r?.frames ?? []).map((f) => f.regions?.[0]).filter(Boolean);
          if (!frames.length) return null;
          // The piece's lightest frame under the band.
          return { x, span, bg: frames.sort((m, n) => n.hi - m.hi)[0] };
        }))));
      }
      const judged = reads.filter(Boolean).filter((r) => r.span[1] - r.span[0] >= 0.5).map((r) => ({ ...r, need: protectionFor(st, r.bg, H) }));
      if (!judged.length) return null;
      const rank = (n) => (n?.backplate ? 2 + n.backplate / 100 : n?.shadow ? 1 + n.shadow / 1000 : 0);
      const worst = judged.sort((m, n) => rank(n.need) - rank(m.need) || (m.need?.contrast ?? 99) - (n.need?.contrast ?? 99))[0];
      const want = { shadow: worst.need?.shadow ?? 0, backplate: worst.need?.backplate ?? 0 };
      if (want.shadow !== (plain("shadow") ?? 0) || want.backplate !== (plain("backplate") ?? 0)) {
        await one({ type: "edit_captions", target: layer, op: "style", style: want });
        safeStateSet(protectKey(layer), want);
      }
      const at = `${worst.span[0].toFixed(1)}–${worst.span[1].toFixed(1)} s`;
      const n = worst.need;
      if (!n) return null;
      return want.backplate ? { backplate: want.backplate, note: `The words read ${n.contrast}:1 over the light picture at ${at} (they need ${n.needed}:1): a ${want.backplate}% dark plate behind them brings it to about ${n.reaches}:1.` }
        : want.shadow ? { shadow: want.shadow, note: `The words read ${n.contrast}:1 over the picture at ${at} (they need ${n.needed}:1): a soft ${want.shadow} px shadow brings it to about ${n.reaches}:1.` }
        : { readable: `${n.contrast}:1 at the lightest (${at}), ${n.needed}:1 needed: no shadow or plate added.` };
    };
    // Places a captions layer's band clear of the faces and insets in the
    // footage, inside the frame's safe zone (w232: captions sat on the chin
    // or far above the face, and reels.make only noted it): below the face
    // box first, then one line between the face and an inset, a column
    // beside the inset, or above the face (when lower down they'd be tiny); of
    // those that clear everything, the one whose words fit at the largest
    // size. When none clears the faces, it clears the insets alone and says so.
    const captionsClearOf = async (layer, clips) => {
      const comp = openComp();
      const { insets, faces: allFaces } = await insetsOver(clips);
      if (!comp?.height) return { insets, faces: allFaces };
      if (!insets.length && !allFaces.length) {
        // Nothing to keep clear of: where the style puts it, said (w234:
        // reel 1 came back with no `placed`).
        try {
          const st = captionStyleOf(await getLayers(layer));
          const H = comp.height, b = captionBand(st, H);
          const [lo, hi] = safeZone(comp.width, H);
          // …inside the platform's safe zone all the same.
          const by = b.y1 > hi ? hi - b.y1 : b.y0 < lo ? lo - b.y0 : 0;
          if (Math.abs(by) >= 1) {
            const moved = { offsetY: Math.round((st.offsetY ?? 0) + by) };
            await one({ type: "edit_captions", target: layer, op: "style", style: moved });
            return { insets, faces: allFaces, moved, placed: "inside the safe zone (no face or inset found in the footage)", band: [Math.round(b.y0 + by), Math.round(b.y1 + by)] };
          }
          return { insets, faces: allFaces, placed: "where the style puts it (no face or inset found in the footage)", band: [Math.round(b.y0), Math.round(b.y1)] };
        } catch { return { insets, faces: allFaces, placed: "where the style puts it (no face or inset found in the footage)" }; }
      }
      const [W, H] = [comp.width, comp.height];
      // A face inside an inset (the caller in a picture-in-picture) is kept
      // clear of as the inset; the faces to place by are the frame's own.
      const within = (f, q) => f.x0 >= q.x0 - 8 && f.x1 <= q.x1 + 8 && f.y0 >= q.y0 - 8 && f.y1 <= q.y1 + 8;
      const faces = allFaces.filter((f) => !insets.some((q) => within(f, q)));
      const d = await getLayers(layer);
      const st0 = captionStyleOf(d);
      const cues = await pm.captions.cues(layer);
      const margin = H * 0.03, side = W * 0.06;
      const [lo, hi] = safeZone(W, H);
      const rect = (patch) => {
        const b = captionBand({ ...st0, ...patch }, H);
        const colW = (W * (b.style.maxWidth ?? 80)) / 100, cx = W / 2 + (b.style.offsetX ?? 0);
        return { x0: cx - colW / 2, x1: cx + colW / 2, y0: b.y0, y1: b.y1 };
      };
      // A band placed at an edge lands within a pixel of it (offsetY is whole).
      const hit = (r, list) => list.filter((q) => q.x0 < r.x1 && r.x0 < q.x1 && q.y0 - margin < r.y1 - 1 && r.y0 + 1 < q.y1 + margin);
      const inSafe = (r) => r.y0 >= lo - 1 && r.y1 <= hi + 1;
      const box = (r) => `${Math.round(r.x0)},${Math.round(r.y0)}–${Math.round(r.x1)},${Math.round(r.y1)}`;
      const now = rect({});
      if (inSafe(now) && !hit(now, [...insets, ...faces]).length) return { insets, faces: allFaces, placed: "clear where the style puts it", band: [Math.round(now.y0), Math.round(now.y1)] };
      // offsetY putting the band's top (or bottom) at y, for a patch.
      const topAt = (y, patch) => st0.offsetY + (y - rect(patch).y0);
      const botAt = (y, patch) => st0.offsetY + (y - rect(patch).y1);
      const fTop = faces.length ? Math.min(...faces.map((f) => f.y0)) : null, fBot = faces.length ? Math.max(...faces.map((f) => f.y1)) : null;
      // Slots: the free height below or above the faces (or the insets),
      // each with the full column, or cut short above an inset it would
      // cross, or a column beside that inset. In each, the largest size whose
      // band fits the slot and whose words fit the column (one line or two).
      const grow = st0.highlight ? Math.max(1, (st0.highlightScale ?? 100) / 100) : 1;
      const extra = 2 * (st0.stroke ?? 0) + (st0.box ? 2 * (st0.boxPadding ?? 0) : 0);
      const slots = [];
      if (fBot !== null) slots.push({ where: "below the face", rank: 1, y0: fBot + margin, y1: hi, anchor: "top" });
      if (fTop !== null) slots.push({ where: "above the face", rank: FIT_FLOOR, y0: lo, y1: fTop - margin, anchor: "bottom" });
      if (!faces.length && insets.length) {
        const iTop = Math.min(...insets.map((q) => q.y0)), iBot = Math.max(...insets.map((q) => q.y1));
        slots.push({ where: "above the inset", rank: 1, y0: lo, y1: iTop - margin, anchor: "bottom" }, { where: "below the inset", rank: 0.95, y0: iBot + margin, y1: hi, anchor: "top" });
      }
      const fullCol = { x0: W / 2 + (st0.offsetX ?? 0) - (W * (st0.maxWidth ?? 80)) / 200, x1: W / 2 + (st0.offsetX ?? 0) + (W * (st0.maxWidth ?? 80)) / 200 };
      const options = [];
      const fill = (slots, faces) => { for (const sl of slots) {
        const ways = [];
        const crossing = insets.filter((q) => q.x0 < fullCol.x1 && fullCol.x0 < q.x1 && q.y0 - margin < sl.y1 && sl.y0 < q.y1 + margin);
        if (!crossing.length) ways.push({ col: {}, y0: sl.y0, y1: sl.y1, how: "" });
        else {
          // Cut short at the inset (below the face, above the inset).
          const top = Math.min(...crossing.map((q) => q.y0)) - margin, bot = Math.max(...crossing.map((q) => q.y1)) + margin;
          if (sl.anchor === "top" && top > sl.y0) ways.push({ col: {}, y0: sl.y0, y1: top, how: ", above the inset" });
          if (sl.anchor === "bottom" && bot < sl.y1) ways.push({ col: {}, y0: bot, y1: sl.y1, how: ", below the inset" });
          const xl = Math.min(...crossing.map((q) => q.x0)) - margin, xr = Math.max(...crossing.map((q) => q.x1)) + margin;
          const seg = xl - side >= W - side - xr ? [side, xl] : [xr, W - side];
          if (seg[1] - seg[0] >= W * 0.4) ways.push({ col: { offsetX: Math.round((seg[0] + seg[1]) / 2 - W / 2), maxWidth: Number(((100 * (seg[1] - seg[0])) / W).toFixed(1)) }, y0: sl.y0, y1: sl.y1, how: ", in a column beside the inset" });
        }
        for (const w of ways) {
          for (const lines of [Math.max(1, st0.maxLines ?? 2), 1]) {
            const room = w.y1 - w.y0;
            const byHeight = (room - extra) / ((st0.leading ?? 1.2) * lines * grow);
            const st = { ...st0, ...w.col, maxLines: lines };
            const byWidth = captionFit(st, cues, W).size;
            const size = Math.floor(Math.min(st0.size, byHeight, byWidth) * 100) / 100;
            if (!(size >= 8)) continue;
            let patch = { ...w.col, ...(lines !== (st0.maxLines ?? 2) ? { maxLines: lines } : {}), ...(size < st0.size - 1e-6 ? { size } : {}) };
            patch.offsetY = Math.round(sl.anchor === "top" ? topAt(w.y0, patch) : botAt(w.y1, patch));
            const r = rect(patch);
            if (!inSafe(r) || hit(r, [...insets, ...faces]).length) continue;
            options.push({ patch, size, score: size * sl.rank * (lines === 1 ? 0.97 : 1), where: `${sl.where}${lines === 1 && lines !== (st0.maxLines ?? 2) ? ", on one line" : ""}${w.how}`, r });
          }
        }
      } };
      fill(slots, faces);
      // A close-up leaves tiny captions under the chin: they cross it, under
      // the mouth, rather than sit over the head.
      if (faces.length && !options.some((x) => x.size >= 0.85 * st0.size && !x.where.startsWith("above"))) {
        const cores = faces.map(faceCore);
        fill([{ where: "over the chin, under the mouth", rank: 1, y0: Math.max(...cores.map((f) => f.y1)) + margin, y1: hi, anchor: "top" }], cores);
      }
      if (options.length) {
        const best = options.sort((x, y) => y.score - x.score)[0];
        await one({ type: "edit_captions", target: layer, op: "style", style: best.patch });
        return { insets, faces: allFaces, moved: best.patch, placed: best.where, band: [Math.round(best.r.y0), Math.round(best.r.y1)] };
      }
      const iTop = insets.length ? Math.min(...insets.map((f) => f.y0)) : null, iBot = insets.length ? Math.max(...insets.map((f) => f.y1)) : null;
      // No band clears the faces too: the insets alone.
      const alone = [];
      if (iTop !== null) alone.push({ offsetY: Math.round(botAt(iTop - margin, {})) }, { offsetY: Math.round(topAt(iBot + margin, {})) });
      const clearOfInsets = alone.map((p) => ({ p, r: rect(p) })).filter(({ r }) => inSafe(r) && !hit(r, insets).length)
        .sort((x, y) => Math.abs(x.p.offsetY - st0.offsetY) - Math.abs(y.p.offsetY - st0.offsetY))[0];
      const facesHit = hit(clearOfInsets?.r ?? now, faces);
      const note = `No band clears the face${faces.length === 1 ? "" : "s"} at ${faces.map(box).join("; ")} inside the safe zone${insets.length ? " as well as the inset" : ""}: the captions sit over ${facesHit.length === 1 ? "it" : "them"}. Check the frame (pm.look.frames with { overlay: "captions" }) and set offsetY by hand.`;
      if (!clearOfInsets) return { insets, faces: allFaces, note: insets.length ? `Captions overlap the inset at ${insets.map(box).join("; ")} and no band fits clear of it inside the safe zone: set placement or offsetY by hand.` : note };
      if (clearOfInsets.p.offsetY !== st0.offsetY) await one({ type: "edit_captions", target: layer, op: "style", style: clearOfInsets.p });
      return { insets, faces: allFaces, moved: clearOfInsets.p, band: [Math.round(clearOfInsets.r.y0), Math.round(clearOfInsets.r.y1)], ...(facesHit.length ? { note } : {}) };
    };
    // Colour measurements (luma, white balance, levels, saturation, scopes)
    // at `at` (a time or times) or `count` times across `span`: of the
    // rendered composition (what plays, every grade applied; a clip's own
    // times by default), or with `source: true` / an asset or file, of the
    // source frames before any effect.
    const colorMeasure = async (target, o) => {
      const usage = "pm.color.measure(target, { at | span, count?, region?, source? }): target is \"composition\", a clip, an asset or { path }; at a time or times, or span [start, end] with count (default 5).";
      if (o.span !== undefined && !(Array.isArray(o.span) && o.span.length === 2 && o.span.every((t) => typeof t === "number") && o.span[1] > o.span[0])) fail(`${usage} Got span ${JSON.stringify(o.span)}.`);
      const region = o.region === undefined ? {} : { region: o.region };
      const clip = target !== "composition" && "clip" in target ? strips().find((x) => x.id === target.clip) : null;
      const across = (a, b) => {
        const n = Math.max(1, Math.min(48, o.count ?? 5));
        return Array.from({ length: n }, (_, i) => ms(n === 1 ? (a + b) / 2 : a + ((b - a) * (i + 0.5)) / n));
      };
      const span = o.span ?? (clip ? [clip.from, clip.from + clip.duration] : target === "composition" ? [0, openComp().duration] : null);
      const times = o.at !== undefined ? (Array.isArray(o.at) ? o.at : [o.at]) : span ? across(span[0], span[1]) : null;
      if (times && !times.every((t) => typeof t === "number" && Number.isFinite(t))) fail(`${usage} Got at ${JSON.stringify(o.at)}.`);
      let frames;
      if (target === "composition" || (clip && !o.source)) {
        frames = [];
        for (let i = 0; i < times.length; i += 5) frames.push(...(call("render_frames", { times: times.slice(i, i + 5), measure: region }).measured ?? []));
      } else {
        const r = await parallel("sample_media_frames", { ...source(target), ...(times ? { times } : { count: Math.max(1, Math.min(48, o.count ?? 5)) }), measure: region });
        frames = r.measured ?? [];
      }
      const values = (f) => frames.map(f).filter((v) => typeof v === "number");
      const mean = (f) => { const v = values(f); return v.length ? Math.round((v.reduce((a, b) => a + b, 0) / v.length) * 1000) / 1000 : null; };
      const summary = frames.length > 1 ? { mean: { luma: mean((f) => f.luma?.mean), lumaP50: mean((f) => f.luma?.p50), black: mean((f) => f.levels?.black), white: mean((f) => f.levels?.white), warmth: mean((f) => f.whiteBalance?.warmth), tint: mean((f) => f.whiteBalance?.tint), rOverG: mean((f) => f.whiteBalance?.rOverG), bOverG: mean((f) => f.whiteBalance?.bOverG), saturation: mean((f) => f.saturation?.mean) } } : {};
      return { of: target === "composition" || (clip && !o.source) ? "rendered composition" : "source frames", frames, ...summary };
    };
    // Frames of the open composition at these times (render_frames takes
    // five a call: more go in batches).
    const renderLook = async (times, o = {}) => {
          const out = [];
          for (let i = 0; i < times.length || (i === 0 && !times.length); i += 5) {
            const batch = times.slice(i, i + 5);
            const r = call("render_frames", { times: [...batch], ...(o.width ? { width: o.width } : {}) });
            const at = r.times ?? batch;
            // Times past the end show the last frame, which says so.
            const past = r.pastEnd;
            // An effect that couldn't be drawn is said with each frame.
            const without = r.leftOut?.length ? `; drawn without ${r.leftOut.join("; ")}` : "";
            const label = (t) =>
              (past && t === past.lastFrame
                ? `frame at ${t} s (the last frame: ${past.asked.join(", ")} s ${past.asked.length === 1 ? "is" : "are"} past the ${past.duration} s end)`
                : `frame at ${t} s`) + without;
            out.push(...framesOf(r, (j) => ({ label: label(at[j]), time: at[j] })));
          }
          return out;
    };
    // Tinted preview boxes over the whole composition, on top: the vertical
    // platform's unsafe top 12% and bottom 20% (red), each captions band
    // (yellow) and, for "captions", the faces and insets (blue).
    const previewOverlay = async (kind, times) => {
      // Only what shows at the frames asked for (w238: 121 boxes for three
      // frames took 16 s to add).
      const shows = (span) => !Array.isArray(times) || !times.length || times.some((t) => t >= span[0] - 1e-3 && t < span[1] + 1e-3);
      const comp = openComp() ?? fail("No composition is open to preview.");
      const [W, H, dur] = [comp.width, comp.height, comp.duration];
      const ids = [];
      const legend = [];
      const box = async (name, x0, y0, x1, y1, color, opacity, span = [0, dur]) => {
        const [w, h] = [Math.round(Math.min(W, x1) - Math.max(0, x0)), Math.round(Math.min(H, y1) - Math.max(0, y0))];
        if (w < 1 || h < 1 || !(span[1] - span[0] > 1e-3)) return;
        ids.push(await pm.layers.add("solid", { name: `Preview: ${name}`, start: span[0], duration: span[1] - span[0], index: 0,
          properties: { "c.w": w, "c.h": h, "c.color": color, "position.x": Math.round(Math.max(0, x0)), "position.y": Math.round(Math.max(0, y0)), opacity } }));
      };
      if (H > W) {
        await box("unsafe top", 0, 0, W, 0.12 * H, "#FF3B30", 30);
        await box("unsafe bottom", 0, 0.8 * H, W, H, "#FF3B30", 30);
        legend.push("the platform's unsafe top 12% and bottom 20% in red");
      } else {
        await box("unsafe edge", 0, 0, W, 0.05 * H, "#FF3B30", 30);
        await box("unsafe edge", 0, 0.95 * H, W, H, "#FF3B30", 30);
        legend.push("the outer 5% in red");
      }
      if (kind === "captions") {
        const all = strips();
        const caps = all.filter((x) => x.type === "captions" && x.visible !== false);
        for (const d of caps.length ? await getLayers(caps.map((x) => x.id)) : []) {
          const band = captionBand(captionStyleOf(d), H);
          const colW = (W * (band.style.maxWidth ?? 80)) / 100, cx = W / 2 + (band.style.offsetX ?? 0);
          // A band moved per cue (hold keys on position.y) is drawn where it
          // is at each time.
          const py = d.properties.find((x) => x.path === "position.y");
          const keys = (py?.keyframes ?? []).filter((k) => typeof k.value === "number");
          const spans = keys.length ? keys.map((k, i) => ({ y: k.value, span: [Math.max(0, i ? k.time : 0), i + 1 < keys.length ? keys[i + 1].time : dur] })) : [{ y: typeof py?.value === "number" ? py.value : H / 2, span: [0, dur] }];
          for (const q of spans.filter((q) => shows(q.span))) await box(`captions band of ${d.name}`, cx - colW / 2, band.y0 + q.y - H / 2, cx + colW / 2, band.y1 + q.y - H / 2, "#FFD60A", 35, q.span);
        }
        if (caps.length) legend.push("each captions band in yellow");
        // Each piece's own faces when they were read (reels.make), else
        // the union over the footage.
        const perPiece = await pieceFaces({ cachedOnly: true }).catch(() => null);
        let nf = 0, ni = 0;
        if (perPiece) {
          for (const q of perPiece.filter((q) => shows([q.from, q.end]))) {
            for (const r of q.insets) { ni++; await box("inset", r.x0, r.y0, r.x1, r.y1, "#0A84FF", 35, [q.from, q.end]); }
            for (const r of q.faces) { nf++; await box("face", r.x0, r.y0, r.x1, r.y1, "#0A84FF", 35, [q.from, q.end]); }
          }
        } else {
          const pictures = all.filter((x) => x.type === "video" && x.assetId).map((x) => x.id);
          const { insets, faces } = pictures.length ? await insetsOver(pictures) : { insets: [], faces: [] };
          for (const r of [...insets, ...faces]) await box(insets.includes(r) ? "inset" : "face", r.x0, r.y0, r.x1, r.y1, "#0A84FF", 35);
          [nf, ni] = [faces.length, insets.length];
        }
        if (nf || ni) legend.push(`faces and insets in blue${perPiece ? " (each piece's own)" : ""}`);
      }
      return { ids, legend: `a preview overlay (${legend.join("; ")})` };
    };
    // A picture's framing: the scale that fills the frame and the punch-in
    // past it (110 = 10% in), so a filled 9:16 clip reads 100, not 177.78.
    const openComp = () => {
      const all = compositions();
      return all.find((c) => c.id === (compId ?? all.find((x) => x.open)?.id));
    };
    const framingOf = (s, content, props, comp) => {
      if (s.type !== "video" && s.type !== "image") return undefined;
      comp = typeof comp === "function" ? comp() : comp ?? openComp();
      const sx = props.find((p) => p.path === "scale.x")?.value;
      if (!comp?.width || !comp?.height || typeof sx !== "number") return undefined;
      try {
        const fill = fillScale(content, comp.width, comp.height);
        const out = { fill, punchIn: Number(((100 * sx) / fill).toFixed(1)) };
        // The source's own size and what the picture draws at now (w260:
        // a 720×1280 clip read as "1920×1080 contain": that is the box it
        // was placed in, the composition's size back then).
        let v = null;
        try { v = s.type === "video" && content.asset ? (call("probe_media", { assetId: content.asset }).video ?? [])[0] : null; } catch { /* no probe: fill and punch-in only */ }
        if (v?.width && v?.height) {
          const [sw, sh] = Math.abs(v.rotation ?? 0) % 180 === 90 ? [v.height, v.width] : [v.width, v.height];
          const [vw, vh] = pictureSize(content, comp.width, comp.height);
          const sy = props.find((p) => p.path === "scale.y")?.value ?? sx;
          out.source = { width: sw, height: sh };
          out.drawn = { width: Math.round((vw * sx) / 100), height: Math.round((vh * sy) / 100) };
          const box = [content.w?.v ?? content.w, content.h?.v ?? content.h];
          if (typeof box[0] === "number" && Math.abs(box[0] / box[1] - sw / sh) > 0.01) out.box = `content.w × h (${box[0]}×${box[1]}) is the box the ${sw}×${sh} source is fitted into (${content.fit?.v ?? content.fit ?? "contain"}), not the source's size`;
        }
        return out;
      } catch {
        return undefined;
      }
    };
    const detailOf = (s, item, comp) => {
      const props = [...(item.properties ?? [])];
      let nextOffset = item.nextPropertyOffset;
      while (nextOffset != null) {
        const page = call("get_project_state", { layerId: s.id, propertyOffset: nextOffset, propertyLimit: 200, keyframeLimit: 200 });
        const nextItem = page.layers[0];
        if (!nextItem) break;
        props.push(...(nextItem.properties ?? []));
        nextOffset = nextItem.nextPropertyOffset;
      }
      return {
        ...layer(s),
        // A list, and each property under its own path too.
        properties: ((all) => Object.assign(all, Object.fromEntries(all.map((p) => [p.path, p]))))(props.map((p) => ({ path: p.path, value: p.value, keyframes: (p.keyframes ?? []).map((k) => ({ time: k.compositionTime ?? k.time, value: k.value })), expression: p.expression ?? null, ...(p.error ? { error: p.error } : {}) }))),
        // Each effect's parameters as set now (w259: an agent could change
        // a look but not read what it was): keyed ones say so in `animated`.
        effects: (item.effects ?? []).map((e) => {
          const own = props.filter((p) => p.path.startsWith(`${e.id}.`));
          const animated = own.filter((p) => (p.keyframes ?? []).length || p.expression).map((p) => p.path.slice(e.id.length + 1));
          return { id: e.id, layer: s.id, effect: e.type, label: effectInfo(e.type)?.label ?? e.type, enabled: e.enabled !== false, params: Object.fromEntries(own.map((p) => [p.path.slice(e.id.length + 1), p.value])), ...(animated.length ? { animated } : {}) };
        }),
        content: item.content ?? {},
        ...(isObj(item.transitions) ? { transitions: item.transitions } : {}),
        ...((f) => (f ? { framing: f } : {}))(framingOf(s, item.content ?? {}, props, comp)),
        ...((a) => (a ? { audio: a } : {}))(audioOf(s, item.content ?? {}, props)),
      };
    };
    // A clip's sound level as set (w246: tighten's eased voice steps and
    // speaker evening were invisible): gain (1 = as recorded), in dB, and
    // its keys when it changes over the clip.
    const audioOf = (s, content, props) => {
      if (s.type !== "audio" && !(s.type === "video" && s.embeddedAudio)) return null;
      const key = s.type === "audio" ? "gain" : "audioGain";
      const prop = props.find((p) => p.path === `c.${key}`);
      const raw = content[key];
      const gain = typeof prop?.value === "number" ? prop.value : typeof raw === "number" ? raw : typeof raw?.v === "number" ? raw.v : 1;
      const db = (g) => (g > 0 ? Number((20 * Math.log10(g)).toFixed(1)) : null);
      const keys = (prop?.keyframes ?? []).filter((k) => typeof k.value === "number").map((k) => ({ time: Number(k.time.toFixed(3)), gain: Number(k.value.toFixed(4)), gainDb: db(k.value) }));
      return { gain: Number(gain.toFixed(4)), gainDb: db(gain), ...(keys.length ? { keys } : {}) };
    };
    const getLayers = async (idOrIds) => {
      if (!Array.isArray(idOrIds)) {
        const s = strips().find((x) => x.id === idOrIds) ?? fail(`No layer "${idOrIds}".`);
        const r = call("get_project_state", { layerId: idOrIds, propertyOffset: 0, propertyLimit: 200, keyframeLimit: 200 });
        const item = r.layers[0] ?? fail(`No layer "${idOrIds}".`);
        return detailOf(s, item);
      }
      const wanted = [...idOrIds];
      if (!wanted.length) return [];
      const allStrips = new Map(strips().map((s) => [s.id, s]));
      for (const id of wanted) if (!allStrips.has(id)) fail(`No layer "${id}".`);
      const unique = [...new Set(wanted)];
      const byId = new Map();
      for (let i = 0; i < unique.length; i += 200) {
        const chunk = unique.slice(i, i + 200);
        const r = call("get_project_state", { layerIds: chunk, layerLimit: chunk.length, propertyOffset: 0, propertyLimit: 200, keyframeLimit: 200 });
        for (const item of r.layers ?? []) byId.set(item.id, item);
      }
      let comp;
      const compOnce = () => (comp ??= openComp());
      return wanted.map((id) => {
        const item = byId.get(id) ?? fail(`No layer "${id}".`);
        return detailOf(allStrips.get(id), item, compOnce);
      });
    };
    const handle = (layerId, instance, effect, read) => {
      const h = {
        id: instance,
        layer: layerId,
        effect,
        ...(read ?? {}),
        set: (params, options) => pm.effects.set(h, params, options),
        animate: async (param, keys) => {
          const info = effectInfo(effect);
          if (info && !info.params.some((p) => p.key === param)) {
            fail(`${effect} has no parameter "${param}". Its parameters: ${info.params.map((p) => p.key).join(", ")}.`);
          }
          await one({ type: "replace_keyframes", target: layerId, path: `${instance}.${param}`, keyframes: local(layerId, keys.map((k) => ({ time: k.time, value: k.value, ...(k.ease !== undefined ? { ease: k.ease } : {}) }))) });
        },
        remove: () => pm.effects.remove(h),
      };
      return Object.freeze(h);
    };

    // A video's shots, from the programme read (w251: 8 coarse scene picks
    // with faces null): every shot with what opened and closed it (a cut, a
    // dissolve, a fade), the faces and text on it, and a frame for the eight
    // longest (the rest have frame: null).
    const shotsOf = async (m) => {
      const r = await parallel("sample_media_frames", { assetId: m.id, structure: true });
      const all = r.shots ?? [];
      const longest = new Set([...all.keys()].sort((a, b) => (all[b].end - all[b].start) - (all[a].end - all[a].start)).slice(0, 8));
      const picks = [...longest].sort((a, b) => a - b);
      const mid = (x) => Number(((x.start + x.end) / 2).toFixed(3));
      let frames = [];
      if (picks.length) {
        try {
          const f = call("sample_media_frames", { assetId: m.id, times: picks.map((i) => mid(all[i])), quality: "small" });
          frames = framesOf(f, (k) => ({ label: `${m.name}: shot ${picks[k] + 1} at ${mid(all[picks[k]])} s`, time: mid(all[picks[k]]) }));
        } catch { frames = []; }
      }
      return all.map((x, i) => ({ start: x.start, end: x.end, time: mid(x), frame: frames[picks.indexOf(i)] ?? null, opened: x.opened?.kind ?? null, closed: x.closed?.kind ?? null, motion: x.motion, black: x.black, faces: x.faces, text: x.text, flags: null }));
    };

    const understand = async (ids, o) => {
      const all = media();
      const wanted = ids === undefined ? all : all.filter((m) => (Array.isArray(ids) ? ids : [ids]).includes(m.id));
      const oneAsset = async (m) => {
        const visual = m.kind === "video";
        const audible = m.kind === "video" || m.kind === "audio";
        const pr = audible ? await parallel("probe_media", { assetId: m.id }) : null;
        const sound = (pr?.audio ?? []).length > 0;
        const [heard, said, perceived] = await Promise.all([
          sound ? parallel("media_waveform", { assetId: m.id, image: false }).catch(() => null) : Promise.resolve(null),
          sound && o.transcript !== false
            ? (async () => { try { return await pm.media.transcribe({ asset: m.id }); } catch { return null; } })()
            : Promise.resolve(null),
          sound && o.dialogue ? dialogueRaw(m.id) : Promise.resolve(null),
        ]);
        const word = ([text, start, end, speaker]) => ({ text, start: ms(start), end: ms(end), ...(typeof speaker === "number" ? { speaker } : {}) });
        const v = (pr?.video ?? [])[0];
        const a = (pr?.audio ?? [])[0];
        let shots = [];
        // Shots (frames sampled across the file, seconds of decoding) only
        // when asked for: pm.media.shots, or { shots: true }.
        if (visual && o.shots === true) {
          try { shots = await shotsOf(m); } catch { shots = []; }
        }
        const width = v?.width ?? 0, height = v?.height ?? 0, rotation = v?.rotation ?? 0;
        const [w, h] = Math.abs(rotation) % 180 === 90 ? [height, width] : [width, height];
        const wv = heard ? wave(heard) : null;
        return {
          asset: m.id, name: m.name, kind: m.kind, duration: pr?.duration ?? m.duration ?? 0,
          video: v ? { width: w, height: h, fps: v.fps ?? 0, ...(typeof v.frames === "number" && v.frames > 0 ? { frames: v.frames, picture: [v.pictureStart ?? 0, v.pictureEnd ?? 0] } : {}), orientation: w > h ? "landscape" : w < h ? "portrait" : "square", rotation, codec: v.codec ?? "", alpha: !!v.alpha, color: encoding(v) } : null,
          audio: a ? { channels: a.channels ?? 0, sampleRate: a.sampleRate ?? 0, integratedLufs: wv?.integratedLufs ?? null, loudnessRangeLu: wv?.loudnessRangeLu ?? null, peakDb: wv?.peakDb ?? null, clipping: wv?.clipping ?? false, silences: wv?.silences ?? [] } : null,
          // Compact unless asked in full (w234: a 75 s clip passed the 16 KB
          // a script returns): each segment's words are the transcript's
          // words again, and the read's re-timed words are its words again.
          transcript: said ? { ...said, segments: said.segments.map(({ words: sw, ...g }) => ({ ...g, ...(o.full ? { words: sw } : {}), speaker: null })) } : null,
          dialogue: perceived ? (({ lengthened, voice: _voice, ...d }) => ({ ...d, ...(o.full ? { lengthened } : {}), words: perceived.words.map(word), holes: perceived.holes.map((h) => ({ ...h, words: h.words.map(word) })) }))(perceived) : null,
          shots,
          thumbnails: shots.map((x) => x.frame).filter(Boolean),
        };
      };
      // Bound in-flight assets so large libraries don't flood the worker queue.
      const out = new Array(wanted.length);
      let next = 0;
      const runWorker = async () => {
        while (next < wanted.length) {
          const idx = next++;
          out[idx] = await oneAsset(wanted[idx]);
        }
      };
      await Promise.all(Array.from({ length: Math.min(4, wanted.length) }, runWorker));
      // A read past what a script returns says where the compact reads are.
      for (const u of out) {
        const kb = JSON.stringify(u).length / 1024;
        if (o.full && kb > RETURN_KB * 0.75 && (u.transcript || u.dialogue)) u.note = `This read is ${kb.toFixed(1)} KB, more than a script returns with the rest: return the parts you need, or read the words compactly with pm.media.dialogue(asset, { compact: true }) (words as [i, text, start, end], sentence lines and gaps, paged) or pm.media.words(asset, { dialogue: true, start, end }).`;
      }
      // Compact unless asked in full (w245: a 5-minute interview read 160 KB,
      // ten times what a script returns): the transcript as lines, the
      // dialogue read as its restarts and fillers by word index with counts;
      // its words page with pm.media.dialogue(asset, { compact: true }).
      return o.full ? out : out.map((u) => compactUnderstanding(u, Math.floor(UNDERSTAND_BUDGET / Math.max(1, out.length))));
    };
    const UNDERSTAND_BUDGET = Math.floor(RETURN_BYTES * 0.85);
    const compactUnderstanding = (u, budget) => {
      const r2 = (x) => (typeof x === "number" ? Math.round(x * 100) / 100 : x);
      const t = u.transcript, d = u.dialogue;
      const c = {
        ...u, ...(u.audio ? { audio: { ...u.audio, silences: (u.audio.silences ?? []).slice(0, 12) } } : {}),
        transcript: t ? { language: t.language ?? null, text: t.text ?? (t.segments ?? []).map((g) => g.text).join(" "), segments: (t.segments ?? []).map((g) => [r2(g.start), r2(g.end), String(g.text ?? "").trim()]) } : null,
        dialogue: d ? {
          asset: u.asset, room: d.room ?? null, speakers: d.speakers ?? null, words: (d.words ?? []).length,
          restarts: (d.retakes ?? []).map((r) => ({ kind: r.kind, phrase: r.phrase, deliveries: (r.deliveries ?? []).map((x) => [x.fromWord, x.toWord]), ...(r.confidence ? { confidence: r.confidence } : {}) })),
          fillers: (d.fillers ?? []).map((f) => [f.word ?? null, f.text ?? null, r2(f.start), r2(f.end), f.by ?? null]),
          gaps: (d.gaps ?? []).length, holes: (d.holes ?? []).length,
          more: `The read's ${(d.words ?? []).length} words: pm.media.dialogue("${u.asset}", { compact: true }) (paged, [i, text, start, end]) or pm.media.words("${u.asset}", { dialogue: true, start, end }); everything with understand(…, { full: true }).`,
        } : null,
        compact: "pass { full: true } for the transcript's words and the whole dialogue read",
      };
      const size = () => JSON.stringify(c).length;
      if (c.transcript && size() > budget) {
        delete c.transcript.segments;
        c.transcript.more = "Lines with times: pm.media.transcribe({ asset }) or understand(…, { full: true }).";
      }
      if (c.transcript && size() > budget) {
        const keep = Math.max(200, c.transcript.text.length - (size() - budget));
        c.transcript.text = `${c.transcript.text.slice(0, keep)}…`;
        c.transcript.more = `The text is cut at ${keep} characters; read it whole with pm.media.transcribe({ asset }) or understand(…, { full: true }).`;
      }
      return c;
    };

    const speech = async (except) => {
      const voices = strips().filter((x) => !except.includes(x.id) && (x.type === "audio" || (x.type === "video" && x.embeddedAudio)));
      const heard = await Promise.all(voices.map((x) => parallel("media_waveform", { layerId: x.id, image: false }).then(wave).catch(() => null)));
      const spans = [];
      voices.forEach((x, i) => {
        if (!heard[i]) return;
        let at = x.from;
        for (const [s, e] of heard[i].silences.filter(([s, e]) => e > x.from && s < x.end).sort((a, b) => a[0] - b[0])) {
          if (s > at) spans.push([at, Math.min(s, x.end)]);
          at = Math.max(at, e);
        }
        if (x.end > at) spans.push([at, x.end]);
      });
      spans.sort((a, b) => a[0] - b[0]);
      const merged = [];
      for (const [s, e] of spans) {
        const last = merged[merged.length - 1];
        if (last && s <= last[1]) last[1] = Math.max(last[1], e);
        else merged.push([s, e]);
      }
      return merged;
    };

    const duck = async (music, o) => {
      const clip = strips().find((x) => x.id === music) ?? fail(`No layer "${music}".`);
      if (clip.type !== "audio") fail(`${clip.name} is not an audio layer; pm.audio.bed places music as one, or pm.timeline.separateAudio splits a clip's sound off.`);
      const depth = o.depth ?? 8, attack = o.attack ?? 0.25, release = o.release ?? 0.6;
      const level = (await pm.layers.get(music)).properties.find((p) => p.path === "c.gain");
      const baseKey = `__duck_base:${currentCompId()}:${music}`;
      let base;
      if (level && level.keyframes.length) {
        // Re-running duck replaces earlier duck keys instead of failing.
        const saved = safeStateGet(baseKey);
        const kfMax = Math.max(...level.keyframes.map((k) => (typeof k.value === "number" ? k.value : 0)));
        base = typeof saved === "number" && saved > 0 ? saved : kfMax > 0 ? kfMax : (typeof level.value === "number" ? level.value : 1);
      } else {
        base = typeof level?.value === "number" ? level.value : 1;
      }
      safeStateSet(baseKey, base);
      const low = Number((base * Math.pow(10, -depth / 20)).toFixed(4));
      const dips = [];
      for (const [s, e] of await speech([music])) {
        const from = Math.max(clip.from, s), to = Math.min(clip.end, e);
        if (to <= from) continue;
        const last = dips[dips.length - 1];
        if (last && from - attack <= last[1] + release) last[1] = to;
        else dips.push([from, to]);
      }
      if (!dips.length) {
        if (level && level.keyframes.length) {
          await pm.keyframes.set(music, "c.gain", []);
          await pm.properties.set(music, "c.gain", base, { mode: "static" });
        }
        return { dips: 0 };
      }
      const keys = [];
      for (const [s, e] of dips) {
        if (s > clip.from + 1e-3) {
          keys.push({ time: Math.max(clip.from, s - attack), value: base });
        }
        keys.push({ time: s, value: low }, { time: e, value: low });
        if (e < clip.end - 1e-3) {
          keys.push({ time: Math.min(clip.end, e + release), value: base });
        }
      }
      const kept = [];
      for (const k of keys) {
        const prev = kept[kept.length - 1];
        if (prev && Math.abs(prev.time - k.time) < 1e-3) {
          // At an identical time, keep the ducked (lower) value so speech at
          // a boundary never ramps back up to full volume.
          if (k.value < prev.value) prev.value = k.value;
        } else {
          kept.push({ time: k.time, value: k.value });
        }
      }
      await pm.keyframes.set(music, "c.gain", kept.map((k) => ({ time: Number(k.time.toFixed(3)), value: k.value })));
      return { dips: dips.length };
    };

    // pm.review's sound: the room under speech (LU) and the esses' band
    // against the body of the voice (dB, 10 ms RMS).
    const NOISE_LU = 25;
    const SIBILANCE_DB = 0; // esses as loud as the voice itself
    const measureMix = async (o = {}) => {
      const args = { target: "composition", image: false };
      if (o.start !== undefined) args.start = o.start;
      if (o.end !== undefined) args.end = o.end;
      const r = await parallel("media_waveform", args);
      const l = r.loudness ?? {};
      return {
        integratedLufs: typeof l.integratedLufs === "number" ? l.integratedLufs : null,
        truePeakDb: typeof l.truePeakDb === "number" ? l.truePeakDb : null,
        loudnessRangeLu: typeof l.loudnessRangeLu === "number" ? l.loudnessRangeLu : null,
        peakDb: typeof l.peakDb === "number" ? l.peakDb : null,
        peakP95Db: typeof l.peakP95Db === "number" ? l.peakP95Db : null,
        noiseFloorLufs: typeof l.noiseFloorLufs === "number" ? l.noiseFloorLufs : null,
        sibilanceDb: typeof l.sibilanceDb === "number" ? l.sibilanceDb : null,
        clipping: !!l.clipping,
        audioGain: typeof r.audioGain === "number" ? r.audioGain : 1,
        limiter: typeof r.audioLimit === "number" ? r.audioLimit : null,
        note: typeof l.note === "string" ? l.note : null,
      };
    };

    const scaleAudibleClips = async (factor) => {
      const audible = strips().filter((x) => x.visible !== false && (x.type === "audio" || (x.type === "video" && x.embeddedAudio)));
      if (!audible.length) return;
      const details = await getLayers(audible.map((x) => x.id));
      for (const d of details) {
        const path = d.type === "audio" ? "c.gain" : "c.audioGain";
        const prop = d.properties.find((p) => p.path === path);
        if (prop && prop.keyframes.length) {
          const scaled = prop.keyframes.map((k) => ({
            time: k.time,
            value: Number(Math.min(4, Math.max(0, (typeof k.value === "number" ? k.value : 1) * factor)).toFixed(4)),
          }));
          await pm.keyframes.set(d.id, path, scaled);
        } else {
          const cur = typeof prop?.value === "number" ? prop.value : 1;
          const next = Number(Math.min(4, Math.max(0, cur * factor)).toFixed(4));
          await pm.properties.set(d.id, path, next, { mode: "static" });
        }
      }
    };

    // How far mixLoudness may lean on the master limiter. Rare transients
    // (plosives, a laugh, a clap) take any limiting unheard; the body of the
    // speech does not: the loudest 5% of its 10 ms peaks is limited by at
    // most LIMIT_BODY_DB, and nothing by more than LIMIT_MAX_DB.
    const LIMIT_BODY_DB = 4;
    const LIMIT_MAX_DB = 20;
    // The loudness an output is mixed to, one truth for review, reels and
    // the skills (w261: review said -16 where the reel skill mixed -14):
    // online and vertical video -14 LUFS, landscape and podcasts -16.
    const LOUDNESS = { online: -14, vertical: -14, landscape: -16, podcast: -16 };
    const loudnessFor = (w, h) => (h > w ? LOUDNESS.vertical : LOUDNESS.landscape);
    const mixLoudness = async (o = {}) => {
      if (o.composition !== undefined && o.composition !== compId) {
        return pm.compositions.with(o.composition, (p) => p.audio.mixLoudness({ ...o, composition: undefined }));
      }
      let measured = await measureMix(o);
      if (o.target === undefined) return measured;
      safeStateSet(`__loudness_target:${currentCompId()}`, o.target);
      if (measured.integratedLufs === null) return { ...measured, adjusted: false };
      const ceiling = o.maxTruePeakDb ?? -1;
      const mayLimit = o.limit !== false;
      const peak0 = measured.truePeakDb ?? measured.peakDb;
      // Gain the peaks allow before the limiter, and the most this call adds.
      const room0 = peak0 !== null ? ceiling - peak0 : Infinity;
      const p99 = measured.peakP95Db;
      const body = p99 !== null ? ceiling - p99 + LIMIT_BODY_DB : room0 + 9;
      const most = mayLimit ? Math.max(room0, Math.min(room0 + LIMIT_MAX_DB, body)) : room0;
      let applied = 0;
      let peakLimited = false;
      let limiter = measured.limiter;
      let note;
      // How much a dB of gain moved the measured loudness last pass: under
      // the limiter less than one (w242: three passes of a full mix render
      // each to settle a reel), so the next step is scaled by it.
      let response = 1;
      for (let pass = 0; pass < 6; pass++) {
        const deltaDb = o.target - measured.integratedLufs;
        let applyDb = deltaDb / response;
        if (applied + applyDb > most) {
          applyDb = most - applied;
          peakLimited = true;
        }
        if (mayLimit && applied + applyDb > room0 + 0.05 && limiter !== ceiling) {
          await one({ type: "set_composition", patch: { audioLimit: ceiling } });
          limiter = ceiling;
          // The limiter takes the peaks down, and the loudness with them:
          // measure again before deciding (w227: a reel reported −14.1 LUFS
          // measured before its limiter came on, and played at −15.4).
          measured = await measureMix(o);
          if (measured.integratedLufs === null) break;
          continue;
        }
        if (Math.abs(applyDb) < 0.15) break;
        const scale = Math.pow(10, applyDb / 20);
        const desiredMaster = measured.audioGain * scale;
        if (desiredMaster <= 4 && desiredMaster >= 0) {
          await one({ type: "set_composition", patch: { audioGain: Number(desiredMaster.toFixed(4)) } });
        } else if (desiredMaster > 4) {
          if (measured.audioGain < 4) await one({ type: "set_composition", patch: { audioGain: 4 } });
          await scaleAudibleClips(desiredMaster / 4);
        }
        applied += applyDb;
        const was = measured.integratedLufs;
        measured = await measureMix(o);
        if (measured.integratedLufs === null) break;
        if (Math.abs(applyDb) >= 0.5) response = Math.min(1, Math.max(0.35, (measured.integratedLufs - was) / applyDb));
        if (Math.abs(measured.integratedLufs - o.target) <= 0.3) break;
        if (peakLimited) break;
      }
      // Peaks over the ceiling with the limiter allowed: it comes on and the
      // mix is measured as it will play.
      const tp = () => measured.truePeakDb ?? measured.peakDb;
      if (mayLimit && tp() !== null && tp() > ceiling + 0.1 && limiter !== ceiling) {
        await one({ type: "set_composition", patch: { audioLimit: ceiling } });
        limiter = ceiling;
        measured = await measureMix(o);
      }
      // The ceiling is honoured as measured (w252: success was reported at
      // −0.4 dBTP for a −1 ask): a true peak still over it comes down by the
      // master gain, and what is left is said, never passed off as met.
      let ceilingMet = tp() === null || tp() <= ceiling + 0.05;
      for (let k = 0; !ceilingMet && k < 3 && measured.integratedLufs !== null; k++) {
        const over = tp() - ceiling + 0.1;
        // Into a limiter that is on, its own ceiling comes down by the
        // overshoot (more gain into it would only be limited again); else
        // the master gain does.
        if (typeof limiter === "number" && mayLimit) {
          limiter = Number(Math.max(-24, limiter - over).toFixed(2));
          await one({ type: "set_composition", patch: { audioLimit: limiter } });
        } else {
          await one({ type: "set_composition", patch: { audioGain: Number((measured.audioGain * Math.pow(10, -over / 20)).toFixed(4)) } });
          applied -= over;
        }
        measured = await measureMix(o);
        ceilingMet = tp() === null || tp() <= ceiling + 0.05;
      }
      const reached = measured.integratedLufs !== null && Math.abs(measured.integratedLufs - o.target) <= 0.5;
      if (!ceilingMet) note = `The true peak is ${tp()} dBTP, over the ${ceiling} dBTP asked: lowering the master gain didn't bring it under. Lower the loudest passages (clip gain) and run it again.`;
      else if (!reached && !peakLimited && measured.integratedLufs !== null) {
        note = `Stopped at ${measured.integratedLufs} LUFS, ${Number(Math.abs(o.target - measured.integratedLufs).toFixed(1))} LU ${measured.integratedLufs < o.target ? "under" : "over"} ${o.target}: ${applied >= most - 0.05 ? `the gain this call may add (${Number(most.toFixed(1))} dB with the limiter) is used up` : "six passes didn't settle it (the limiter is working hard)"}. Run it again, or lower the loudest passages (clip gain).`;
      }
      if (peakLimited && !reached && ceilingMet) {
        const short = measured.integratedLufs === null ? null : Number((o.target - measured.integratedLufs).toFixed(1));
        note = mayLimit
          ? `${o.target} LUFS isn't reachable at ${ceiling} dBTP without squashing the speech: the loudest 5% of it would need about ${short === null ? "more" : (LIMIT_BODY_DB + short).toFixed(1)} dB of limiting (at most ${LIMIT_BODY_DB}). Stopped at ${measured.integratedLufs} LUFS. Lower the loudest passages (clip gain) or ask for a lower target (−16 LUFS is usual for speech).`
          : `${o.target} LUFS isn't reachable with the limiter off (limit: false): peaks reach the ${ceiling} dBTP ceiling at ${measured.integratedLufs} LUFS.`;
      }
      return { ...measured, adjusted: true, reached: reached && ceilingMet, peakLimited: peakLimited && !reached, limiter, ceiling: { asked: ceiling, met: ceilingMet }, ...(note ? { note } : {}) };
    };

    // House styles (w254): a caption style saved once for the person or the
    // project (pm.presets.save); captions use it whenever no style is asked.
    const CAPTION_KEYS = new Set(REG.captionStyleKeys ?? []);
    const captionPresetIds = () => REG.presets.filter((p) => p.kind === "caption").map((p) => p.id);
    const houseCaption = () => {
      let h = null;
      try { h = skillsCall({ op: "house", kind: "caption" }); } catch { return null; }
      return h?.uses && h[h.uses] != null ? { style: h[h.uses], scope: h.uses } : null;
    };
    const checkCaptionStyle = (style, where) => {
      if (typeof style === "string") {
        if (!captionPresetIds().includes(style)) fail(`${where}: no caption preset "${style}". The presets: ${captionPresetIds().join(", ")}.`);
        return style;
      }
      if (!isObj(style)) fail(`${where}: a caption preset id or a CaptionStyle object.`);
      const bad = Object.keys(style).filter((k) => !CAPTION_KEYS.has(k));
      if (bad.length) fail(`${where}: ${bad.join(", ")} ${bad.length === 1 ? "is not a caption style key" : "are not caption style keys"} (the CaptionStyle type lists them).`);
      if (style.preset !== undefined && style.preset !== "custom") checkCaptionStyle(style.preset, where);
      return { ...style };
    };
    const presetOf = (style) => (typeof style === "string" ? style : isObj(style) ? style.preset : undefined);
    // A soft fade in and out of each cue (Cinematic): the captions layer's
    // opacity, keyed per cue. Cues less than 0.12 s apart stay up between
    // them. `fade` in seconds (at most a third of a cue); 0 clears it.
    const CUE_FADE = { cinematic: 0.25 };
    const fadeKey = (layerId) => `__caption_fade:${layerId}`;
    const cueFades = async (layerId, fade) => {
      const cap = strips().find((x) => x.id === layerId);
      if (!cap) return null;
      const had = safeStateGet(fadeKey(layerId));
      if (!(fade > 0)) {
        if (had) { await one({ type: "replace_keyframes", target: layerId, path: "opacity", keyframes: [{ time: 0, value: 100 }] }); safeStateSet(fadeKey(layerId), 0); }
        return 0;
      }
      const cues = await pm.captions.cues(layerId);
      const keys = [];
      for (let i = 0; i < cues.length; i++) {
        const c = cues[i], prev = cues[i - 1], next = cues[i + 1];
        const f = Math.min(fade, (c.end - c.start) / 3);
        if (!(prev && c.start - prev.end < 0.12)) keys.push({ time: c.start, value: 0 }, { time: c.start + f, value: 100 });
        if (!(next && next.start - c.end < 0.12)) keys.push({ time: c.end - f, value: 100 }, { time: c.end, value: 0 });
      }
      const fixed = keys.map((k) => ({ time: Number(k.time.toFixed(4)), value: k.value })).filter((k, i, a) => i === 0 || k.time > a[i - 1].time + 1e-4);
      await one({ type: "replace_keyframes", target: layerId, path: "opacity", keyframes: fixed.length ? fixed : [{ time: 0, value: 100 }] });
      safeStateSet(fadeKey(layerId), fade);
      return fade;
    };

    // Captions over clips (transcribed) or the edit as it plays (fromEdit:
    // the media's kept dialogue read); never across a cut; clear of insets
    // in the footage unless avoidInsets: false.
    const captionsFrom = async (clips, o) => {
      if (o?.fromEdit) {
        // The dialogue read must exist for every piece's media first.
        for (const a of new Set(strips().filter((x) => (x.type === "video" || x.type === "audio") && x.assetId).map((x) => x.assetId))) await dialogueRead(a).catch(() => null);
      }
      // The corrections made to earlier captions in this agent run come
      // along (w232: each reel's spellings were fixed by hand again), under
      // the ones asked for here.
      const learned = o?.replace === false ? {} : captionCorrections();
      const replace = { ...learned, ...(isObj(o?.replace) ? o.replace : {}) };
      // A replace map asked for here is a correction of the words too: the
      // transcript and the dialogue reads spell them so from now on.
      if (isObj(o?.replace) && Object.keys(o.replace).length) safeStateSet(CORRECTIONS, { ...captionCorrections(), ...o.replace });
      // No style asked: the saved house style (the project's, else the
      // person's), else the preset default.
      const house = o?.style === undefined ? houseCaption() : null;
      const look = o?.style ?? house?.style;
      const preset = presetOf(look);
      const r = waitFor("generate_captions", { ...(o?.fromEdit ? { fromEdit: true } : { layerIds: [...clips] }), ...(preset && preset !== "custom" && captionPresetIds().includes(preset) ? { style: preset } : {}), ...(o?.maxWords ? { maxWords: o.maxWords } : {}), ...(Object.keys(replace).length ? { replace } : {}) });
      if (r.status !== "done") fail(r.message ?? `Captions did not finish: ${JSON.stringify(r)}`);
      const layer = needId(r.layerId, "pm.captions.generate");
      if (isObj(look)) {
        const { preset: _p, ...over } = look;
        if (Object.keys(over).length) await one({ type: "edit_captions", target: layer, op: "style", style: over });
      }
      // A size asked for is the most the placement and the fit may use.
      if (typeof o?.size === "number" && o.size > 0) await one({ type: "edit_captions", target: layer, op: "style", style: { size: o.size } });
      const names = await consistentNames(layer);
      const pictures = o?.fromEdit ? strips().filter((x) => x.type === "video" && x.assetId).map((x) => x.id) : [...clips];
      // A band asked for (w242): one steady band, and with lock every cue in it.
      const placed = o?.avoidInsets === false ? null : (o?.band !== undefined || o?.lock) ? await placeBand(layer, { band: o.band, lock: o.lock, protect: false }) : await captionsClearOf(layer, pictures);
      // Captions of the edit follow it (w238): cuts.adjust, restore and apply
      // re-flow them from the words that play, keeping hand edits.
      const fade = typeof o?.fade === "number" ? Math.max(0, Math.min(1, o.fade)) : CUE_FADE[preset] ?? 0;
      if (o?.fromEdit) safeStateSet(captionsEditKey(), { layer, ...(o?.maxWords ? { maxWords: o.maxWords } : {}), ...(o?.replace === false ? { replace: false } : isObj(o?.replace) ? { replace: o.replace } : {}), ...(fade > 0 ? { fade } : {}) });
      // Every cue's longest word fits the column, highlight and all, or the
      // captions come down until it does.
      const fit = await fitCaptions(layer).catch(() => null);
      // Readable over the picture where it lands (w260).
      const protection = o?.protect === false ? null : await protectCaptions(layer).catch(() => null);
      if (fade > 0) await cueFades(layer, fade);
      return { layer, cues: Array.isArray(r.cues) ? r.cues.length : r.cues ?? 0, ...(house ? { house: house.scope } : {}), ...(fade > 0 ? { fade } : {}), ...(Object.keys(replace).length ? { replace } : {}), ...(names.length ? { names } : {}),
        ...(placed?.insets?.length ? { insets: placed.insets } : {}), ...(placed?.faces?.length ? { faces: placed.faces } : {}), ...(placed?.moved ? { moved: placed.moved } : {}), ...(placed?.placed ? { placed: placed.placed } : {}), ...(placed?.band ? { band: placed.band } : {}),
        ...(fit ? { fit } : {}), ...(protection ? { protection } : {}), ...(placed?.note || fit?.note || protection?.note ? { note: [placed?.note, fit?.note, protection?.note].filter(Boolean).join(" ") } : {}) };
    };
    // Captions generated from the edit, per composition: the layer and how
    // it was made; hand edits to cues, by the media words under them.
    const captionsEditKey = () => `__captions_edit:${currentCompId()}`;
    const handKey = () => `__caption_hand:${currentCompId()}`;
    const handEdits = () => { const v = safeStateGet(handKey()); return Array.isArray(v) ? v : []; };
    const cueKey = (t) => String(t).toLowerCase().replace(/[’‘]/g, "'").replace(/[^\p{L}\p{N}' ]/gu, "").replace(/\s+/g, " ").trim();
    // The media and source time a composition time plays (the picture's
    // clip first).
    const sourceAt = (t, all) => {
      const x = all.filter((s) => (s.type === "video" || s.type === "audio") && s.assetId && typeof s.sourceIn === "number" && s.from <= t + 1e-3 && s.end > t + 1e-3)
        .sort((a, b) => (a.type === "video" ? 0 : 1) - (b.type === "video" ? 0 : 1))[0];
      return x ? { asset: x.assetId, t: Number((x.sourceIn + (t - x.from) * (x.speed ?? 1)).toFixed(3)) } : null;
    };
    const rememberHandEdit = (layerId, was, text) => {
      const all = strips();
      const a = sourceAt(was.start, all), b = sourceAt(Math.max(was.start, was.end - 0.01), all);
      if (!a) return;
      const list = handEdits();
      const prior = list.find((h) => h.asset === a.asset && Math.abs(h.src[0] - a.t) < 0.05 && cueKey(h.said) === cueKey(was.text));
      if (prior) prior.said = String(text).trim();
      else list.push({ asset: a.asset, src: [a.t, b?.asset === a.asset ? b.t : a.t], heard: String(was.text).trim(), said: String(text).trim() });
      safeStateSet(handKey(), list.slice(-300));
    };
    // Captions generated from the edit, made again from the words that play
    // now (after cuts.adjust, restore or apply): the same layer and style,
    // each hand-edited cue kept where its words still play as they did
    // (same media start, same words), the per-cue placement made again.
    const reflowCaptions = async () => {
      const rec = safeStateGet(captionsEditKey());
      if (!isObj(rec) || typeof rec.layer !== "string") return null;
      const capNow = strips().find((x) => x.id === rec.layer && x.type === "captions");
      if (!capNow) return null;
      const before = await pm.captions.cues(rec.layer);
      // A ripple moves the captions layer with the clips (w238: a restore at
      // a reel's start pushed it 2.8 s later, and the restored words' cues
      // fell before it): it spans the composition again first.
      const compDur = call("get_timeline", { limit: 1 }).duration ?? 0;
      if (compDur > 0 && (Math.abs(capNow.from ?? 0) > 1e-6 || Math.abs((capNow.duration ?? 0) - compDur) > 1e-3)) await pm.layers.set(rec.layer, { start: 0, duration: compDur });
      const replace = rec.replace === false ? {} : { ...captionCorrections(), ...(isObj(rec.replace) ? rec.replace : {}) };
      let r;
      try {
        r = waitFor("generate_captions", { fromEdit: true, into: rec.layer, ...(rec.maxWords ? { maxWords: rec.maxWords } : {}), ...(Object.keys(replace).length ? { replace } : {}) });
      } catch (e) {
        return { layer: rec.layer, reflowed: false, note: `The captions could not be made again from the edit (${String(e?.message ?? e).replace(/^.*?Error: /, "")}): they show the words as they were. Check them (pm.captions.cues).` };
      }
      if (r.status !== "done") return { layer: rec.layer, reflowed: false, note: "No words play in the edit now: the captions were left as they were." };
      const fresh = await pm.captions.cues(rec.layer);
      const now = strips();
      const hand = handEdits();
      const kept = [], used = new Set(), fixes = [];
      for (const c of fresh) {
        const a = sourceAt(c.start, now);
        if (!a) continue;
        const k = hand.findIndex((h, i) => !used.has(i) && h.asset === a.asset && Math.abs(h.src[0] - a.t) < 0.06 && cueKey(h.heard) === cueKey(c.text));
        if (k < 0) continue;
        used.add(k);
        fixes.push({ id: c.id, text: hand[k].said });
        kept.push(hand[k].said);
      }
      if (fixes.length) await one({ type: "edit_captions", target: rec.layer, op: "update", cues: fixes });
      const dropped = hand.filter((h, i) => !used.has(i) && before.some((c) => cueKey(c.text) === cueKey(h.said))).map((h) => h.said);
      await consistentNames(rec.layer);
      const set = placementOf(rec.layer) ?? rec.set;
      const placed = isObj(set) ? await placeCuesByFace(rec.layer, set).catch(() => null) : null;
      if (rec.fade > 0) await cueFades(rec.layer, rec.fade).catch(() => null);
      const after = fixes.length ? await pm.captions.cues(rec.layer) : fresh;
      const changed = after.length !== before.length || after.some((c, i) => cueKey(c.text) !== cueKey(before[i]?.text ?? "") || Math.abs(c.start - (before[i]?.start ?? -1)) > 1e-3);
      return { layer: rec.layer, reflowed: true, changed, cues: after.length, was: before.length, ...(kept.length ? { handEdits: kept } : {}),
        ...(dropped.length ? { droppedHandEdits: dropped, note: `Hand edits whose words no longer play as they did were not carried over: ${dropped.map((t) => JSON.stringify(t)).join(", ")}.` } : {}),
        ...(placed?.moved?.length ? { moved: placed.moved.length } : {}) };
    };
    // After an edit that changes what plays: captions of the edit re-flow,
    // said in the result (`captions`).
    // Not while reframe frames pieces or a sync makes a fill (its own
    // duplicate would read as a bare piece).
    let fillsHeld = 0;
    const followFills = async () => {
      if (fillsHeld) return;
      try { const comp = currentCompId(); if (fillsOf(reframeState()).some((f) => f.comp === comp)) await syncFills(comp); } catch { /* left as they were */ }
    };
    const withReflow = async (result) => {
      // Fills follow their pieces after every cut, adjust, restore and
      // ripple (w263: an agent couldn't adjust a framed reel's cuts).
      await followFills();
      const captions = await reflowCaptions();
      const tail = await tailGuard();
      const out = captions && isObj(result) ? { ...result, captions } : result;
      return tail && isObj(out) ? { ...out, blankTail: tail, ...(typeof out.duration === "number" ? { duration: call("get_timeline", { limit: 1 }).duration ?? out.duration } : {}) } : out;
    };
    // No blank tail after an edit (w245: cuts.adjust left 13 ms of black
    // three rounds running): when the picture ends before the composition
    // and only captions or the media's own sound run past it, the
    // composition ends on its last frame of picture. Checked after every
    // cut, adjust, apply, restore and ripple. The trimmed seconds, or null.
    const tailGuard = async () => {
      const st = strips();
      const pics = st.filter((x) => x.type === "video" && x.assetId && !isFill(x.id));
      if (!pics.length) return null;
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
      const lastPicture = pics.reduce((m, x) => Math.max(m, x.end ?? 0), 0);
      const duration = call("get_timeline", { limit: 1 }).duration ?? 0;
      const over = duration - lastPicture;
      if (!(over > 1e-4) || over > 2) return null;
      // Something else meant to play after the picture (a title, a card) stays.
      if (st.some((x) => (x.end ?? 0) > lastPicture + 0.5 / fps && !(x.type === "captions" || (x.type === "audio" && x.assetId) || (x.type === "video" && x.assetId)))) return null;
      try { await edit([{ type: "set_composition", patch: { duration: Number(lastPicture.toFixed(6)) } }]); } catch { return null; }
      return Number(over.toFixed(4));
    };

    // Spelling corrections made to captions in this agent run, heard →
    // said, kept in pm.state for the next generate and the transcript. Only
    // a true respelling is one (w238: whole-cue rewrites were saved as
    // in→It's, can→can't, at→that and then rewrote timeline.transcript):
    // the words a cue edit changes, found by a word diff, where what was
    // heard is not everyday words ("umbility", "INEV") and what was said is
    // not the same word inflected (can → can't, Lord → Lord's). Words added
    // or removed, and rewordings of common words, stay in that cue only.
    const CORRECTIONS = "__caption_replace";
    const captionCorrections = () => { const v = safeStateGet(CORRECTIONS); return isObj(v) ? v : {}; };
    const COMMON_WORDS = new Set(("a an the and but or so if as at by in on of to for with from up out off over into onto about than then that this these those it its it's is are was "
      + "were be been being am do does did done doing have has had having can could would should will shall may might must i i'm i've i'll i'd me my mine we "
      + "we're our us you you're your he he's him his she she's her they they're them their theirs there there's here what what's who whom whose how why when "
      + "where which not no yes yeah just like well oh um uh ah er all some any one two very really get got go goes going gone know think say says said mean "
      + "make made want see look come take give tell let let's thing things way also too now still even only much many more most other another such own same "
      + "every each both few because while until though although whether again ever never always sometimes something nothing everything someone anyone "
      + "people time year years day life good great right okay ok sure lot little big new old first last next back down").split(" "));
    const INFLECTIONS = ["'s", "s", "es", "n't", "'re", "'ve", "'ll", "'d", "ed", "d", "ing", "ly", "er", "est"];
    const isRespelling = (heard, said) => {
      const key = (w) => String(w).toLowerCase().replace(/[’‘]/g, "'").replace(/^[^\p{L}\p{N}']+|[^\p{L}\p{N}']+$/gu, "");
      const h = heard.map(key).filter(Boolean), s = said.map(key).filter(Boolean);
      if (!h.length || !s.length) return false;
      if (h.join(" ") === s.join(" ")) return false;
      if (h.every((w) => COMMON_WORDS.has(w))) return false;
      if (h.length === 1 && s.length === 1) {
        const [x, y] = h[0].length <= s[0].length ? [h[0], s[0]] : [s[0], h[0]];
        if (y.startsWith(x) && INFLECTIONS.includes(y.slice(x.length))) return false;
      }
      // The same word, spelled another way (w258: "1 → 150,000" was saved
      // and rewrote "1 million views" as "150,000 million views"): a number
      // only as the same number written otherwise; a word only when it
      // sounds the same written out: most of its letters, in order, are the
      // heard one's ("umbility" → "humility", "Sky net" → "Skynet"), or the
      // heard letters run in order through it ("INEV" → "I interview"). A
      // different word is that cue's edit alone.
      const letters = (ws) => ws.join("").normalize("NFKD").replace(/[^\p{L}\p{N}]/gu, "").toLowerCase();
      const [a, b] = [letters(h), letters(s)];
      if (/\p{N}/u.test(a) || /\p{N}/u.test(b)) return a === b;
      const [short, long] = a.length <= b.length ? [a, b] : [b, a];
      let at = 0;
      for (const c of long) if (c === short[at]) at++;
      if (short.length >= 3 && at === short.length) return true;
      const d = Array.from({ length: a.length + 1 }, (_, i) => i);
      for (let j = 1; j <= b.length; j++) {
        let prev = d[0];
        d[0] = j;
        for (let i = 1; i <= a.length; i++) {
          const here = d[i];
          d[i] = Math.min(d[i] + 1, d[i - 1] + 1, prev + (a[i - 1] === b[j - 1] ? 0 : 1));
          prev = here;
        }
      }
      return d[a.length] <= Math.floor(Math.max(a.length, b.length) / 2);
    };
    // The changed runs between two cue texts: [heard words, said words].
    const wordDiff = (before, after) => {
      const key = (w) => String(w).toLowerCase().replace(/[’‘]/g, "'").replace(/^[^\p{L}\p{N}']+|[^\p{L}\p{N}']+$/gu, "");
      const a = String(before).trim().split(/\s+/).filter(Boolean), b = String(after).trim().split(/\s+/).filter(Boolean);
      const L = Array.from({ length: a.length + 1 }, () => new Array(b.length + 1).fill(0));
      for (let i = a.length - 1; i >= 0; i--) for (let j = b.length - 1; j >= 0; j--) L[i][j] = key(a[i]) === key(b[j]) ? L[i + 1][j + 1] + 1 : Math.max(L[i + 1][j], L[i][j + 1]);
      const runs = [];
      let i = 0, j = 0, cur = null;
      const flush = () => { if (cur && (cur[0].length || cur[1].length)) runs.push(cur); cur = null; };
      while (i < a.length || j < b.length) {
        if (i < a.length && j < b.length && key(a[i]) === key(b[j])) { flush(); i++; j++; continue; }
        cur ??= [[], []];
        if (j >= b.length || (i < a.length && L[i + 1][j] >= L[i][j + 1])) cur[0].push(a[i++]);
        else cur[1].push(b[j++]);
      }
      flush();
      return runs;
    };
    const learnCorrections = (before, after) => {
      const bare = (w) => String(w).replace(/^[^\p{L}\p{N}']+|[^\p{L}\p{N}']+$/gu, "");
      const out = {};
      for (const [heard, said] of wordDiff(before, after)) {
        if (!isRespelling(heard, said)) continue;
        const k = heard.map(bare).filter(Boolean).join(" "), v = said.map(bare).filter(Boolean).join(" ");
        if (k && v) out[k] = v;
      }
      if (!Object.keys(out).length) return {};
      safeStateSet(CORRECTIONS, { ...captionCorrections(), ...out });
      return out;
    };
    const forgetCorrections = (heard) => {
      const all = captionCorrections();
      const want = (Array.isArray(heard) ? heard : [heard]).map((h) => String(h).trim().toLowerCase());
      if (!want.length || want.some((h) => !h)) fail("pm.captions.corrections.remove(heard | heard[]): the heard words of corrections pm.captions.corrections() lists.");
      const removed = Object.keys(all).filter((k) => want.includes(k.trim().toLowerCase()));
      const missing = want.filter((h) => !removed.some((k) => k.trim().toLowerCase() === h));
      if (missing.length) fail(`No correction for ${missing.map((h) => JSON.stringify(h)).join(", ")}. The corrections are: ${Object.keys(all).map((k) => JSON.stringify(k)).join(", ") || "none"}.`);
      safeStateSet(CORRECTIONS, Object.fromEntries(Object.entries(all).filter(([k]) => !removed.includes(k))));
      return { removed, corrections: captionCorrections() };
    };
    // A name written two ways in one captions layer ("Snaptik", "snaptik")
    // takes the form it has most mid-sentence (where only a name is
    // capitalised), so names stay consistent.
    const consistentNames = async (layer) => {
      const cues = await pm.captions.cues(layer);
      const bare = (w) => String(w).replace(/^[^\p{L}\p{N}']+|[^\p{L}\p{N}']+$/gu, "");
      const forms = new Map();
      let prevEnds = true;
      for (const c of cues) {
        for (const w of String(c.text).trim().split(/\s+/)) {
          const x = bare(w);
          if (x && !prevEnds && /^\p{Lu}/u.test(x) && x !== "I" && !/^I'/.test(x)) {
            const k = x.toLowerCase();
            forms.set(k, { ...(forms.get(k) ?? {}), [x]: ((forms.get(k) ?? {})[x] ?? 0) + 1 });
          }
          prevEnds = /[.?!…]["'”’)]*$/.test(w);
        }
      }
      // A name: capitalised mid-sentence twice or more, or written in two
      // capitalised ways (one stray capital is the transcript's, not a name).
      const canon = new Map([...forms].filter(([, f]) => Object.keys(f).length > 1 || Object.values(f)[0] >= 2)
        .map(([k, f]) => [k, Object.entries(f).sort((p, q) => q[1] - p[1])[0][0]]));
      const fixes = [], changed = new Map();
      for (const c of cues) {
        const text = String(c.text).replace(/[\p{L}\p{N}']+/gu, (w) => {
          const to = canon.get(w.toLowerCase());
          if (!to || to === w) return w;
          changed.set(w, to);
          return to;
        });
        if (text !== c.text) fixes.push({ id: c.id, text });
      }
      if (fixes.length) await one({ type: "edit_captions", target: layer, op: "update", cues: fixes });
      return [...changed].map(([from, to]) => ({ from, to }));
    };

    // Evens the voices of an interview or call: each speaker the dialogue
    // read tells apart is brought to the mean of their speech levels. A
    // piece where one person talks gets one gain; a piece where the speaker
    // changes gets a short ramp in the gap between their words.
    const SPEAKER_GAIN_MAX_DB = 12;
    const evenSpeakers = async (clips, o = {}) => {
      const all = strips();
      const pieces = list(clips).map((id) => all.find((x) => x.id === id) ?? fail(`No layer "${id}".`));
      const sounding = pieces.filter((x) => x.assetId && (x.type === "audio" || x.embeddedAudio));
      if (!sounding.length) fail("pm.audio.evenSpeakers: give clips with sound (a video's own sound, or audio clips).");
      const target = typeof o.targetLufs === "number" ? o.targetLufs : typeof o.targetDb === "number" ? o.targetDb : null;
      const out = { speakers: [], lines: [], clips: 0, keyed: 0 };
      const linear = (db) => Number(Math.pow(10, db / 20).toFixed(4));
      const clamp = (v, m) => Math.max(-m, Math.min(m, v));
      const r1 = (v) => (typeof v === "number" ? Number(v.toFixed(1)) : null);
      const measuredLines = [];
      for (const asset of [...new Set(sounding.map((x) => x.assetId))]) {
        const read = await dialogueRead(asset);
        // Speakers as the words say now: pm.media.assignSpeaker's
        // corrections count (w259: only the read's count was looked at).
        const words = (read.words ?? []).filter((w) => typeof w.speaker === "number");
        const voices = new Set(words.map((w) => w.speaker));
        if (!read.read || voices.size < 2) {
          out.note = `${read.read ? "One voice" : "No dialogue read (no word-timing model)"} in ${media().find((m) => m.id === asset)?.name ?? asset}: nothing to even.`;
          continue;
        }
        // The words as they play, piece by piece in timeline order (only the
        // words each piece plays, w231).
        const mine = sounding.filter((x) => x.assetId === asset).sort((x, y) => x.from - y.from);
        const srcOut = (c) => (typeof c.sourceOut === "number" ? c.sourceOut : (c.sourceIn ?? 0) + c.duration * (c.speed ?? 1));
        const played = mine.flatMap((c) => words.filter((w) => (w.start + w.end) / 2 > (c.sourceIn ?? 0) && (w.start + w.end) / 2 < srcOut(c)).map((w) => ({ ...w, clip: c })));
        // A "turn" of a word or two under 0.5 s at a run's edge is a slip of
        // the speaker read, not a turn: it keeps the voice around it.
        for (let changed = true; changed; ) {
          changed = false;
          const runs = [];
          for (const w of played) (runs.length && runs[runs.length - 1].speaker === w.speaker ? runs[runs.length - 1].words.push(w) : runs.push({ speaker: w.speaker, words: [w] }));
          for (let k = 0; k < runs.length && runs.length > 1; k++) {
            const r = runs[k], talk = r.words.reduce((n, w) => n + (w.end - w.start), 0);
            if (r.words.length > 2 || talk >= 0.5) continue;
            const to = (runs[k - 1] ?? runs[k + 1]).speaker;
            for (const w of r.words) w.speaker = to;
            changed = true;
            break;
          }
        }
        // Lines: one speaker's run within one piece, a long run split at its
        // pauses of 0.7 s or more into lines of at most ~12 s.
        const lines = [];
        for (const w of played) {
          const last = lines[lines.length - 1];
          const prev = last?.words[last.words.length - 1];
          const split = !last || last.speaker !== w.speaker || prev.clip !== w.clip || (w.start - prev.end >= 0.7 && w.end - last.words[0].start > 12);
          split ? lines.push({ speaker: w.speaker, words: [w] }) : last.words.push(w);
        }
        if (!lines.length) continue;
        // Each line's loudness (BS.1770, gated) and each speaker's, read from
        // the media (w259: peak envelopes under-corrected by half).
        const wave = await parallel("media_waveform", { assetId: asset, image: false, spans: lines.map((l) => [ms(l.words[0].start), ms(l.words[l.words.length - 1].end), `s${l.speaker}`]) });
        const spans = wave.loudness?.spans ?? [];
        const groups = wave.loudness?.groups ?? [];
        const level = new Map(groups.map((g) => [g.group, g.integratedLufs]));
        lines.forEach((l, i) => {
          l.lufs = spans[i]?.integratedLufs ?? null;
          l.speakerLufs = level.get(`s${l.speaker}`) ?? null;
          l.talk = l.words.reduce((n, w) => n + (w.end - w.start), 0);
        });
        measuredLines.push(...lines.map((l) => ({ ...l, asset, pieces: mine })));
      }
      if (!measuredLines.length) return out;
      // The target: asked for, else the speakers' mean loudness (each
      // speaker's integrated level, by their talk time).
      const bySpeaker = new Map();
      for (const l of measuredLines) {
        const key = `${l.asset}:${l.speaker}`;
        const e = bySpeaker.get(key) ?? { asset: l.asset, speaker: l.speaker, lufs: l.speakerLufs, talk: 0 };
        e.talk += l.talk;
        bySpeaker.set(key, e);
      }
      const known = [...bySpeaker.values()].filter((e) => typeof e.lufs === "number");
      if (!known.length) { out.note = "No speech loud enough to measure (every line under the −70 LUFS gate)."; return out; }
      const goal = target ?? 10 * Math.log10(known.reduce((n, e) => n + e.talk * Math.pow(10, e.lufs / 10), 0) / known.reduce((n, e) => n + e.talk, 0));
      // A line of a second or more comes to the target from its own
      // loudness; a shorter one (too short to read alone) takes its
      // speaker's gain. At most ±12 dB.
      for (const l of measuredLines) {
        const own = l.talk >= 1 && typeof l.lufs === "number" ? l.lufs : l.speakerLufs;
        l.gainDb = typeof own === "number" ? clamp(goal - own, SPEAKER_GAIN_MAX_DB) : 0;
        for (const w of l.words) w.gainDb = l.gainDb;
      }
      for (const e of bySpeaker.values()) out.speakers.push({ asset: e.asset, speaker: e.speaker, levelLufs: r1(e.lufs), gainDb: r1(typeof e.lufs === "number" ? clamp(goal - e.lufs, SPEAKER_GAIN_MAX_DB) : 0), talkSeconds: Number(e.talk.toFixed(2)) });
      const words = measuredLines.flatMap((l) => l.words);
      const at = (c, src) => c.from + (src - (c.sourceIn ?? 0)) / (c.speed ?? 1);
      for (const c of [...new Set(measuredLines.flatMap((l) => l.pieces))]) {
        const path = c.type === "audio" ? "c.gain" : "c.audioGain";
        const speed = c.speed ?? 1;
        const heard = words.filter((w) => w.clip === c);
        if (!heard.length) continue;
        // Where the gain changes: a short ramp in the middle of the gap.
        const turns = [];
        for (let i = 1; i < heard.length; i++) {
          if (Math.abs(heard[i].gainDb - heard[i - 1].gainDb) > 0.05) turns.push({ at: at(c, (heard[i - 1].end + heard[i].start) / 2), half: Math.min(0.04, Math.max(0.005, (heard[i].start - heard[i - 1].end) / 2 / speed)), to: heard[i].gainDb });
        }
        out.clips++;
        if (!turns.length) {
          await pm.keyframes.set(c.id, path, []);
          await pm.properties.set(c.id, path, linear(heard[0].gainDb), { mode: "static" });
          continue;
        }
        let keys = [{ time: c.from, value: linear(heard[0].gainDb) }];
        let was = heard[0].gainDb;
        for (const t of turns) {
          keys.push({ time: t.at - t.half, value: linear(was) }, { time: t.at + t.half, value: linear(t.to) });
          was = t.to;
        }
        keys.push({ time: c.end, value: linear(was) });
        keys = keys.filter((k) => k.time >= c.from - 1e-6 && k.time <= c.end + 1e-6).map((k) => ({ time: Number(k.time.toFixed(3)), value: k.value }));
        await pm.keyframes.set(c.id, path, keys);
        out.keyed++;
      }
      // Each line where it plays, and the mix read again there: what the
      // listener hears per line and per speaker now.
      const placed = measuredLines.map((l) => { const c = l.words[0].clip; return [ms(at(c, l.words[0].start)), ms(at(c, l.words[l.words.length - 1].end)), `${l.asset}:${l.speaker}`]; });
      const after = await parallel("media_waveform", { target: "composition", image: false, spans: placed }).catch(() => null);
      const heardSpans = after?.spans ?? [];
      out.lines = measuredLines.map((l, i) => ({ speaker: l.speaker, start: placed[i][0], end: placed[i][1], text: l.words.map((w) => w.text).join(" ").slice(0, 60), levelLufs: r1(l.lufs), gainDb: r1(l.gainDb), mixLufs: r1(heardSpans[i]?.integratedLufs) }));
      const afterGroups = new Map((after?.groups ?? []).map((g) => [g.group, g.integratedLufs]));
      for (const sp of out.speakers) sp.mixLufs = r1(afterGroups.get(`${sp.asset}:${sp.speaker}`));
      const levels = out.speakers.map((sp) => sp.mixLufs).filter((v) => typeof v === "number");
      out.targetLufs = r1(goal);
      if (levels.length > 1) out.spreadLu = r1(Math.max(...levels) - Math.min(...levels));
      if (out.lines.length > 80) { out.linesOmitted = out.lines.length - 80; out.lines = out.lines.slice(0, 80); }
      return out;
    };

    const reframe = async (id) => {
      const l = await pm.layers.get(id);
      if (l.type !== "video" && l.type !== "image") fail(`${l.name} is a ${l.type} layer; reframe fills the frame with a video or image clip.`);
      const s = call("get_project_state", { layerLimit: 1, propertyLimit: 1, keyframeLimit: 0, cueLimit: 0 }).composition;
      const [W, H] = [s.width, s.height];
      const scale = fillScale(l.content, W, H);
      await edit([
        { type: "set_property", target: id, path: "position.x", value: W / 2, mode: "static" },
        { type: "set_property", target: id, path: "position.y", value: H / 2, mode: "static" },
        { type: "set_property", target: id, path: "scale.x", value: scale, mode: "static" },
        { type: "set_property", target: id, path: "scale.y", value: scale, mode: "static" },
      ]);
    };

    // Reframing that respects the picture (w252: a 9:16 fill of a 16:9
    // interview cut its burnt-in subtitles, a name banner and a location
    // tag in half, kept one framing across nine camera changes, and our
    // captions landed on the subtitles). Per shot: the speaker's face placed
    // (centred, eyes about a third down), every line of text drawn into the
    // footage and every graphic over it either wholly in frame or wholly out
    // (zoomed past the fill when that keeps it out), a pan followed with
    // keyframes; a punch-in is a fixed zoom on top of its shot's framing.
    const REFRAME_MAX_ZOOM = 1.75, REFRAME_EYES = 0.34, REFRAME_TRACK = 0.18, REFRAME_STATE = "__reframe";
    // A shot change: between two frames a step apart the picture's 8×8
    // grid changes in a spike, well over the steps either side (a camera
    // change in the same room and light moves it about 0.1 against 0.001
    // for a talking head; a pan rises over several steps, not one), or by
    // SHOT_CHANGE whatever the neighbours.
    const SHOT_STEP = 0.25, SHOT_CHANGE = 0.25, SHOT_SPIKE = 0.035, SHOT_OVER = 4;
    const reframeState = () => {
      if (!REFRAME.memo) { const v = safeStateGet(REFRAME_STATE); REFRAME.memo = isObj(v) ? v : { reads: [], shots: [], graphics: [], plans: [] }; }
      return REFRAME.memo;
    };
    const keepReframe = (st) => {
      st.reads = st.reads.slice(-160); st.shots = st.shots.slice(-24); st.graphics = st.graphics.slice(-12); st.plans = st.plans.slice(-400);
      REFRAME.memo = st;
      REFRAME.dirty = true;
    };
    const flushReframe = () => {
      if (REFRAME.dirty && REFRAME.memo) safeStateSet(REFRAME_STATE, REFRAME.memo);
      REFRAME.dirty = false;
    };
    // Shot boundaries (source seconds) inside [a, b]: the programme's own
    // when pm.media.structure gives them, else where the picture changes
    // wholesale between frames SHOT_STEP apart, refined to the frame.
    const shotsIn = async (asset, a, b, fps) => {
      const st = reframeState();
      const hit = st.shots.find((s) => s.asset === asset && s.span[0] <= a + 1e-3 && s.span[1] >= b - 1e-3);
      if (hit) return hit.cuts.filter((t) => t > a && t < b);
      // The programme structure's shot boundaries (hard cuts, dissolves,
      // fades: pm.media.structure's read), with the cuts found here to the
      // frame; a boundary within 0.3 s of one found here is that one.
      let structural = [];
      try {
        const r = await parallel("sample_media_frames", { assetId: asset, structure: true, start: Math.max(0, a), end: b });
        structural = (r.boundaries ?? []).map((x) => (x.start + x.end) / 2).filter((t) => t > a && t < b);
      } catch { structural = []; }
      let cuts = null;
      if (!cuts) {
        cuts = [];
        const steps = [];
        for (let t = Math.max(0, a); t + SHOT_STEP <= b + 1e-6; t += SHOT_STEP) steps.push([Number(t.toFixed(3)), Number((t + SHOT_STEP).toFixed(3))]);
        const changes = [];
        for (let k = 0; k < steps.length; k += 64) {
          const part = steps.slice(k, k + 64);
          try {
            const r = await parallel("sample_media_frames", { assetId: asset, compare: part });
            (r.compare ?? []).forEach((c) => changes.push(c.change));
          } catch { break; }
        }
        const changed = steps.filter((_, i) => {
          const c = changes[i];
          if (typeof c !== "number") return false;
          const side = Math.max(changes[i - 1] ?? 0, changes[i + 1] ?? 0, 0.002);
          return c >= SHOT_CHANGE || (c >= SHOT_SPIKE && c >= SHOT_OVER * side);
        });
        // Each changed step to its frame: the pair of neighbouring frames
        // that changes most.
        const f = 1 / (fps || 25);
        for (let k = 0; k < changed.length; k += 4) {
          const group = changed.slice(k, k + 4);
          const pairs = group.flatMap(([x, y]) => { const out = []; for (let t = x; t < y - 1e-6; t += f) out.push([Number(t.toFixed(4)), Number((t + f).toFixed(4))]); return out; }).slice(0, 64);
          try {
            const r = await parallel("sample_media_frames", { assetId: asset, compare: pairs });
            for (const [x, y] of group) {
              const mine = (r.compare ?? []).filter((c) => c.from >= x - 1e-6 && c.to <= y + 1e-6);
              const best = mine.reduce((m, c) => (!m || c.change > m.change ? c : m), null);
              if (best) cuts.push(Number(best.to.toFixed(3)));
            }
          } catch { for (const [, y] of group) cuts.push(y); }
        }
      }
      for (const t of structural) if (!cuts.some((c) => Math.abs(c - t) < 0.3)) cuts.push(Number(t.toFixed(3)));
      cuts = [...new Set(cuts)].sort((x, y) => x - y);
      st.shots = st.shots.filter((s) => !(s.asset === asset && s.span[0] >= a - 1e-3 && s.span[1] <= b + 1e-3));
      st.shots.push({ asset, span: [a, b], cuts });
      keepReframe(st);
      return cuts.filter((t) => t > a && t < b);
    };
    // What a stretch of footage holds (source seconds): per sampled frame
    // its faces and lines of drawn-in text, kept by asset and range.
    const pictureRead = async (asset, a, b, count = 6) => {
      const st = reframeState();
      const key = `${asset}|${a.toFixed(2)}|${b.toFixed(2)}|${count}`;
      const hit = st.reads.find((r) => r.key === key);
      if (hit) return hit;
      const n = Math.max(1, Math.min(8, count));
      const times = n === 1 ? [(a + b) / 2] : Array.from({ length: n }, (_, i) => Number((a + ((i + 0.5) * (b - a)) / n).toFixed(3)));
      let r = null;
      try { r = await parallel("sample_media_frames", { assetId: asset, times, layout: true, quality: "medium" }); } catch { r = null; }
      const read = { key, asset, span: [a, b], frames: (r?.frames ?? []).map((f) => ({ t: f.source, faces: f.faces ?? [], bodies: f.bodies ?? [], text: f.text ?? [] })), graphics: r?.graphics ?? [] };
      st.reads.push(read);
      keepReframe(st);
      return read;
    };
    // Graphics over the whole media (a logo, a tag's icon): read across its
    // length, where the picture changes most.
    // Also the bands where its text changes frame to frame across its
    // length (subtitles): a short shot that sampled one cue still knows a
    // line there can run wider (`bands`, [y0, y1]).
    const mediaGraphics = async (asset, o = {}) => {
      const st = reframeState();
      let hit = st.graphics.find((g) => g.asset === asset);
      if (!hit) {
        const dur = media().find((m) => m.id === asset)?.duration ?? null;
        let boxes = [], bands = [];
        if (dur) {
          try {
            // Sixteen frames across its length, in two reads.
            const step = dur / 16;
            const reads = await Promise.all([0, 1].map((k) => parallel("sample_media_frames", { assetId: asset, times: Array.from({ length: 8 }, (_, i) => Number(((2 * i + k + 0.5) * step).toFixed(3))), layout: true, quality: "medium" })));
            boxes = reads[0].graphics ?? [];
            const frames = reads.flatMap((r) => r.frames ?? []).map((f) => ({ t: f.source, faces: f.faces ?? [], text: f.text ?? [] }));
            // A band read from one-line cues reaches a line higher for a
            // two-line one.
            bands = textPlaces(frames, frames.flatMap((f) => f.faces)).filter((p) => p.changing).map((p) => { const h = p.box[3] - p.box[1]; return [Math.max(0, p.box[1] - (h < 0.08 ? h : 0)), p.box[3], p.reach]; });
          } catch { boxes = []; }
        }
        hit = { asset, boxes, bands };
        st.graphics.push(hit);
        keepReframe(st);
      }
      return o.bands ? hit.bands ?? [] : hit.boxes;
    };
    const area = (r) => Math.max(0, r[2] - r[0]) * Math.max(0, r[3] - r[1]);
    const meet = (p, q) => [Math.max(p[0], q[0]), Math.max(p[1], q[1]), Math.min(p[2], q[2]), Math.min(p[3], q[3])];
    // Lines of drawn-in text across a shot's frames, one box per place
    // (a subtitle's lines vary in width cue to cue: their union), padded to
    // the plate a banner draws behind its words.
    const textPlaces = (frames, faces) => {
      const places = [];
      for (const f of frames) for (const r of f.text) {
        const hgt = r[3] - r[1];
        if (hgt <= 0 || hgt > 0.25) continue;
        // Text inside a face is the face (a detector's stray hit).
        if (faces.some((q) => area(meet(r, q)) > 0.5 * area(r))) continue;
        const p = places.find((x) => {
          const ov = Math.min(x.box[3], r[3]) - Math.max(x.box[1], r[1]);
          return ov > 0.5 * Math.min(hgt, x.box[3] - x.box[1]) && r[0] < x.box[2] + 0.05 && x.box[0] < r[2] + 0.05;
        });
        if (p) { p.box = [Math.min(p.box[0], r[0]), Math.min(p.box[1], r[1]), Math.max(p.box[2], r[2]), Math.max(p.box[3], r[3])]; p.seen.add(f.t); const e = p.ext.get(f.t); p.ext.set(f.t, e ? [Math.min(e[0], r[0]), Math.max(e[1], r[2])] : [r[0], r[2]]); }
        else places.push({ box: [...r], seen: new Set([f.t]), ext: new Map([[f.t, [r[0], r[2]]]]) });
      }
      // Lines stacked one over the other (two subtitle lines, a banner's
      // name and title) are one block.
      // How a place's width moves across the frames: a subtitle line
      // changes cue by cue; a logo's or badge's text holds its extent.
      const swing = (pl) => { const ws = [...pl.ext.values()].map((e) => e[1] - e[0]); return ws.length >= 2 ? Math.max(...ws) - Math.min(...ws) : null; };
      const unlike = (a, b) => { const [x, y] = [swing(a), swing(b)]; return x !== null && y !== null && ((x > 0.05 && y < 0.01) || (y > 0.05 && x < 0.01)); };
      let merged = true;
      while (merged) {
        merged = false;
        for (let i = 0; i < places.length && !merged; i++) for (let j = i + 1; j < places.length && !merged; j++) {
          // Subtitles over a logo or badge are not one block (w263: a
          // podcast card's cues merged with its logo and badge).
          if (unlike(places[i], places[j])) continue;
          const [p, q] = [places[i].box, places[j].box];
          const lh = Math.max(p[3] - p[1], q[3] - q[1]);
          const gapY = Math.max(q[1] - p[3], p[1] - q[3]);
          const ovX = Math.min(p[2], q[2]) - Math.max(p[0], q[0]);
          const both = [...places[i].seen].filter((t) => places[j].seen.has(t)).length;
          const either = new Set([...places[i].seen, ...places[j].seen]).size;
          // Lines of one block: stacked in the same frames, or set on one
          // alignment (subtitle lines share their centre whatever the cue;
          // a banner's lines their left edge), not a banner that shows over
          // the subtitles for a while.
          const aligned = Math.abs((p[0] + p[2]) / 2 - (q[0] + q[2]) / 2) < 0.06 || Math.abs(p[0] - q[0]) < 0.025 || Math.abs(p[2] - q[2]) < 0.025;
          if (gapY < 0.8 * lh && ovX > 0.3 * Math.min(p[2] - p[0], q[2] - q[0]) && (both >= 0.8 * either || aligned)) {
            places[i].box = [Math.min(p[0], q[0]), Math.min(p[1], q[1]), Math.max(p[2], q[2]), Math.max(p[3], q[3])];
            for (const t of places[j].seen) places[i].seen.add(t);
            for (const [t, e] of places[j].ext) { const m = places[i].ext.get(t); places[i].ext.set(t, m ? [Math.min(m[0], e[0]), Math.max(m[1], e[1])] : e); }
            places.splice(j, 1);
            merged = true;
          }
        }
      }
      return places.map((p) => {
        const lh = Math.min(0.08, p.box[3] - p.box[1]);
        const pad = Math.min(0.03, lh * 0.35);
        // Text whose lines change width frame to frame (subtitles: each cue
        // its own length) can run wider in a frame never sampled (w252: a
        // longer cue showed at a reel's edge): it is taken to run the
        // frame's width, so a framing keeps it out by its height.
        // The block's extent frame by frame (a banner's lines differ in
        // width, but the banner is the same every frame).
        const exts = [...p.ext.values()], ws = exts.map((e) => e[1] - e[0]), xs = exts.map((e) => e[0]);
        // Captions sit by the frame's top or bottom; text in the picture
        // (a badge, a shirt) that jitters isn't taken for them.
        const cy = (p.box[1] + p.box[3]) / 2;
        // Centred subtitles anywhere in the frame (w263: a podcast card's
        // cues sat mid-frame): each cue its own width on one centre.
        const cs = exts.map((e) => (e[0] + e[1]) / 2);
        const centred = ws.length >= 3 && Math.max(...ws) - Math.min(...ws) > 0.05 && Math.max(...cs) - Math.min(...cs) < 0.012;
        const changing = ws.length >= 2 && (((cy > 0.65 || cy < 0.25) && (Math.max(...ws) - Math.min(...ws) > 0.02 || Math.max(...xs) - Math.min(...xs) > 0.008)) || centred);
        const box = changing ? [0, p.box[1], 1, p.box[3]] : p.box;
        // Where its lines were seen across (a cover blurs that, not the
        // frame's width: w263, a cue cover blurred the logo beside it).
        const reach = [Math.min(...exts.map((e) => e[0])), Math.max(...exts.map((e) => e[1]))];
        return { box: [Math.max(0, box[0] - pad), Math.max(0, box[1] - pad), Math.min(1, box[2] + pad), Math.min(1, box[3] + pad)], share: p.seen.size / Math.max(1, frames.length), ...(changing ? { changing: true, reach } : {}) };
      });
    };
    // A text box in a subtitle band [y0, y1], or a line's height over it.
    const nearBand = (box, [y0, y1]) => box[3] > y0 - (box[3] - box[1]) && box[1] < y1;
    // Whether each frame shows a place's text.
    const presenceOf = (frames, place) => frames.map((f) => f.text.some((r) => area(meet(r, place.box)) > 0.4 * area(r)));
    // Where text that comes and goes inside a shot (a name banner over the
    // subtitles) comes on or goes off, so each stretch is framed for what
    // it shows: each change between two sampled frames is narrowed twice
    // by reading frames between them, and kept only when the text stays on
    // (or off) from there (a subtitle's gap between cues flickers: no
    // change). Source seconds; none closer than a second to the edges.
    const textBoundaries = async (asset, a, b) => {
      if (b - a < 3) return [];
      const read = await pictureRead(asset, a, b, 8);
      const frames = [...read.frames].sort((x, y) => x.t - y.t);
      const bands = await mediaGraphics(asset, { bands: true });
      // Subtitles come and go cue by cue: they never change the framing.
      const places = textPlaces(frames, frames.flatMap((f) => f.faces)).filter((p) => p.share >= 0.1 && p.share <= 0.85 && !p.changing && !bands.some((b) => nearBand(p.box, b)));
      const out = [];
      for (const place of places) {
        const pres = presenceOf(frames, place);
        for (let i = 0; i + 1 < frames.length; i++) {
          if (pres[i] === pres[i + 1]) continue;
          let [lo, hi] = [frames[i].t, frames[i + 1].t];
          const from = pres[i];
          let ok = true;
          for (let round = 0; round < 2 && ok; round++) {
            const r = await pictureRead(asset, lo, hi, 6);
            const fr = [...r.frames].sort((x, y) => x.t - y.t);
            const pp = presenceOf(fr, place);
            const seq = [from, ...pp, !from];
            if (seq.slice(1).filter((v, k) => v !== seq[k]).length > 1) { ok = false; break; }
            const k = pp.findIndex((v) => v !== from);
            if (k < 0) lo = fr[fr.length - 1]?.t ?? lo;
            else { if (k > 0) lo = fr[k - 1].t; hi = fr[k].t; }
          }
          if (ok) out.push(Number(((lo + hi) / 2).toFixed(3)));
        }
      }
      return [...new Set(out)].sort((x, y) => x - y).filter((t, k, all) => t > a + 1 && t < b - 1 && (k === 0 || t - all[k - 1] > 0.5));
    };
    // Where a change the shot finder took for a camera change is a banner
    // or a caption coming on or going off over the same camera (the face
    // holds still across it), the frames where it animates in or out
    // (w260: a name banner wiping in over 0.3 s showed half, cut off at the
    // frame's edge, at the framing of the shot before). Read per time, frame
    // by frame, by how light the picture is under the text: the change
    // moves to where the banner starts coming on (or has gone), so those
    // frames take the framing that keeps it out.
    const OVERLAY_WINDOW = 1;
    const overlayEdges = async (asset, cuts, fps) => {
      const out = [...cuts];
      const big = (fs) => fs.flatMap((f) => (f.faces.length ? [[...f.faces].sort((p, q) => area(q) - area(p))[0]] : []));
      for (let i = 0; i < out.length; i++) {
        const t = cuts[i];
        const prev = i > 0 ? out[i - 1] : -Infinity, next = i + 1 < cuts.length ? cuts[i + 1] : Infinity;
        const lo = Math.max(0, prev + 2 / fps, t - OVERLAY_WINDOW), hi = Math.min(next - 2 / fps, t + OVERLAY_WINDOW);
        if (t - lo < 2 / fps || hi - t < 2 / fps) continue;
        const [pa, pb] = await Promise.all([pictureRead(asset, lo, t - 0.5 / fps, 4), pictureRead(asset, t + 0.5 / fps, hi, 4)]);
        const [fa, fb] = [big(pa.frames), big(pb.frames)];
        if (!fa.length || !fb.length) continue;
        const mid = (fs) => [0, 1, 2, 3].map((k) => fs.map((r) => r[k]).sort((x, y) => x - y)[fs.length >> 1]);
        const [qa, qb] = [mid(fa), mid(fb)];
        const w = Math.max(qa[2] - qa[0], qb[2] - qb[0]);
        if (Math.abs((qa[0] + qa[2]) / 2 - (qb[0] + qb[2]) / 2) > 0.25 * w || Math.abs((qa[1] + qa[3]) / 2 - (qb[1] + qb[3]) / 2) > 0.25 * w || Math.abs((qa[2] - qa[0]) - (qb[2] - qb[0])) > 0.2 * w) continue;
        // Text read on most frames of one side and on few of the other
        // (the frames just before a change may catch it coming on).
        const placesOf = (r) => textPlaces(r.frames, r.frames.flatMap((f) => f.faces));
        const [ta, tb] = [placesOf(pa), placesOf(pb)];
        const only = (xs, ys) => xs.filter((p) => p.share >= 0.75 && (ys.find((q) => area(meet(p.box, q.box)) > 0.3 * Math.min(area(p.box), area(q.box)))?.share ?? 0) <= 0.5);
        const coming = only(tb, ta), going = only(ta, tb);
        const side = coming.length ? { places: coming, on: true } : going.length ? { places: going, on: false } : null;
        if (!side) continue;
        // Its plate reaches past the words, and a wipe comes from the edge:
        // read to the frame's nearer side.
        const u = side.places.reduce((m, p) => [Math.min(m[0], p.box[0]), Math.min(m[1], p.box[1]), Math.max(m[2], p.box[2]), Math.max(m[3], p.box[3])], [1, 1, 0, 0]);
        if (u[0] < 1 - u[2]) u[0] = 0; else u[2] = 1;
        // Eight frames a read (the tool's most), narrowed three times to
        // under a frame: where the picture under the text first leaves how
        // it was before (coming on), or settles to how it is after (gone).
        const under = async (x, y) => {
          const times = Array.from({ length: 8 }, (_, k) => Number((x + ((y - x) * k) / 7).toFixed(4)));
          let r = null;
          try { r = await parallel("sample_media_frames", { assetId: asset, times, luma: [u] }); } catch { r = null; }
          return (r?.frames ?? []).map((f) => ({ t: f.source, v: f.regions?.[0]?.mean })).filter((f) => typeof f.v === "number").sort((p, q) => p.t - q.t);
        };
        let seq = await under(lo, hi);
        if (seq.length < 3) continue;
        const [pre, post] = [seq[0].v, seq[seq.length - 1].v];
        const step = Math.abs(post - pre);
        if (step < 0.02) continue;
        // Its first sliver counts (a wipe shows from its first frame);
        // under that, compression and the speaker's movement.
        const near = (v, to) => Math.abs(v - to) <= Math.max(0.005, 0.04 * step);
        const first = (xs) => (side.on ? xs.findIndex((f) => !near(f.v, pre)) : xs.findIndex((f, j) => xs.slice(j).every((g) => near(g.v, post))));
        let at = null;
        for (let round = 0; round < 3; round++) {
          const k = first(seq);
          if (k < 0) { at = null; break; }
          at = seq[k].t;
          if (k === 0 || seq[k].t - seq[k - 1].t < 0.5 / fps) break;
          const finer = await under(seq[k - 1].t, seq[k].t);
          if (finer.length < 3) break;
          seq = finer;
        }
        if (at === null) continue;
        // On the frame that shows it: coming on, the frame it starts in;
        // gone, the first whole frame after.
        const onFrame = (side.on ? Math.floor(at * fps + 1e-6) : Math.ceil(at * fps - 1e-6)) / fps;
        if (Math.abs(onFrame - t) >= 0.5 / fps && onFrame > prev + 2 / fps && onFrame < next - 2 / fps) out[i] = Number(onFrame.toFixed(3));
      }
      return out;
    };
    // The face a shot is about: the one that is biggest across its frames
    // (present more often breaks ties), per frame where it is.
    // A frame where no face is found but a person is (w260: a speaker
    // turned side-on was left half out of frame): the head at the top of
    // their upper body stands for the face.
    const headOf = (b) => { const w = b[2] - b[0], h = b[3] - b[1], hw = 0.5 * w; return [b[0] + (w - hw) / 2, b[1], b[0] + (w + hw) / 2, b[1] + Math.min(0.4 * h, 1.2 * hw)]; };
    const subjectTrack = (frames) => {
      const tracks = [];
      for (const f of frames) for (const r of f.faces.length ? f.faces : (f.bodies ?? []).map(headOf)) {
        const c = [(r[0] + r[2]) / 2, (r[1] + r[3]) / 2], w = r[2] - r[0];
        const t = tracks.find((x) => { const l = x.at[x.at.length - 1]; return Math.abs(l.c[0] - c[0]) < 1.5 * Math.max(w, l.w) && Math.abs(l.c[1] - c[1]) < 1.5 * Math.max(w, l.w) && l.t !== f.t; });
        const at = { t: f.t, r, c, w };
        if (t) t.at.push(at); else tracks.push({ at: [at] });
      }
      return tracks.sort((x, y) => y.at.reduce((m, a) => m + area(a.r), 0) - x.at.reduce((m, a) => m + area(a.r), 0))[0]?.at ?? [];
    };
    // The best window for one framing: the picture's crop (source
    // fractions) at a zoom past the fill, its centre, and what it costs.
    // `zoom` fixed (a punch-in on its shot's framing) or searched up to
    // REFRAME_MAX_ZOOM; `cu`, `cv` fixed keep a place (a pan's height).
    const solveWindow = ({ W, H, vw, vh, face, places, graphics, zoom, cu: cuFixed, cv: cvFixed, prefer }) => {
      const s0 = Math.max(W / vw, H / vh);
      const zooms = zoom ? [zoom] : Array.from({ length: Math.round((REFRAME_MAX_ZOOM - 1) / 0.04) + 1 }, (_, i) => 1 + i * 0.04);
      const keep = [...places.map((p) => ({ box: p.box, weight: 40, kind: "text" })), ...graphics.map((b) => ({ box: b, weight: 25, kind: "graphic" }))];
      let best = null;
      for (const z of zooms) {
        const s = s0 * z, cw = Math.min(1, W / (vw * s)), ch = Math.min(1, H / (vh * s));
        const us = cuFixed !== undefined ? [Math.min(1 - cw / 2, Math.max(cw / 2, cuFixed))] : cw >= 1 - 1e-9 ? [0.5] : Array.from({ length: 49 }, (_, i) => cw / 2 + ((1 - cw) * i) / 48);
        const vs = cvFixed !== undefined ? [Math.min(1 - ch / 2, Math.max(ch / 2, cvFixed))] : ch >= 1 - 1e-9 ? [0.5] : Array.from({ length: 25 }, (_, i) => ch / 2 + ((1 - ch) * i) / 24);
        for (const cu of us) for (const cv of vs) {
          const win = [cu - cw / 2, cv - ch / 2, cu + cw / 2, cv + ch / 2];
          let cost = 0.9 * (z - 1), headIn = true;
          const cuts = [];
          for (const k of keep) {
            const inside = area(meet(k.box, win));
            const whole = area(k.box);
            if (whole <= 0 || inside <= 1e-9) continue;
            // Wholly in, clear of the frame's edge by a little.
            const e = 0.01;
            if (k.box[0] >= win[0] + e * cw && k.box[2] <= win[2] - e * cw && k.box[1] >= win[1] + e * ch && k.box[3] <= win[3] - e * ch) continue;
            const part = inside / whole;
            cost += k.weight * (0.25 + Math.min(part, 1 - part));
            cuts.push(k);
          }
          if (face) {
            const fx = (face[0] + face[2]) / 2, eyes = face[1] + 0.42 * (face[3] - face[1]);
            const ex = (fx - cu) / cw, ey = (eyes - win[1]) / ch - REFRAME_EYES;
            cost += 4 * ex * ex + 3 * ey * ey;
            // The whole face in frame, and the head around it (hair, chin:
            // w252's close-ups cut the top of the head).
            const fin = area(meet(face, win)) / Math.max(1e-9, area(face));
            if (fin < 0.999) cost += 30 * (1 - fin) + 2;
            const fw = face[2] - face[0], fh = face[3] - face[1];
            const head = [Math.max(0, face[0] - 0.2 * fw), Math.max(0, face[1] - 0.8 * fh), Math.min(1, face[2] + 0.2 * fw), Math.min(1, face[3] + 0.15 * fh)];
            headIn = area(meet(head, win)) >= 0.995 * area(head);
            if (!headIn) cost += 8 * (1 - area(meet(head, win)) / Math.max(1e-9, area(head))) + 1;
          } else cost += 0.5 * ((cu - (prefer?.[0] ?? 0.5)) / cw) ** 2;
          if (!best || cost < best.cost - 1e-9) best = { cost, zoom: z, scale: s, cu, cv, cw, ch, cuts, headIn };
        }
      }
      return best;
    };
    // A window as the clip's transform (percent scale, centre position).
    const windowTransform = (w, W, H, vw, vh) => {
      const PW = vw * w.scale, PH = vh * w.scale;
      return { scale: Number((100 * w.scale).toFixed(3)), x: Number((W / 2 - (w.cu - 0.5) * PW).toFixed(2)), y: Number((H / 2 - (w.cv - 0.5) * PH).toFixed(2)) };
    };
    // Under a camera that never moves, bits of the room (a picture frame, a
    // shelf) stay put just like a logo does, and framing round them dropped
    // punch-ins and pushed the speaker off centre. A logo sits by an edge.
    const overlaid = (g) => {
      const x = (g[0] + g[2]) / 2, y = (g[1] + g[3]) / 2;
      return area(g) >= 0.001 && Math.min(x, 1 - x, y, 1 - y) < 0.17;
    };
    // The plan for one shot: its window at the fill's zoom (and for a pan,
    // where it goes frame to frame), from what its frames hold.
    const shotPlan = async (asset, a, b, W, H, vw, vh, extraGraphics) => {
      const read = await pictureRead(asset, a, b, b - a > 4 ? 8 : b - a > 1.5 ? 6 : 3);
      const track = subjectTrack(read.frames);
      const faces = read.frames.flatMap((f) => f.faces);
      const bands = await mediaGraphics(asset, { bands: true });
      // The media's subtitles can show in any shot (w252: a shot whose
      // frames read none of them played one): each band where its text
      // changes is there in every shot, the frame's width, and a line in it
      // or just over it runs the frame's width too.
      const places = textPlaces(read.frames, faces).map((p) => {
        const b = p.changing ? null : bands.find((x) => nearBand(p.box, x));
        // `beside`: by the band but off where its cues run (a logo next to
        // the subtitles): kept out of framing like a cue, never covered.
        return b ? { ...p, box: [0, p.box[1], 1, p.box[3]], changing: true, reach: p.reach ?? [p.box[0], p.box[2]], ...(b[2] && (p.box[2] < b[2][0] || p.box[0] > b[2][1]) ? { beside: true } : {}) } : p;
      });
      for (const [y0, y1, reach] of bands) if (!places.some((p) => p.changing && p.box[1] <= y0 + 1e-3 && p.box[3] >= y1 - 1e-3)) places.push({ box: [0, y0, 1, y1], share: 1, changing: true, band: true, ...(reach ? { reach } : {}) });
      const graphics = [];
      for (const g of [...read.graphics, ...extraGraphics]) {
        if (!overlaid(g) || places.some((p) => area(meet(p.box, g)) > 0.6 * area(g))) continue;
        const same = graphics.find((h) => area(meet(h, g)) > 0.5 * Math.min(area(h), area(g)));
        if (same) Object.assign(same, [Math.min(same[0], g[0]), Math.min(same[1], g[1]), Math.max(same[2], g[2]), Math.max(same[3], g[3])]);
        else graphics.push([...g]);
      }
      const union = track.length ? [Math.min(...track.map((x) => x.r[0])), Math.min(...track.map((x) => x.r[1])), Math.max(...track.map((x) => x.r[2])), Math.max(...track.map((x) => x.r[3]))] : null;
      // A face that moves across the shot (a pan, the speaker leaning) is
      // followed: the window for its typical place, then per frame.
      const median = (xs) => { const y = [...xs].sort((p, q) => p - q); return y[Math.floor(y.length / 2)]; };
      const typical = track.length ? (() => { const w = median(track.map((x) => x.r[2] - x.r[0])), h = median(track.map((x) => x.r[3] - x.r[1])), cx = median(track.map((x) => x.c[0])), cy = median(track.map((x) => x.c[1])); return [cx - w / 2, cy - h / 2, cx + w / 2, cy + h / 2]; })() : null;
      const base = solveWindow({ W, H, vw, vh, face: typical, places, graphics });
      const spread = track.length >= 3 ? Math.max(...track.map((x) => x.c[0])) - Math.min(...track.map((x) => x.c[0])) : 0;
      let follow = null;
      if (base && spread > REFRAME_TRACK * base.cw) {
        const pts = track.map((x) => ({ t: x.t, w: solveWindow({ W, H, vw, vh, face: x.r, places, graphics, zoom: base.zoom, cv: base.cv }) })).filter((x) => x.w);
        // Smoothed (a running mean of three), so the move eases like a camera.
        const cus = pts.map((x, i) => median([pts[Math.max(0, i - 1)].w.cu, x.w.cu, pts[Math.min(pts.length - 1, i + 1)].w.cu]));
        const sm = cus.map((c, i) => (cus[Math.max(0, i - 1)] + c + cus[Math.min(cus.length - 1, i + 1)]) / 3);
        follow = pts.map((x, i) => ({ t: x.t, cu: sm[i] }));
      }
      return { span: [a, b], base, follow, face: typical, union, places, graphics, faces: track.length, read: read.frames.length };
    };
    // Frame video clips per shot (see pm.reframe.clips). `levels`: a zoom
    // per piece id (a punch-in, 1.12) laid on its shot's framing.
    const reframeClips = async (ids, o = {}) => {
      fillsHeld++;
      try { return await reframeClipsNow(ids, o); } finally { fillsHeld--; flushReframe(); }
    };
    // Fit and blurred fill (w263, r02: a faceless graphic filled at 316%
    // cut its burnt-in subtitles in half): the piece whole in the frame
    // over a blurred copy of itself that fills it. The copy has no sound
    // and follows its piece; reframing finds it by the reframe state.
    const fillsOf = (st) => (st.fills ??= []);
    const isFill = (id) => fillsOf(reframeState()).some((f) => f.fill === id);
    const coversOf = (st) => (st.covers ??= []);
    const dropFill = async (st, comp, piece) => {
      const mine = fillsOf(st).filter((f) => f.comp === comp && f.piece === piece);
      const live = new Set(strips().map((x) => x.id));
      const gone = mine.map((f) => f.fill).filter((id) => live.has(id));
      if (gone.length) await one({ type: "delete_layers", targets: gone });
      st.fills = fillsOf(st).filter((f) => !(f.comp === comp && f.piece === piece));
    };
    const fillBehind = async (st, comp, x, W, H, vw, vh) => {
      const live = strips();
      let fill = fillsOf(st).find((f) => f.comp === comp && f.piece === x.id && live.some((y) => y.id === f.fill))?.fill ?? null;
      if (!fill) {
        fill = needId((await pm.timeline.duplicate([x.id], { at: x.from }))[0], "reframe: the blurred fill");
        call("edit_layer_strips", { operation: "reorder", layerIds: [fill], anchorId: x.id, placement: "after" });
        const copy = strips().find((y) => y.id === fill);
        if (copy?.embeddedAudio) {
          const sound = video({ operation: "separate_audio", layerId: fill }).audioId;
          if (sound) await one({ type: "delete_layers", targets: [sound] });
        }
        const [d] = await getLayers([fill]);
        await edit([
          ...["position.x", "position.y", "scale.x", "scale.y", "opacity"].map((path) => ({ type: "replace_keyframes", target: fill, path, keyframes: [] })),
          ...(isObj(d.transitions?.in) ? [{ type: "set_transition", layer: fill, edge: "in", transition: null }] : []),
          ...(isObj(d.transitions?.out) ? [{ type: "set_transition", layer: fill, edge: "out", transition: null }] : []),
          { type: "set_layer", target: fill, patch: { name: `${x.name} · blurred fill` } },
          // Marked as its piece's backdrop: no programme clip, so an edit
          // that moves the piece isn't refused for the fill under it.
          { type: "set_content", target: fill, patch: { backdrop: x.id } },
        ], "Reframe: blurred fill");
        await pm.effects.add(fill, "blur", { amount: Math.round(Math.min(W, H) * 0.045) });
        st.fills = [...fillsOf(st).filter((f) => !(f.comp === comp && f.piece === x.id)), { comp, piece: x.id, fill }];
      }
      const cover = Number((100 * Math.max(W / vw, H / vh) * 1.06).toFixed(3));
      await edit([
        { type: "set_property", target: fill, path: "scale.x", value: cover, mode: "static" },
        { type: "set_property", target: fill, path: "scale.y", value: cover, mode: "static" },
        { type: "set_property", target: fill, path: "position.x", value: W / 2, mode: "static" },
        { type: "set_property", target: fill, path: "position.y", value: H / 2, mode: "static" },
      ], "Reframe: blurred fill");
      return fill;
    };
    // Each fill plays what its piece plays (a piece trimmed, slipped or
    // moved after framing), and goes with it.
    const syncFills = async (comp) => {
      fillsHeld++;
      try { await syncFillsNow(comp); } finally { fillsHeld--; }
    };
    const syncFillsNow = async (comp) => {
      const st = reframeState();
      const now = strips();
      for (const f of fillsOf(st).filter((x) => x.comp === comp)) {
        const piece = now.find((y) => y.id === f.piece), fill = now.find((y) => y.id === f.fill);
        if (!fill) { st.fills = fillsOf(st).filter((x) => x !== f); continue; }
        if (!piece) { await one({ type: "delete_layers", targets: [f.fill] }); st.fills = fillsOf(st).filter((x) => x !== f); continue; }
        if (Math.abs(piece.from - fill.from) > 1e-4 || Math.abs(piece.duration - fill.duration) > 1e-4) await one({ type: "set_layer", target: fill.id, patch: { from: piece.from, duration: piece.duration } });
        if (typeof piece.sourceIn === "number" && Math.abs((fill.sourceIn ?? 0) - piece.sourceIn) > 1e-4) call("edit_video", { operation: "slip", layerId: fill.id, sourceIn: piece.sourceIn });
      }
      // A piece a later cut or split made of a fitted piece (its framing
      // copied) gets its own fill when its picture leaves the frame bare.
      const mine = fillsOf(st).filter((x) => x.comp === comp);
      if (mine.length) {
        const live = strips();
        const fills = new Set(fillsOf(st).map((x) => x.fill)), filled = new Set(mine.map((x) => x.piece));
        const assets = new Set(live.filter((y) => filled.has(y.id)).map((y) => y.assetId));
        const bare = live.filter((y) => y.type === "video" && assets.has(y.assetId) && !filled.has(y.id) && !fills.has(y.id));
        if (bare.length) {
          const c = openComp();
          const [W, H] = [c.width, c.height];
          const ds = await getLayers(bare.map((y) => y.id));
          for (const [k, y] of bare.entries()) {
            const d = ds[k];
            const [vw, vh] = pictureSize(d.content ?? {}, W, H);
            const prop = (path) => { const q = d.properties.find((r) => r.path === path); return q?.keyframes?.length ? null : q?.value ?? 100; };
            const [sx, sy] = [prop("scale.x"), prop("scale.y")];
            if (sx === null || sy === null || (vw * Math.abs(sx) / 100 >= W - 1 && vh * Math.abs(sy) / 100 >= H - 1)) continue;
            await fillBehind(st, comp, y, W, H, vw, vh);
          }
        }
      }
      keepReframe(st);
    };
    const reframeClipsNow = async (ids, o = {}) => {
      const comp = openComp() ?? fail("No composition is open.");
      const compKey = currentCompId();
      const [W, H] = [comp.width, comp.height];
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
      let all = strips();
      let pieces = (ids ?? all.filter((x) => x.type === "video" && x.assetId).map((x) => x.id)).map((id) => all.find((x) => x.id === id)).filter((x) => x && x.type === "video" && x.assetId && typeof x.sourceIn === "number" && !isFill(x.id));
      if (!pieces.length) return { pieces: [], shots: 0, note: "No video clips with media to frame." };
      const layout = o.layout ?? "auto";
      if (!["auto", "fill", "fit"].includes(layout)) fail(`pm.reframe.clips: layout is "auto" (fill the frame; a shot with no face whose drawn-in text or graphics no fill keeps whole or out is shown whole over a blurred fill), "fill" or "fit"; got ${JSON.stringify(layout)}.`);
      const levels = new Map();
      // A piece's punch-in as it is: its zoom over the fill it had.
      if (o.levels) for (const [k, v] of o.levels) levels.set(k, v);
      else {
        for (const d of await getLayers(pieces.map((x) => x.id))) {
          const sx = d.properties.find((p) => p.path === "scale.x")?.value;
          const fill = fillScale(d.content ?? {}, W, H);
          const st = reframeState();
          const plan = st.plans.find((p) => p.comp === compKey && p.id === d.id);
          const base = plan?.base ?? fill;
          // At most one punch-in's worth (w252: pieces came in punched twice,
          // 1.12², from tighten and a held cut's settling).
          if (typeof sx === "number" && sx > base * 1.015) levels.set(d.id, Number(Math.min(1.15, sx / base).toFixed(3)));
        }
      }
      const report = [], split = [];
      let textSplits = 0;
      const plans = new Map();
      const targets = new Set(pieces.map((x) => x.id));
      const strays = [];
      for (const asset of [...new Set(pieces.map((x) => x.assetId))]) {
        const mineAll = pieces.filter((x) => x.assetId === asset);
        const a = Math.min(...mineAll.map((x) => x.sourceIn)), b = Math.max(...mineAll.map((x) => x.sourceOut ?? x.sourceIn + x.duration * (x.speed ?? 1)));
        const found = o.shots === false ? [] : Array.isArray(o.shots) ? o.shots : await shotsIn(asset, Math.max(0, a - 0.3), b + 0.3, fps);
        // A "shot change" where the camera holds is text coming on or going
        // off: the change moves to where it starts (or ends) animating.
        const shotCuts = o.text === false || Array.isArray(o.shots) ? found : await overlayEdges(asset, found, fps);
        // Each shot also changes framing where text that comes and goes
        // (a name banner) comes on or goes off.
        const textCuts = [];
        if (o.text !== false) {
          const edges = [Math.max(0, a - 0.3), ...shotCuts, b + 0.3];
          for (let i = 0; i + 1 < edges.length; i++) {
            if (!mineAll.some((x) => x.sourceIn < edges[i + 1] && (x.sourceOut ?? x.sourceIn + x.duration * (x.speed ?? 1)) > edges[i])) continue;
            textCuts.push(...(await textBoundaries(asset, edges[i], edges[i + 1])));
          }
        }
        const over = o.graphics === false ? [] : await mediaGraphics(asset);
        const [d0] = await getLayers([mineAll[0].id]);
        const [vw, vh] = pictureSize(d0.content ?? {}, W, H);
        const [lo0, hi0] = [Math.max(0, a - 0.3), b + 0.3];
        const planOf = async (sa, sb) => {
          const [x, y] = [Math.max(sa, lo0), Math.min(sb, hi0)];
          const key = `${asset}|${x.toFixed(3)}|${y.toFixed(3)}`;
          if (!plans.has(key)) plans.set(key, await shotPlan(asset, x, y, W, H, vw, vh, over));
          return plans.get(key);
        };
        // A text change splits only where the two sides need framing that
        // differs (a one-line subtitle cue after a two-line one doesn't).
        const near = (p, q) => !p?.base || !q?.base || (Math.abs(p.base.zoom - q.base.zoom) <= 0.06 && Math.abs(p.base.cu - q.base.cu) <= 0.03 && Math.abs(p.base.cv - q.base.cv) <= 0.03);
        const keptText = [];
        {
          const edges = [lo0, ...shotCuts.filter((t) => t > lo0 && t < hi0), hi0];
          for (let i = 0; i + 1 < edges.length; i++) {
            const es = [edges[i], ...textCuts.filter((t) => t > edges[i] && t < edges[i + 1]), edges[i + 1]];
            let k = 1;
            while (k < es.length - 1) {
              if (near(await planOf(es[k - 1], es[k]), await planOf(es[k], es[k + 1]))) es.splice(k, 1);
              else k++;
            }
            keptText.push(...es.slice(1, -1));
          }
        }
        const cuts = [...shotCuts, ...keptText].sort((x, y) => x - y);
        textSplits += keptText.length;
        // A piece that starts or ends one or two frames across a camera
        // change shows a stray frame of the neighbouring shot (w258: the
        // interviewer graphic, an empty curtain): those frames go, by a
        // ripple trim onto the shot change. Not where the piece beside it
        // plays on from the same frames (nothing strays there). A piece is
        // never left as a one- or two-frame fragment of a shot.
        let mine = mineAll;
        for (const id of mine.map((x) => x.id)) {
          const now = strips();
          const x = now.find((y) => y.id === id);
          if (!x || typeof x.sourceIn !== "number") continue;
          const speed = x.speed ?? 1, out = x.sourceOut ?? x.sourceIn + x.duration * speed, win = 3 * speed / fps;
          const flows = (y, head) => y.id !== x.id && y.assetId === asset && typeof y.sourceIn === "number" && (head
            ? Math.abs(y.end - x.from) < 0.5 / fps && Math.abs((y.sourceOut ?? y.sourceIn + y.duration * (y.speed ?? 1)) - x.sourceIn) < 0.5 * speed / fps
            : Math.abs(y.from - x.end) < 0.5 / fps && Math.abs(y.sourceIn - out) < 0.5 * speed / fps);
          const head = shotCuts.filter((t) => t > x.sourceIn + 1e-4 && t < x.sourceIn + win - 1e-4).pop();
          const tail = shotCuts.find((t) => t < out - 1e-4 && t > out - win + 1e-4);
          const at = (t) => x.from + (t - x.sourceIn) / speed;
          const edge = {};
          if (head !== undefined && !now.some((y) => flows(y, true))) edge.start = Math.ceil(at(head) * fps - 1e-6) / fps;
          if (tail !== undefined && !now.some((y) => flows(y, false))) edge.end = Math.floor(at(tail) * fps + 1e-6) / fps;
          if (!("start" in edge) && !("end" in edge)) continue;
          if ((edge.end ?? x.end) - (edge.start ?? x.from) < 3 / fps - 1e-6) {
            strays.push({ piece: id, at: Number(x.from.toFixed(3)), kept: true, note: `${x.name} is all but ${Math.round(x.duration * fps)} frames of another shot; left as it is.` });
            continue;
          }
          try {
            await pm.timeline.trim(id, edge, { ripple: true, kind: "other", reason: "a stray frame of the neighbouring shot" });
            strays.push({ piece: id, at: Number(x.from.toFixed(3)), ...("start" in edge ? { start: Number(((edge.start - x.from) * fps).toFixed(0)) } : {}), ...("end" in edge ? { end: Number(((x.end - edge.end) * fps).toFixed(0)) } : {}) });
          } catch (e) {
            strays.push({ piece: id, at: Number(x.from.toFixed(3)), kept: true, note: `A stray frame of the neighbouring shot could not be trimmed: ${String(e?.message ?? e).replace(/^.*?Error: /, "")}` });
          }
        }
        if (strays.length) {
          all = strips();
          mine = mine.map((x) => all.find((y) => y.id === x.id)).filter(Boolean);
        }
        // Pieces that cross a shot change are split there (a camera change
        // is a cut in the footage; each side gets its own framing).
        for (const x of mine) {
          const speed = x.speed ?? 1, out = x.sourceOut ?? x.sourceIn + x.duration * speed;
          const inside = cuts.filter((t) => t > x.sourceIn + 2 / fps && t < out - 2 / fps);
          let cur = x.id;
          for (const t of inside) {
            const at = Math.round((x.from + (t - x.sourceIn) / speed) * fps) / fps;
            try {
              const next = await pm.timeline.split(cur, at);
              targets.add(next);
              split.push({ at: Number(at.toFixed(3)), source: Number(t.toFixed(3)) });
              if (levels.has(cur)) levels.set(next, levels.get(cur));
              cur = next;
            } catch { /* a piece too short to split: framed by its middle */ }
          }
        }
        const bounds = [lo0, ...cuts.filter((t) => t > lo0 && t < hi0), hi0];
        all = strips();
        const now = all.filter((x) => targets.has(x.id) && x.assetId === asset && typeof x.sourceIn === "number");
        // "auto" decides by camera shot, not by the pieces a text change
        // split it into (w263: one piece of a podcast card, whose stretch
        // had no text to cut, was cropped into the mic between two shown
        // whole): a faceless shot any piece of which needs showing whole is
        // shown whole throughout.
        const camera = [lo0, ...shotCuts.filter((t) => t > lo0 && t < hi0), hi0];
        const shotOf = (t) => Math.max(0, camera.findIndex((u, i) => i + 1 < camera.length && t >= u && t < camera[i + 1]));
        const wholeShots = new Set();
        if (layout === "auto") {
          for (const x of now) {
            const out = x.sourceOut ?? x.sourceIn + x.duration * (x.speed ?? 1), mid = (x.sourceIn + out) / 2;
            const k = Math.max(0, bounds.findIndex((t, i) => i + 1 < bounds.length && mid >= t && mid < bounds[i + 1]));
            const plan = await planOf(bounds[k], bounds[k + 1] ?? out);
            if (plan.base && !plan.face && plan.base.cuts.length > 0) wholeShots.add(shotOf(mid));
          }
        }
        for (const x of now) {
          const speed = x.speed ?? 1, out = x.sourceOut ?? x.sourceIn + x.duration * speed, mid = (x.sourceIn + out) / 2;
          const k = Math.max(0, bounds.findIndex((t, i) => i + 1 < bounds.length && mid >= t && mid < bounds[i + 1]));
          const plan = await planOf(bounds[k], bounds[k + 1] ?? out);
          if (!plan.base) continue;
          let level = levels.get(x.id) ?? 1;
          let win = plan.base;
          if (level > 1.001) {
            const z = Math.min(REFRAME_MAX_ZOOM * 1.15, plan.base.zoom * level);
            // Zoomed about the face, so it stays where the wide framing has
            // it across the cut (solved again, the face jumped sideways);
            // up or down only when the head doesn't fit there.
            const g = plan.base, f = plan.face, k = g.zoom / z;
            const about = (c, at) => at + (c - at) * k;
            const cu = about(g.cu, f ? (f[0] + f[2]) / 2 : g.cu), cv = about(g.cv, f ? f[1] + 0.42 * (f[3] - f[1]) : g.cv);
            const holds = (w) => w && w.cuts.length <= g.cuts.length && (w.headIn || !g.headIn);
            const same = { W, H, vw, vh, face: f, places: plan.places, graphics: plan.graphics, zoom: z, cu };
            const pinned = solveWindow({ ...same, cv });
            const punched = holds(pinned) ? pinned : solveWindow(same);
            // A punch-in that would cut text or a graphic the shot's framing
            // keeps whole isn't made (the piece keeps its shot's framing).
            if (holds(punched)) win = punched; else level = 1;
          }
          // Shown whole over a blurred fill: asked, or a faceless shot whose
          // text or graphics no fill framing keeps whole or out.
          const fit = layout === "fit" || (layout === "auto" && !plan.face && (win.cuts.length > 0 || wholeShots.has(shotOf(mid))));
          const st0 = reframeState();
          if (fit) {
            level = 1;
            const sf = Math.min(W / vw, H / vh);
            win = { zoom: sf / Math.max(W / vw, H / vh), scale: sf, cu: 0.5, cv: 0.5, cw: 1, ch: 1, cuts: [], headIn: true };
          } else await dropFill(st0, compKey, x.id);
          const tf = windowTransform(win, W, H, vw, vh);
          const fillLayer = fit ? await fillBehind(st0, compKey, x, W, H, vw, vh) : null;
          const commands = [
            { type: "replace_keyframes", target: x.id, path: "position.x", keyframes: [] },
            { type: "replace_keyframes", target: x.id, path: "position.y", keyframes: [] },
            { type: "replace_keyframes", target: x.id, path: "scale.x", keyframes: [] },
            { type: "replace_keyframes", target: x.id, path: "scale.y", keyframes: [] },
            { type: "set_property", target: x.id, path: "scale.x", value: tf.scale, mode: "static" },
            { type: "set_property", target: x.id, path: "scale.y", value: tf.scale, mode: "static" },
            { type: "set_property", target: x.id, path: "position.x", value: tf.x, mode: "static" },
            { type: "set_property", target: x.id, path: "position.y", value: tf.y, mode: "static" },
          ];
          let followed = null;
          if (plan.follow && level <= 1.001 && !fit) {
            const toComp = (t) => x.from + (t - x.sourceIn) / speed;
            const keys = plan.follow.map((f) => ({ time: Number(toComp(f.t).toFixed(3)), value: windowTransform({ ...win, cu: f.cu }, W, H, vw, vh).x }))
              .filter((k) => k.time >= x.from - 0.5 && k.time <= x.from + x.duration + 0.5);
            if (keys.length >= 2 && Math.max(...keys.map((k) => k.value)) - Math.min(...keys.map((k) => k.value)) > 2) {
              commands.push({ type: "replace_keyframes", target: x.id, path: "position.x", keyframes: keys.map((k) => ({ time: Number((k.time - x.from).toFixed(4)), value: k.value, ease: "easeInOut" })) });
              followed = keys.length;
            }
          }
          await edit(commands, "Reframe");
          const st = reframeState();
          st.plans = st.plans.filter((p) => !(p.comp === compKey && p.id === x.id));
          st.plans.push({ comp: compKey, id: x.id, asset, shot: plan.span, base: Number((100 * (fit ? win.scale : plan.base.scale)).toFixed(3)), level, ...(fit ? { layout: "fit" } : {}), places: plan.places.map((p) => p.box), graphics: plan.graphics });
          keepReframe(st);
          // What the frame shows of each block: all of it ("in"), none
          // ("out") or part ("cut": w263, a partial overlap read as whole).
          const frame = [win.cu - win.cw / 2, win.cv - win.ch / 2, win.cu + win.cw / 2, win.cv + win.ch / 2];
          const kept = (k) => { const a = area(k), m = area(meet(k, frame)); return m <= 1e-9 ? "out" : m >= a * 0.995 ? "in" : "cut"; };
          // Burnt-in subtitles covered (coverSubtitles): a blur over each
          // subtitle line the frame shows, for the piece.
          let covered = 0;
          {
            const st = reframeState();
            const old = coversOf(st).filter((c) => c.comp === compKey && c.piece === x.id);
            const live = new Set(strips().map((y) => y.id));
            const stale = old.map((c) => c.layer).filter((id) => live.has(id));
            if (stale.length) await one({ type: "delete_layers", targets: stale });
            st.covers = coversOf(st).filter((c) => !(c.comp === compKey && c.piece === x.id));
            if (o.coverSubtitles) {
              const PW = vw * win.scale, PH = vh * win.scale, left = tf.x - PW / 2, top = tf.y - PH / 2;
              for (const p of plan.places.filter((q) => q.changing && !q.beside && kept(q.box) !== "out")) {
                const pad = (p.box[3] - p.box[1]) * 0.25;
                // The widest cue seen and a fifth more, on its centre: a cue
                // no frame sampled can run a little wider.
                const [r0, r1] = p.reach ?? [p.box[0], p.box[2]];
                const half = ((r1 - r0) / 2) * 1.2, mid = (r0 + r1) / 2;
                const [x0, x1] = [Math.max(p.box[0], mid - half), Math.min(p.box[2], mid + half)];
                const box = [Math.max(0, (left + x0 * PW) / W), Math.max(0, (top + (p.box[1] - pad) * PH) / H), Math.min(1, (left + x1 * PW) / W), Math.min(1, (top + (p.box[3] + pad) * PH) / H)];
                if (!(box[2] > box[0] && box[3] > box[1])) continue;
                const r = await pm.masks.region("blur", { amount: Math.round(Math.min(W, H) * 0.03) }, { shape: "rect", box, feather: Math.round(Math.min(W, H) * 0.01), over: x.id, start: x.from, end: x.end, name: `Burnt-in subtitles covered · ${x.name}` });
                st.covers.push({ comp: compKey, piece: x.id, layer: r.layer });
                covered++;
              }
            }
            keepReframe(st);
          }
          report.push({ id: x.id, at: Number(x.from.toFixed(3)), source: [Number(x.sourceIn.toFixed(3)), Number(out.toFixed(3))], shot: plan.span.map((t) => Number(t.toFixed(3))),
            zoom: Number(win.zoom.toFixed(2)), ...(level > 1.001 ? { punchIn: Math.round(level * 100) } : {}), face: plan.face ? "placed" : "none found",
            text: plan.places.map((p) => kept(p.box)), graphics: plan.graphics.map((g) => kept(g)), ...(followed ? { follow: `${followed} keys follow the face` } : {}),
            ...(fit ? { layout: "fit", fill: fillLayer } : {}), ...(covered ? { subtitlesCovered: covered } : {}),
            ...(win.cuts.length ? { cut: win.cuts.map((k) => k.kind) } : {}) });
        }
      }
      // A dissolve between two pieces whose framing now differs would show
      // both framings at once (w252: ghosting): it becomes a cut.
      const details = new Map((await getLayers(strips().filter((x) => x.type === "video").map((x) => x.id))).map((d) => [d.id, d]));
      const tfOf = (d) => ["scale.x", "position.x", "position.y"].map((p) => { const q = d?.properties.find((y) => y.path === p); return q?.keyframes?.length ? `k${q.keyframes.length}:${q.keyframes[0].value}` : q?.value; });
      const cleared = [];
      const vids = strips().filter((x) => x.type === "video" && !isFill(x.id)).sort((p, q) => p.from - q.from);
      for (let i = 0; i + 1 < vids.length; i++) {
        const [p, q] = [details.get(vids[i].id), details.get(vids[i + 1].id)];
        if (!isObj(p?.transitions?.out)) continue;
        const [tp, tq] = [tfOf(p), tfOf(q)];
        const same = tp.every((v, j) => typeof v === "number" && typeof tq[j] === "number" ? Math.abs(v - tq[j]) <= Math.max(0.5, Math.abs(v) * 0.004) : v === tq[j]);
        if (same) continue;
        await edit([{ type: "set_transition", layer: p.id, edge: "out", transition: null }, ...(isObj(q?.transitions?.in) ? [{ type: "set_transition", layer: q.id, edge: "in", transition: null }] : [])], "Reframe: a cut where the framing changes");
        cleared.push(Number(vids[i + 1].from.toFixed(3)));
      }
      await syncFills(compKey);
      const fits = report.filter((r) => r.layout === "fit").length;
      const used = new Set(report.map((r) => r.shot.join("|"))).size;
      const textOut = report.reduce((n, r) => n + r.text.filter((x) => x === "out").length, 0), textIn = report.reduce((n, r) => n + r.text.filter((x) => x === "in").length, 0);
      const textCut = report.reduce((n, r) => n + r.text.filter((x) => x === "cut").length + r.graphics.filter((x) => x === "cut").length, 0);
      return {
        pieces: report, shots: used, ...(split.length ? { split } : {}), ...(textSplits ? { textChanges: textSplits } : {}), ...(cleared.length ? { dissolvesToCuts: cleared } : {}), ...(strays.length ? { strays } : {}),
        summary: `${report.length} piece${report.length === 1 ? "" : "s"} framed over ${used} shot${used === 1 ? "" : "s"}${textSplits ? ` (${textSplits} where text came on or went off)` : ""}${split.length ? `, ${split.length} split at a camera or text change` : ""}; drawn-in text ${textOut} kept out, ${textIn} kept whole${textCut ? `, ${textCut} could not be kept whole or out (cut by the frame)` : ""}${fits ? `; ${fits} shown whole over a blurred fill` : ""}${report.some((r) => r.follow) ? `; ${report.filter((r) => r.follow).length} follow a moving face` : ""}${cleared.length ? `; ${cleared.length} dissolve${cleared.length === 1 ? "" : "s"} made a cut where the framing changes` : ""}${strays.filter((x) => !x.kept).length ? `; ${strays.filter((x) => !x.kept).length} stray frame${strays.filter((x) => !x.kept).length === 1 ? "" : "s"} of a neighbouring shot trimmed` : ""}${strays.some((x) => x.kept) ? `; ${strays.filter((x) => x.kept).length} stray frame${strays.filter((x) => x.kept).length === 1 ? "" : "s"} left (see strays)` : ""}.`,
      };
    };
    // Drawn-in text and graphics a piece shows, in composition pixels (what
    // captions keep clear of): the reframe plan's, else read from its frames.
    const pieceText = async (x, d, W, H, noRead = false, compKey = currentCompId()) => {
      const st = reframeState();
      const plan = st.plans.find((p) => p.comp === compKey && p.id === x.id);
      let boxes = plan ? [...plan.places, ...plan.graphics] : null;
      if (!boxes && noRead) {
        const out = x.sourceOut ?? x.sourceIn + x.duration * (x.speed ?? 1);
        const read = st.reads.find((r) => r.asset === x.assetId && r.span[0] <= x.sourceIn + 0.05 && r.span[1] >= out - 0.05);
        if (!read) return [];
        boxes = [...textPlaces(read.frames, read.frames.flatMap((f) => f.faces)).map((p) => p.box), ...read.graphics];
      }
      if (!boxes) {
        const out = x.sourceOut ?? x.sourceIn + x.duration * (x.speed ?? 1);
        const read = await pictureRead(x.assetId, x.sourceIn, out, 3);
        const faces = read.frames.flatMap((f) => f.faces);
        boxes = [...textPlaces(read.frames, faces).map((p) => p.box), ...read.graphics];
      }
      const v = (path, dflt) => { const q = d.properties.find((p) => p.path === path)?.value; return typeof q === "number" ? q : dflt; };
      const [px, py, sx, sy] = [v("position.x", W / 2), v("position.y", H / 2), v("scale.x", 100) / 100, v("scale.y", 100) / 100];
      let vw, vh;
      try { [vw, vh] = pictureSize(d.content ?? {}, W, H); } catch { return []; }
      return boxes.map((q) => ({ x0: Math.round(Math.max(0, px + (q[0] - 0.5) * vw * sx)), y0: Math.round(Math.max(0, py + (q[1] - 0.5) * vh * sy)),
        x1: Math.round(Math.min(W, px + (q[2] - 0.5) * vw * sx)), y1: Math.round(Math.min(H, py + (q[3] - 0.5) * vh * sy)) })).filter((q) => q.x1 > q.x0 && q.y1 > q.y0);
    };
    // Room in the composition for an edit that reaches `end` (composition
    // seconds): it grows to the frame that holds it, unless extend: false.
    const roomFor = async (end, o = {}) => {
      const t = call("get_timeline", { limit: 1 });
      const fps = t.fps ?? 30, dur = t.duration ?? 0;
      if (!(end > dur + 0.5 / fps)) return null;
      const to = Math.ceil(end * fps - 1e-6) / fps;
      if (o.extend === false) fail(`That reaches ${Number(end.toFixed(3))} s, past the composition's end (${Number(dur.toFixed(3))} s), and extend: false keeps it.`);
      await one({ type: "set_composition", patch: { duration: Number(to.toFixed(6)) } });
      return { from: Number(dur.toFixed(3)), to: Number(to.toFixed(3)) };
    };
    // A ripple trim: shortening takes the range out as a cut (everything
    // after closes up; kind and reason from the call, else a trim's), and
    // lengthening opens room after the clip by as much, then extends it;
    // the clip's start stays where it is either way.
    const rippleTrim = async (s, e, o) => {
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
      const on = (t) => Math.round(t * fps) / fps;
      const [a, b] = [on(e.start ?? s.from), on(e.end ?? s.end)];
      const say = { kind: o.kind ?? e.kind ?? "other", reason: o.reason ?? e.reason ?? "trimmed (ripple)" };
      const ranges = [];
      if (a > s.from + 1e-6) ranges.push({ start: s.from, end: a, ...say, exact: true });
      if (b < s.end - 1e-6) ranges.push({ start: b, end: s.end, ...say, exact: true });
      let cut = null;
      const grows = Math.max(0, s.from - a) + Math.max(0, b - s.end) > 1e-6;
      // Asked for a change that rounds to none: refused with why (w258: a
      // ripple trim changed nothing and said nothing).
      // Asked within half a frame of where it is: it is there already, and
      // the answer says so (never a silent success that changed nothing).
      if (!ranges.length && !grows) return { start: s.from, end: s.end, ripple: true, unchanged: true, note: `${s.name} already plays ${Number(s.from.toFixed(3))}–${Number(s.end.toFixed(3))} s on the composition's frames (${fps} fps); asked ${e.start ?? s.from}–${e.end ?? s.end} s is within half a frame of it.` };
      if (ranges.length) cut = await cutEdit(ranges);
      // Lengthening: the media before (head) or after (tail) the clip comes
      // back, later layers move on by as much, the start stays.
      const grow = Math.max(0, s.from - a) + Math.max(0, b - s.end);
      let extended = null;
      if (grow > 1e-6) {
        const now = strips().find((x) => x.id === s.id) ?? fail("pm.timeline.trim: the clip is gone after the cut.");
        const speed = now.speed ?? 1;
        const head = Math.max(0, s.from - a);
        if (head > 1e-6 && now.sourceIn - head * speed < -1e-6) fail(`pm.timeline.trim: the media holds only ${Number((now.sourceIn / speed).toFixed(3))} s before the clip's start.`);
        const later = strips().filter((x) => x.id !== now.id && x.from >= now.end - 0.5 / fps && x.type !== "captions");
        extended = await roomFor(Math.max(now.end, ...later.map((x) => x.end)) + grow, o);
        if (later.length) call("edit_layer_strips", { operation: "move", layerIds: later.map((x) => x.id), delta: grow });
        if (head > 1e-6) call("edit_video", { operation: "slip", layerId: now.id, sourceIn: Number((now.sourceIn - head * speed).toFixed(6)) });
        video({ operation: "trim", layerId: now.id, start: now.from, end: on(now.end + grow) });
      }
      const now = strips().find((x) => x.id === s.id);
      return await withReflow({ start: now?.from ?? s.from, end: now?.end ?? b, ripple: true, ...(cut?.cuts ? { cut: { cuts: cut.cuts, removed: cut.removed ?? null } } : {}), ...(grow > 1e-6 ? { opened: Number(grow.toFixed(3)) } : {}), ...(extended ? { extended } : {}) });
    };
    const cutEdit = async (ranges, o) => {
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
      // Every range asked for comes back once: cut, held (with why) or skipped (with why).
      const skipped = [];
      const pieces = noted(ranges, o).flatMap((item) => {
        const parts = unspokenNoted([item], o?.words);
        if (!parts.length) skipped.push({ range: [item.s, item.e], why: "the words kept cover all of it (0.05 s stays around each)" });
        return parts;
      }).filter(({ s, e }) => {
        if (e - s >= 1 / fps) return true;
        skipped.push({ range: [s, e], why: "under one frame once kept off the words around it" });
        return false;
      });
      const all = strips().filter((x) => (x.type === "video" || x.type === "audio") && !x.group && !isFill(x.id));
      const byClip = new Map();
      for (const { s, e, note } of pieces) {
        // Split [s, e] across every overlapping clip along the timeline (e.g.
        // cutting 4-6 s across clips 0-5 and 5-10 cuts 4-5 on the first and
        // 5-6 on the second, leaving nothing behind).
        let pos = s;
        while (pos < e - 1e-6) {
          const covering = all
            .filter((x) => x.from <= pos + 1e-6 && x.end > pos + 1e-6)
            .sort((a, b) => b.index - a.index);
          if (!covering.length) {
            const nextStart = all
              .filter((x) => x.from > pos + 1e-6 && x.from < e - 1e-6)
              .map((x) => x.from)
              .sort((a, b) => a - b)[0];
            if (e - pos >= 1 / fps) skipped.push({ range: [pos, nextStart ?? e], why: "no clip plays here" });
            if (nextStart === undefined) break;
            pos = nextStart;
            continue;
          }
          const chosen = covering[0];
          const segEnd = Math.min(e, chosen.end);
          if (segEnd - pos >= 1 / fps) {
            const entry = byClip.get(chosen.id) ?? { clip: chosen, ranges: [] };
            // Where the range runs on across a clip's edge (framing splits of
            // one take, or the next clip), that edge is no join: everything
            // either side of it goes, so it is cut where it is and only the
            // range's own two edges meet the sound (w258: every split edge
            // was held and a cut across splits removed nothing).
            const runsIn = pos > s + 1e-6, runsOn = segEnd < e - 1e-6;
            const pin = runsIn || runsOn ? { pin: [runsIn || note.pin?.[0] === true, runsOn || note.pin?.[1] === true] } : {};
            entry.ranges.push({ start: pos, end: segEnd, ...note, ...pin });
            byClip.set(chosen.id, entry);
          }
          pos = segEnd;
        }
      }
      let removed = 0, cuts = 0, duration = call("get_timeline", { limit: 1 }).duration ?? 0;
      const clips = [], cutIds = [], snapped = [], held = [], spans = [], edges = [], sameWord = [];
      for (const { clip, ranges: mine } of [...byClip.values()].sort((a, b) => b.clip.from - a.clip.from)) {
        let r;
        try {
          // Already kept to the unspoken parts above: the clip's cut must
          // not narrow a filler again.
          r = await cutClip(clip.id, mine, o, false);
        } catch (error) {
          if (/nothing was cut/i.test(String(error))) {
            skipped.push(...mine.map((m) => ({ range: [m.start, m.end], why: String(error?.message ?? error).replace(/^.*?Error: /, "") })));
            continue;
          }
          throw error;
        }
        removed += r.removed;
        cuts += r.cuts;
        duration = r.duration;
        clips.push(...r.clips);
        cutIds.push(...r.cutIds);
        snapped.push(...r.snapped);
        held.push(...r.held);
        edges.push(...r.edges);
        sameWord.push(...(r.sameWord ?? []));
        // Clips go last to first, so every clip's times are still the
        // original ones when it is cut.
        spans.push(...r.spans);
      }
      // A cut either cuts or says why not: nothing removed is a failure
      // with every range's reason, never a success reading removed: 0 (w258).
      if (!(removed > 0) && !cuts) {
        const why = [...held.map((h) => `[${h.range[0]}, ${h.range[1]}] held${h.note ? `: ${h.note}` : ""}`), ...skipped.map((k) => `[${Number(k.range[0].toFixed(3))}, ${Number(k.range[1].toFixed(3))}] ${k.why}`)];
        fail(`Nothing was cut. ${why.length ? why.slice(0, 4).join("; ") + (why.length > 4 ? `; and ${why.length - 4} more` : "") : "No clip plays in those ranges."}`);
      }
      return withHeld({ removed, cuts, clips, duration, cutIds, snapped, held: placeNow(held, spans), ...(edges.length ? { edges } : {}), ...(sameWord.length ? { sameWord } : {}), ...(skipped.length ? { skipped, notCut: `${skipped.length} range${skipped.length === 1 ? "" : "s"} not cut: ${skipped.slice(0, 3).map((k) => `[${Number(k.range[0].toFixed(3))}, ${Number(k.range[1].toFixed(3))}] ${k.why}`).join("; ")}` } : {}) });
    };
    // Held ranges are never silent: a count, the seconds kept and a one-line
    // warning sit at the top of the result (w221: a head cut of 36 s was held
    // and the call read as success).
    const withHeld = (r) => {
      const n = r.held.length;
      const secs = Number(r.held.reduce((t, h) => t + Math.max(0, (h.range?.[1] ?? 0) - (h.range?.[0] ?? 0)), 0).toFixed(2));
      return { ok: true, heldCount: n, heldSeconds: secs, ...(n ? { warning: `${n} range${n === 1 ? "" : "s"} held (${secs} s kept, not cut): ${r.held.map((h) => `[${h.range[0]}, ${h.range[1]}]${h.note ? ` ${h.note}` : ""}`).slice(0, 3).join("; ")}. See held for why; cut them on quiet edges or leave them.` } : {}), ...r };
    };
    const cutClip = async (clip, ranges, o, narrow = true) => {
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
      const items = noted(ranges, o);
      const keep = (narrow ? unspokenNoted(items, o?.words) : items).filter(({ s, e }) => e - s >= 1 / fps);
      if (!keep.length) return withHeld({ removed: 0, cuts: 0, clips: [clip], duration: call("get_timeline", { limit: 1 }).duration ?? 0, cutIds: [], snapped: [], held: [], spans: [], edges: [] });
      const strip = strips().find((x) => x.id === clip);
      // A restart (kind restart or retake) on media with a dialogue read goes
      // to the gate with its other ways to cut behind it (w229), each placed
      // in turn; the one cut is heard, and the next placed one tried when it
      // doesn't sound clean.
      const restartItems = [];
      if (strip?.assetId && typeof strip.sourceIn === "number" && keep.some(({ note }) => note.kind === "retake") && o?.alternatives !== false) {
        const read = await dialogueRead(strip.assetId).catch(() => null);
        if (read?.read) {
          const sp = strip.speed ?? 1, toSrc = (t) => strip.sourceIn + (t - strip.from) * sp, toComp = (x) => strip.from + (x - strip.sourceIn) / sp;
          const ws = read.words.map((w, i) => ({ i, text: String(w.text).trim(), start: w.start, end: w.end })).filter((w) => w.text);
          const mid = (w) => (w.start + w.end) / 2;
          const inside = (w) => keep.some(({ s: a, e: b }) => mid(w) > toSrc(a) && mid(w) < toSrc(b));
          const ctx = { byIndex: new Map(ws.map((w) => [w.i, w])), cut: (i) => inside(ws.find((w) => w.i === i) ?? { start: -1, end: -1 }), ends: new Set(sentencesOf(ws).map((x) => x.end)),
            frame: (x) => toSrc(Math.round((toComp(x) - strip.from) * fps) / fps + strip.from) };
          for (const item of keep) {
            if (item.note.kind !== "retake" || item.note.exact) continue;
            const [sa, sb] = [toSrc(item.s), toSrc(item.e)];
            const gone = ws.filter((w) => mid(w) > sa && mid(w) < sb);
            const L = ws.filter((w) => mid(w) <= sa).pop() ?? null, R = ws.find((w) => mid(w) >= sb) ?? null;
            const p = { kind: "retake", reason: item.note.reason ?? "restart", gone, L, R, a: sa, b: sb, leave: 0.1 };
            const cands = restartCandidates(p, ctx);
            if (!cands || cands.length < 2) continue;
            const noteFor = (c, comp, spd) => ({ ...item.note, words: c.text, reason: c.reason, named: [comp(c.gone[0].start), comp(c.gone[c.gone.length - 1].end)], keep: [comp(c.L.end), comp(c.R.start)],
              ...(c.alt === "b" ? {} : { parts: null }), alt: c.alt, sameWord: c.alt === "b", ...(c.dip ? { dipJoin: c.dip.map(comp) } : {}) });
            [item.s, item.e] = [toComp(cands[0].a), toComp(cands[0].b)];
            item.note = { ...noteFor(cands[0], toComp, sp), alternatives: cands.slice(1).map((c) => ({ range: [toComp(c.a), toComp(c.b)], ...noteFor(c, toComp, sp) })) };
            restartItems.push({ item, cands, noteFor, words: ws });
          }
        }
      }
      const r = video({
        operation: "cut", layerId: clip, ranges: keep.map(({ s, e }) => [s, e]), notes: keep.map(({ note }) => note),
        ...(o?.words ? { words: o.words.map((w) => [w.text, w.start, w.end]) } : {}),
      });
      const restarts = restartItems.length ? await settleRestarts(r, restartItems, strip, fps) : [];
      // Held ranges also in source seconds (stable across later cuts) and in
      // composition time now that the cut has closed up (cutEdit recounts
      // across clips).
      const toSource = (t) => (strip ? Number(((strip.sourceIn ?? 0) + (t - strip.from) * (strip.speed ?? 1)).toFixed(3)) : null);
      const held = (r.held ?? []).map((h) => ({ ...h, source: [toSource(h.range[0]), toSource(h.range[1])], atSource: toSource(h.at) }));
      const swaps = new Map(restarts.filter((x) => x.replaced).map((x) => x.replaced));
      const changed = swaps.size > 0;
      return withHeld({ removed: r.removedSeconds ?? 0, cuts: (r.cut ?? []).length - [...swaps.values()].filter((v) => !v).length, clips: changed ? strips().filter((x) => x.assetId === strip?.assetId && x.type === strip?.type).map((x) => x.id) : r.pieceIds ?? [], duration: changed ? call("get_timeline", { limit: 1 }).duration ?? 0 : r.compositionDuration ?? 0,
        cutIds: (r.cutIds ?? []).map((id) => (swaps.has(id) ? swaps.get(id) : id)).filter(Boolean), snapped: r.snapped ?? [], held: placeNow(held, r.cut ?? []), spans: r.cut ?? [], edges: r.edges ?? [], ...(r.sameWord?.length ? { sameWord: r.sameWord } : {}), ...(restarts.length ? { restarts } : {}) });
    };
    // pm.timeline.cut's restarts after the gate (w229): which candidate each
    // cut, heard at its join; one not heard clean gives way to the next
    // candidate the gate placed (put back and cut again), and a restart with
    // none clean is put back, with every candidate's verdict.
    const settleRestarts = async (r, items, strip, fps) => {
      const out = [];
      const spans = r.cut ?? [];
      const now = (t) => Number((t - spans.filter(([, b]) => b <= t + 1e-6).reduce((n, [a, b]) => n + b - a, 0)).toFixed(3));
      const hear = async (at) => {
        try { return (await settled("transcribe_media", { perceive: "joins", compositionId: currentCompId(), listen: true, at })).joins ?? []; } catch { return null; }
      };
      const cutsAt = () => call("get_timeline", { limit: 1, cuts: true }).cuts ?? [];
      // Latest first, so a later cut done again moves no earlier join.
      for (const it of [...items].sort((x, y) => y.item.s - x.item.s)) {
        const e = (r.alternatives ?? []).find((x) => Math.abs(x.range[0] - it.item.s) < 6e-3 && Math.abs(x.range[1] - it.item.e) < 6e-3);
        if (!e) continue;
        const byAlt = (alt) => it.cands.find((c) => c.alt === (alt === "a" ? "b" : alt));
        const rows = (e.tried ?? []).filter((t) => byAlt(t.alt)).map((t) => ({ ...restartRow(byAlt(t.alt), t.placed ? "placed" : `held: ${String(t.why ?? "the gate held it").replace(/\.+$/, "")}`), ...(t.alt === "a" ? { alt: "a", does: RESTART_DOES.a } : {}), placed: !!t.placed }));
        const entry = { range: e.range, won: e.won ?? null, does: e.won ? RESTART_DOES[e.won] : null, tried: rows };
        out.push(entry);
        if (!e.won) continue;
        const wonRow = rows.find((x) => x.alt === e.won);
        const placedAt = (e.tried.find((t) => t.alt === e.won) ?? {}).placed;
        const span = placedAt && spans.find(([a, b]) => a < placedAt[1] - 1e-3 && b > placedAt[0] + 1e-3);
        if (!span) continue;
        let c = cutsAt().find((x) => Math.abs(x.time - now(span[0])) < 0.02);
        const heard = c && (await hear([c.time]));
        if (!heard) continue;
        const v = heard.find((x) => Math.abs(x.at - c.time) < 0.02)?.listen?.verdict ?? null;
        if (wonRow && v) wonRow.verdict = `cut; heard ${v}`;
        if (!/^(clipped|doubled|garbled)/.test(v ?? "clean")) continue;
        let cutId = c.id, won = null;
        const was = c.id;
        for (const row of rows.slice(rows.indexOf(wonRow) + 1).filter((x) => x.placed && x.alt !== "a")) {
          const k = byAlt(row.alt);
          if (cutId) video({ operation: "restore_cut", cutId });
          cutId = null;
          const host = strips().find((y) => y.assetId === strip.assetId && y.type === strip.type && typeof y.sourceIn === "number" && y.sourceIn <= k.a + 1e-6 && (y.sourceOut ?? y.sourceIn + y.duration * (y.speed ?? 1)) >= k.b - 1e-6);
          if (!host) { row.verdict = "held when cut again: no clip plays it now"; continue; }
          const sp = host.speed ?? 1, comp = (t) => host.from + (t - host.sourceIn) / sp;
          const rr = cutAgain({ layerId: host.id, ranges: [[comp(k.a), comp(k.b)]], words: it.words.map((w) => [w.text, comp(w.start), comp(w.end)]), notes: [it.noteFor(k, comp, sp)] });
          if (!(rr.cut ?? []).length) { row.verdict = `held when cut again: ${String((rr.held ?? [])[0]?.note ?? "").replace(/\.+$/, "")}`; continue; }
          cutId = (rr.cutIds ?? [])[0] ?? null;
          c = cutsAt().find((x) => x.id === cutId);
          const vk = c ? ((await hear([c.time])) ?? []).find((x) => Math.abs(x.at - c.time) < 0.02)?.listen?.verdict ?? null : null;
          row.verdict = vk ? `cut; heard ${vk}` : "cut; not heard";
          if (!/^(clipped|doubled|garbled)/.test(vk ?? "clean")) { won = row.alt; break; }
        }
        if (won) {
          Object.assign(entry, { won, does: RESTART_DOES[won], replaced: [was, cutId] });
          continue;
        }
        if (cutId) video({ operation: "restore_cut", cutId });
        Object.assign(entry, { won: null, does: null, putBack: true, replaced: [was, null], why: `No way to cut this restart sounded clean, so it was put back: ${rows.map((x) => `(${x.alt}) ${x.does}: ${x.verdict}`).join("; ")}.` });
      }
      for (const x of out) for (const row of x.tried) delete row.placed;
      return out;
    };
    // Composition times as they are after `spans` (composition seconds before
    // any of them) closed up.
    const placeNow = (held, spans) => {
      const now = (t) => Number((t - spans.filter(([, b]) => b <= t + 1e-6).reduce((n, [a, b]) => n + b - a, 0)).toFixed(3));
      const maybe = (t) => (typeof t === "number" ? now(t) : null);
      return held.map((h) => ({ ...h, now: [now(h.range[0]), now(h.range[1])], atNow: now(h.at), quietNow: [maybe(h.quietBefore), maybe(h.quietAfter)] }));
    };

    // A cut by its id, or by an id it took in when cuts that met at one join
    // became one record (w246: one record per join).
    const isCut = (c, id) => c.id === id || (Array.isArray(c.merged) && c.merged.includes(id));
    // The cuts in effect, as one string: what a listening pass listened to.
    const cutSig = () => (call("get_timeline", { limit: 1, cuts: true }).cuts ?? []).map((c) => `${c.id}@${c.time}`).join(",");
    // The clips that play media, in time order (one asset, or all).
    const playing = (asset) => strips()
      .filter((x) => (x.type === "video" || x.type === "audio") && x.assetId && (!asset || x.assetId === asset) && x.visible !== false && typeof x.sourceIn === "number" && !isFill(x.id))
      .sort((a, b) => a.from - b.from);
    // The parts of a source range [a, b] that still play, one per piece (the
    // pictures' pieces when the media has them: a linked sound piece is cut
    // with its picture).
    const playingParts = (asset, a, b) => {
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
      const all = playing(asset);
      const type = all.some((x) => x.type === "video") ? "video" : "audio";
      return all.filter((x) => x.type === type).map((x) => {
        const sp = x.speed ?? 1, out = x.sourceOut ?? x.sourceIn + x.duration * sp;
        return { host: x, a: Math.max(a, x.sourceIn), b: Math.min(b, out) };
      }).filter((p) => p.b - p.a >= (p.host.speed ?? 1) / fps - 1e-6);
    };
    // A held option as it stands now (w237: the pass's own dead-air cuts
    // beside a held "uh" left its exact option naming seconds no clip
    // plays, and applying it failed the whole script): its source range
    // clipped to what still plays, `now` where that sits, or `gone` when
    // nothing of it plays.
    const freshOption = (o) => {
      if (!isObj(o) || !Array.isArray(o.source) || o.source.length !== 2) return o;
      const asset = o.asset ?? (() => { const all = [...new Set(playing().map((x) => x.assetId))]; return all.length === 1 ? all[0] : null; })();
      if (!asset) return o;
      const [a, b] = o.source;
      const parts = playingParts(asset, a, b);
      const r3 = (x) => Number(x.toFixed(3));
      if (!parts.length) return { ...o, now: [null, null], gone: true, note: `Nothing of ${a}–${b} s plays now: later cuts took it. Applying it settles the held cut.` };
      const lo = Math.min(...parts.map((p) => p.a)), hi = Math.max(...parts.map((p) => p.b));
      const comp = (p, t) => r3(p.host.from + (t - p.host.sourceIn) / (p.host.speed ?? 1));
      const now = [comp(parts[0], lo), comp(parts[parts.length - 1], hi)];
      if (Math.abs(lo - a) < 2e-3 && Math.abs(hi - b) < 2e-3) return { ...o, now };
      return { ...o, source: [r3(lo), r3(hi)], was: [a, b], now, note: `Cuts since took ${r3(Math.max(0, lo - a) + Math.max(0, b - hi))} s of ${a}–${b} s; this is the part that still plays.` };
    };
    const freshItem = (it) => ({ ...it, ...(it.options ? { options: it.options.map(freshOption) } : {}), ...(it.alternatives ? { alternatives: it.alternatives.map(freshOption) } : {}) });
    // One recorded cut's edges nudged in place: the cut keeps its id, kind,
    // reason and review state, and only the edge asked about moves (w230:
    // nudging the in edge moved the out edge, and the id changed on every
    // adjust). outEdge moves where the earlier piece ends, inEdge where the
    // later one begins (seconds, + is later in the media); leave sets the
    // air at the join (half each side of the words the cut sits between).
    // An edge may cross a transcript word's edge (listening beats ASR
    // times): that edge is then placed exactly, and the result says so.
    const adjustCut = async (id, o) => {
      const usage = "pm.cuts.adjust(id, { outEdge?, inEdge?, outAt?, inAt?, snap?, leave?, exact? }): outEdge/inEdge move an edge by seconds (+ later, within ±1 s); outAt/inAt put it at a source time (seconds in the media, within 2 s of where it is), exactly, or with snap: \"dip\" on the lowest level within 0.06 s of it; leave is the air at the join (0–2 s).";
      if (typeof id !== "string" || !id) fail(usage);
      if (!isObj(o) || ["outEdge", "inEdge", "outAt", "inAt", "leave"].every((k) => o[k] === undefined)) fail(usage);
      for (const k of ["outEdge", "inEdge"]) if (o[k] !== undefined && !(typeof o[k] === "number" && Math.abs(o[k]) <= 1)) fail(`${usage} Got ${k}: ${JSON.stringify(o[k])}.`);
      for (const k of ["outAt", "inAt"]) if (o[k] !== undefined && !(typeof o[k] === "number" && Number.isFinite(o[k]) && o[k] >= 0)) fail(`${usage} Got ${k}: ${JSON.stringify(o[k])}.`);
      if ((o.outAt !== undefined && o.outEdge !== undefined) || (o.inAt !== undefined && o.inEdge !== undefined)) fail(`${usage} Give an edge as a move (outEdge/inEdge) or a source time (outAt/inAt), not both.`);
      if (o.snap !== undefined && o.snap !== "dip") fail(`${usage} snap is "dip"; got ${JSON.stringify(o.snap)}.`);
      if (o.leave !== undefined && !(typeof o.leave === "number" && o.leave >= 0 && o.leave <= 2)) fail(`${usage} Got leave: ${JSON.stringify(o.leave)}.`);
      const tl0 = call("get_timeline", { limit: 1 });
      const fps = tl0.fps ?? 30;
      // The composition ended on its content before (no blank tail): it still does after.
      const contentEnd = () => strips().reduce((m, x) => Math.max(m, x.end ?? 0), 0);
      const endedOnContent = Math.abs((tl0.duration ?? 0) - contentEnd()) < 1 / fps;
      const cuts = call("get_timeline", { limit: 1, cuts: true }).cuts ?? [];
      const c = cuts.find((x) => isCut(x, id)) ?? fail(`No cut "${id}" in this composition. pm.cuts.list() names the cuts in effect.`);
      id = c.id;
      const clipNow = strips().find((x) => x.id === c.layerId);
      const asset = c.mediaId ?? clipNow?.assetId ?? fail("This cut's media is gone.");
      const [wasA, wasB] = c.source;
      let [sa, sb] = c.source;
      const words = (await dialogueWords(asset).catch(() => [])).map((w) => (Array.isArray(w) ? { text: w[0], start: w[1], end: w[2] } : w)).filter((w) => String(w.text).trim());
      const named = words.filter((w) => (w.start + w.end) / 2 > sa && (w.start + w.end) / 2 < sb);
      const L = words.filter((w) => (w.start + w.end) / 2 <= sa).pop() ?? null;
      const R = words.find((w) => (w.start + w.end) / 2 >= sb) ?? null;
      if (o.leave !== undefined) {
        const half = L && R ? o.leave / 2 : o.leave;
        if (L) sa = Math.min(L.end + half, named.length ? named[0].start : Infinity);
        if (R) sb = Math.max(R.start - half, named.length ? named[named.length - 1].end : -Infinity);
      }
      sa += o.outEdge ?? 0;
      sb += o.inEdge ?? 0;
      // The edges asked about, and where they were asked to go (before any
      // snap): what adjusted, missed and unasked are judged against (w261:
      // inAt + snap "dip" snapped back onto the old in edge, the out edge
      // moved a frame unasked, and the result said adjusted with no miss).
      const askedEdge = [o.outAt !== undefined || o.outEdge !== undefined || o.leave !== undefined, o.inAt !== undefined || o.inEdge !== undefined || o.leave !== undefined];
      const askedAt = [o.outAt ?? sa, o.inAt ?? sb];
      // An edge at a source time: placed exactly there, or on the lowest
      // level within 0.06 s of it (snap: "dip"), with the level said.
      const dips = [];
      for (const [k, edge] of [["outAt", "out"], ["inAt", "in"]]) {
        if (o[k] === undefined) continue;
        const was = edge === "out" ? wasA : wasB;
        if (Math.abs(o[k] - was) > 2) fail(`${usage} ${k} ${o[k]} s is ${Math.abs(o[k] - was).toFixed(2)} s from where the ${edge} edge is (${was} s): adjust moves an edge within 2 s.`);
        let t = o[k];
        if (o.snap === "dip") {
          const q = await measureQuiet(asset, t - 0.8, t + 0.8);
          if (q && typeof q === "object") {
            let best = null;
            // Only inside the air asked (w241: both edges snapped outward
            // and a 0.3 s join came out 0.49 s): the out edge looks earlier,
            // never into the word it keeps; the in edge later, never into
            // the word after it.
            const [lo, hi] = edge === "out" ? [Math.max(-0.06, L ? L.end - t : -0.06), 0] : [0, Math.min(0.06, R ? R.start - t : 0.06)];
            for (let d = Math.min(lo, 0); d <= Math.max(hi, 0) + 1e-9; d += q.step) {
              const db = q.at(t + d);
              if (typeof db === "number" && (best === null || db < best.db - 1e-9)) best = { at: t + d, db };
            }
            // The lowest point there can still be a breath or a word's tail
            // (w246: an in edge snapped from 21.39 to 21.43, inside the
            // breath before "So"): then the edge goes on to the first quiet
            // (two steps under the room's quiet line), the way the air was
            // asked to shrink (an in edge later, never into the next word;
            // an out edge earlier, never into the word it keeps), else the
            // other way within 0.25 s. Never left in sound unsaid.
            // Quiet for an edge is the room (within 6 dB of the floor): a
            // breath's soft tail, 8 dB over it, is no place for one.
            const still = (u) => { const v = q.at(u); return v !== null && v <= Math.min(q.thr, q.floor + 6); };
            let past = null;
            if (best && !still(best.at)) {
              const quietAt = (u) => still(u) && still(u + q.step);
              const [toward, stop] = edge === "out" ? [-1, L ? L.end + 0.01 : t - 0.3] : [1, R ? R.start - 0.02 : t + 0.3];
              const find = (dir, limit) => { for (let u = best.at; dir > 0 ? u <= limit : u >= limit; u += dir * q.step) if (quietAt(u)) return u; return null; };
              const u = find(toward, stop) ?? find(-toward, best.at - toward * 0.25);
              if (u !== null) {
                past = { from: Number(best.at.toFixed(3)), db: Number(best.db.toFixed(1)) };
                best = { at: u, db: q.at(u) };
              }
            }
            if (best) {
              const quiet = still(best.at);
              dips.push({ edge, asked: Number(t.toFixed(3)), at: Number(best.at.toFixed(3)), db: Number(best.db.toFixed(1)), quiet,
                ...(past ? { note: `The lowest point within 0.06 s (${past.from} s, ${past.db} dBFS) is in a breath or a word's tail; the edge went on to the quiet at ${best.at.toFixed(3)} s.` } : {}),
                ...(!quiet ? { note: `No quiet near ${t.toFixed(3)} s: the edge is in sound (${best.db.toFixed(1)} dBFS, the room is under ${Math.min(q.thr, q.floor + 6).toFixed(1)}); listen to the join.` } : {}) });
              // A snap never undoes the move asked: the edge stays on the
              // asked side of where it was, else it's placed as asked.
              const away = Math.sign(t - was);
              if (away !== 0 && (Math.sign(best.at - was) !== away || Math.abs(best.at - was) < 0.5 / fps)) {
                dips[dips.length - 1] = { edge, asked: Number(t.toFixed(3)), at: Number(t.toFixed(3)), db: dips[dips.length - 1].db, quiet: false, undone: Number(best.at.toFixed(3)),
                  note: `The quiet within reach of ${t.toFixed(3)} s is at ${best.at.toFixed(3)} s, back where the ${edge} edge was (${was} s): snapping there would undo the move, so the edge is placed exactly as asked. Listen to the join.` };
              } else t = best.at;
            }
          } else dips.push({ edge, asked: Number(t.toFixed(3)), at: null, note: `No levels to find a dip in (${q}): placed where asked.` });
        }
        if (edge === "out") sa = t;
        else sb = t;
      }
      // Only the edges asked about move; the other stays exactly where it is.
      const moved = [Math.abs(sa - wasA) > 1e-6, Math.abs(sb - wasB) > 1e-6];
      if (!moved[0] && !moved[1]) {
        // Say why: a dip snapped back onto the edge where it already is
        // (w233: inAt + snap "dip" said only "nothing to do").
        const back = dips.filter((d) => d.at !== null && d.at !== undefined);
        const why = back.length
          ? back.map((d) => `snap: "dip" looked for the lowest level within 0.06 s of ${d.asked} s and found it at ${d.at} s (${d.db} dBFS), which is where the ${d.edge} edge already is: it didn't move. To put it at ${d.asked} s, pass ${d.edge}At: ${d.asked} without snap (placed exactly).`).join(" ")
          : o.outAt !== undefined || o.inAt !== undefined
            ? `The ${o.outAt !== undefined ? "out" : "in"} edge is already at ${o.outAt ?? o.inAt} s: nothing moved.`
            : "Neither edge moves: nothing to do.";
        return { adjusted: false, id, source: c.source, why, ...(dips.length ? { dips } : {}) };
      }
      if (!(sb - sa >= 2 / fps)) fail(`The cut would be ${Math.max(0, sb - sa).toFixed(3)} s, under two frames: restore it instead (pm.cuts.restore).`);
      // Past a kept word's transcript edge: placed exactly where asked, and said.
      const crossed = [];
      if (moved[0] && L && sa < L.end - 1e-3) crossed.push({ edge: "out", word: L.text, by: Number((L.end - sa).toFixed(3)), note: `The out edge goes ${(L.end - sa).toFixed(3)} s inside "${L.text}" by its transcript time; placed exactly there (listening's call).` });
      if (moved[1] && R && sb > R.start + 1e-3) crossed.push({ edge: "in", word: R.text, by: Number((sb - R.start).toFixed(3)), note: `The in edge goes ${(sb - R.start).toFixed(3)} s inside "${R.text}" by its transcript time; placed exactly there (listening's call).` });
      const exactEdge = [!!o.exact || o.outAt !== undefined || crossed.some((x) => x.edge === "out"), !!o.exact || o.inAt !== undefined || crossed.some((x) => x.edge === "in")];
      // Alternating punch-ins on this media's pieces before: laid again after
      // (w231: an adjust left two pieces at one framing).
      const framingOf = async () => {
        const vids = strips().filter((x) => x.type === "video" && x.assetId === asset && typeof x.sourceIn === "number");
        return (await getLayers(vids.map((x) => x.id)).catch(() => [])).map((d) => TRANSFORM.map((path) => d.properties.find((x) => x.path === path)))
          .filter((t) => t.every((x) => x && typeof x.value === "number" && !x.keyframes.length && !x.expression)).map((t) => t.map((x) => x.value));
      };
      // Each piece's framing by the media it plays (w241: adjust laid a
      // fresh alternation over every piece and added six punch-ins to a
      // ceiling shot): after the re-cut, every piece takes the framing its
      // media had before, and nothing else changes.
      const srcOut = (x) => x.sourceOut ?? x.sourceIn + x.duration * (x.speed ?? 1);
      const framedBefore = await (async () => {
        const vids = strips().filter((x) => x.type === "video" && x.assetId === asset && typeof x.sourceIn === "number");
        const ds = new Map((await getLayers(vids.map((x) => x.id)).catch(() => [])).map((d) => [d.id, d]));
        return vids.map((x) => {
          const t = ds.get(x.id) ? TRANSFORM.map((path) => ds.get(x.id).properties.find((y) => y.path === path)) : [];
          const plain = t.length === 4 && t.every((y) => y && typeof y.value === "number" && !y.keyframes.length && !y.expression);
          const out = ds.get(x.id)?.transitions?.out;
          return { src: [x.sourceIn, srcOut(x)], t: plain ? t.map((y) => y.value) : null, out: isObj(out) && typeof out.type === "string" ? { type: out.type, dur: out.dur } : null };
        });
      })();
      const back = video({ operation: "restore_cut", cutId: id });
      const at = back.at;
      const covers = (x) => x.assetId === asset && x.from <= at + 1e-3 && x.end >= at - 1e-3 && (x.type === "video" || x.type === "audio");
      const now = strips();
      const host = now.find((x) => x.id === back.layerId && x.assetId === asset)
        ?? now.filter(covers).sort((x, y) => (x.type === "video" ? 0 : 1) - (y.type === "video" ? 0 : 1) || (y.end - y.from) - (x.end - x.from))[0]
        ?? fail("The cut was put back, but no clip plays its media now to cut again.");
      const speed = host.speed ?? 1;
      const comp = (t) => host.from + (t - host.sourceIn) / speed;
      const inClip = words.filter((w) => w.end > host.sourceIn && w.start < (host.sourceOut ?? host.sourceIn + host.duration * speed));
      const note = {
        id, ...(typeof c.at === "number" ? { cutAt: c.at } : {}), ...(c.state === "kept" ? { kept: true } : {}),
        kind: c.kind ?? "other", reason: c.reason ?? "adjusted", ...(c.words ? { words: c.words } : {}), ...(c.check ? { check: c.check } : {}),
        ...(Array.isArray(c.parts) && c.parts.length ? { parts: c.parts } : {}),
        ...(Array.isArray(c.merged) && c.merged.length ? { merged: c.merged } : {}),
        ...(exactEdge[0] && exactEdge[1] ? { exact: true } : {}),
        // The edge not asked about (and one placed exactly) stays put.
        pin: [!moved[0] || exactEdge[0], !moved[1] || exactEdge[1]],
        ...(named.length ? { named: [comp(named[0].start), comp(named[named.length - 1].end)] } : {}),
        keep: [L ? comp(L.end) : null, R ? comp(R.start) : null],
      };
      // Words hold a moved edge off them only where the gate isn't asked to
      // leave it be (an exact or pinned edge is cut where it is).
      const holding = inClip.filter((w) => !((exactEdge[0] || !moved[0]) && w === L) && !((exactEdge[1] || !moved[1]) && w === R));
      // The out edge not asked about is exactly where the join was.
      // The joins after it, heard before and after (w245: a ripple exposed
      // a clipped word at a later join and nothing said so).
      const laterCuts = cuts.filter((k) => k.id !== id && typeof k.time === "number" && k.time > (c.time ?? at) + 1e-3).sort((u, v) => u.time - v.time).slice(0, DOWNSTREAM_JOINS);
      const hearAt = async (ats) => { if (!ats.length) return []; try { return (await settled("transcribe_media", { perceive: "joins", compositionId: currentCompId(), listen: true, at: ats })).joins ?? []; } catch { return null; } };
      const verdictOf = (j) => j?.listen?.verdict ?? null;
      const before = o.downstream === false ? null : await hearAt(laterCuts.map((k) => Number(k.time.toFixed(3))));
      // The out edge not asked about stays on the media it cut at (w261:
      // the join's composition time sat a frame off it, and the edge moved).
      const keepOut = host.sourceIn <= wasA + 1e-6 ? comp(wasA) : Math.max(host.from, at);
      // Held or refused: the cut goes back where it was, exactly, with its id.
      const asItWas = () => video({ operation: "cut", layerId: host.id, ranges: [[comp(wasA), comp(wasB)]], notes: [{ ...note, exact: true, pin: [true, true] }] });
      let r;
      try { r = cutAgain({ layerId: host.id, ranges: [[moved[0] ? comp(sa) : keepOut, comp(sb)]], words: holding.map((w) => [w.text, comp(w.start), comp(w.end)]), notes: [note] }); } catch (error) { asItWas(); throw error; }
      const toSrc = (t) => Number((host.sourceIn + (t - host.from) * speed).toFixed(3));
      if (!(r.cut ?? []).length) {
        asItWas();
        return { adjusted: false, id, source: c.source, why: (r.held ?? [])[0]?.note ?? "The gate held the new edges.", held: r.held ?? [], stillClipped: true };
      }
      let [x, y] = r.cut[0];
      // The edges as they landed: the record's join as the timeline has it
      // now (w246: a result said new edges while the clip's sourceOut
      // never moved, because another cut held that edge).
      const newId = (r.cutIds ?? [])[0] ?? id;
      const rec = (call("get_timeline", { limit: 1, cuts: true }).cuts ?? []).find((k) => isCut(k, newId) || isCut(k, id));
      const landed = rec && Array.isArray(rec.source) ? rec.source.map((v) => Number(v.toFixed(3))) : [toSrc(x), toSrc(y)];
      if (rec && typeof rec.time === "number") [x, y] = [rec.time, rec.time + (rec.length ?? y - x)];
      // Where an edge landed when that isn't where it was asked: the cut sits
      // on whole frames (w231: +0.04 s became 0.066 s, unsaid).
      const onFrames = [];
      for (const [k, edge, asked] of [[0, "out", sa], [1, "in", sb]]) {
        if (!moved[k] || Math.abs(landed[k] - asked) <= 1.5e-3) continue;
        onFrames.push({ edge, asked: Number(asked.toFixed(3)), landed: landed[k], by: Number((landed[k] - asked).toFixed(3)), moved: Number((landed[k] - (k ? wasB : wasA)).toFixed(3)) });
      }
      let reframed = 0;
      {
        const vids = strips().filter((x) => x.type === "video" && x.assetId === asset && typeof x.sourceIn === "number");
        const ds = new Map((await getLayers(vids.map((x) => x.id)).catch(() => [])).map((d) => [d.id, d]));
        const commands = [];
        // A dissolve the join had plays again across it (the re-cut drops it).
        const sorted = [...vids].sort((a, b) => a.from - b.from);
        for (let i = 0; i + 1 < sorted.length; i++) {
          const [a, b] = [sorted[i], sorted[i + 1]];
          if (Math.abs(b.from - a.end) > 1.5 / fps || isObj(ds.get(a.id)?.transitions?.out)) continue;
          const was = framedBefore.find((f) => f.out && Math.abs(f.src[1] - srcOut(a)) < 1.01);
          if (was) commands.push({ type: "set_transition", layer: a.id, edge: "out", pairedWith: b.id, transition: { type: was.out.type, dur: was.out.dur } });
        }
        for (const x of vids) {
          const mid = (x.sourceIn + srcOut(x)) / 2;
          const was = framedBefore.find((f) => f.t && f.src[0] <= mid + 1e-6 && f.src[1] >= mid - 1e-6);
          const t = ds.get(x.id) ? TRANSFORM.map((path) => ds.get(x.id).properties.find((y) => y.path === path)) : [];
          if (!was || t.length !== 4 || !t.every((y) => y && typeof y.value === "number" && !y.keyframes.length && !y.expression)) continue;
          if (t.every((y, j) => Math.abs(y.value - was.t[j]) < 1e-3)) continue;
          TRANSFORM.forEach((path, j) => commands.push({ type: "set_property", target: x.id, path, value: was.t[j], mode: "static" }));
          reframed++;
        }
        if (commands.length) await edit(commands);
      }
      let downstream = null;
      if (before && laterCuts.length) {
        const nowCuts = call("get_timeline", { limit: 1, cuts: true }).cuts ?? [];
        const now = laterCuts.map((k) => nowCuts.find((x) => x.id === k.id)).filter(Boolean);
        const after = await hearAt(now.map((k) => Number(k.time.toFixed(3))));
        if (after) downstream = now.map((k, j) => {
          const was = verdictOf(before[laterCuts.findIndex((x) => x.id === k.id)]), is = verdictOf(after[j]);
          return { cut: k.id, at: Number(k.time.toFixed(3)), words: k.words ?? "", before: was, after: is, ...(was !== is ? { changed: true } : {}) };
        });
      }
      let trimmedTail = null;
      const tl1 = call("get_timeline", { limit: 1 });
      if (endedOnContent && (tl1.duration ?? 0) - contentEnd() > 1e-4) {
        trimmedTail = Number(((tl1.duration ?? 0) - contentEnd()).toFixed(4));
        await edit([{ type: "set_composition", patch: { duration: Number(contentEnd().toFixed(6)) } }]);
      }
      // A moved edge the gate pulled back toward where it was: whatever it
      // was moved to free may still be clipped (never silent).
      const pulled = [];
      const frame = speed / fps;
      if (moved[0] && !exactEdge[0] && Math.abs(landed[0] - sa) > frame / 2 + 1e-3 && Math.sign(landed[0] - sa) === Math.sign(wasA - sa)) pulled.push({ edge: "out", asked: Number(sa.toFixed(3)), landed: landed[0], word: L?.text ?? null });
      if (moved[1] && !exactEdge[1] && Math.abs(landed[1] - sb) > frame / 2 + 1e-3 && Math.sign(landed[1] - sb) === Math.sign(wasB - sb)) pulled.push({ edge: "in", asked: Number(sb.toFixed(3)), landed: landed[1], word: R?.text ?? null });
      // An edge placed exactly that lands at speaking level cuts into a
      // sound (w237: Sol's "lowest level" in-edge sat 30 ms into "never" at
      // -21.8 dBFS): said, with the level.
      const sounding = [];
      if (moved.some((m, k) => m && exactEdge[k])) {
        const q = await measureQuiet(asset, Math.min(...landed) - 1.5, Math.max(...landed) + 1.5).catch(() => null);
        if (q && typeof q === "object") {
          for (const [k, edge] of [[0, "out"], [1, "in"]]) {
            const db = moved[k] && exactEdge[k] ? q.at(landed[k]) : null;
            if (typeof db === "number" && db >= q.sound) sounding.push({ edge, at: landed[k], db: Number(db.toFixed(1)), speechDb: Number(q.sound.toFixed(1)) });
          }
        }
      }
      // A pulled-back edge or one in sound leads the result (w237: agents
      // read the top line and missed it further down).
      const warnings = [
        ...pulled.map((p) => `The gate pulled the ${p.edge} edge back to ${p.landed} s (asked ${p.asked} s) onto the quiet it measured${p.word ? `, so "${p.word}" may still be clipped` : ""}: listen, or pass exact: true to place it where asked.`),
        ...sounding.map((x) => `The ${x.edge} edge at ${x.at} s is in sound (${x.db} dBFS, speech from ${x.speechDb}): a word may be clipped there; listen (pm.review({ joins: [id] })) or move it onto quiet.`),
        ...(downstream ?? []).filter((d) => d.changed && /^(clipped|doubled|garbled)/.test(d.after ?? "")).map((d) => `The join at ${d.at} s after it now sounds ${d.after} (was ${d.before ?? "unheard"}): listen to it (pm.review({ joins: ["${d.cut}"] })).`),
      ];
      // Asked edges that didn't land (by more than a frame, not explained
      // by the gate or the frames): said, never reported as done.
      const missed = [];
      for (const [k, edge, asked] of [[0, "out", sa], [1, "in", sb]]) {
        const was = k ? wasB : wasA;
        // An asked edge that stayed where it was, though asked elsewhere.
        const stayed = askedEdge[k] && Math.abs(askedAt[k] - was) > frame / 2 + 1e-3 && Math.abs(landed[k] - was) <= frame / 2 + 1e-3;
        if (stayed || (moved[k] && Math.abs(landed[k] - asked) > frame + 1e-3 && !pulled.some((p) => p.edge === edge))) missed.push({ edge, asked: Number(askedAt[k].toFixed(3)), landed: landed[k], ...(stayed ? { stayed: true } : {}) });
      }
      if (missed.length) warnings.unshift(...missed.map((m) => m.stayed
        ? `The ${m.edge} edge was asked at ${m.asked} s but is still where it was (${m.landed} s): it didn't move.`
        : `The ${m.edge} edge was asked at ${m.asked} s but the join now leaves out media from ${m.edge === "out" ? m.landed : landed[0]} to ${m.edge === "in" ? m.landed : landed[1]} s: it landed at ${m.landed} s.`));
      // An edge not asked about that moved anyway: said, never silent.
      const unasked = [0, 1].filter((k) => !askedEdge[k] && Math.abs(landed[k] - (k ? wasB : wasA)) > 1e-3).map((k) => ({ edge: k ? "in" : "out", was: k ? wasB : wasA, landed: landed[k] }));
      if (unasked.length) warnings.unshift(...unasked.map((u) => `The ${u.edge} edge, not asked about, moved from ${u.was} s to ${u.landed} s.`));
      // Adjusted only when an edge asked about moved.
      const really = [0, 1].some((k) => askedEdge[k] && Math.abs(landed[k] - (k ? wasB : wasA)) > 1e-3);
      return {
        adjusted: really,
        ...(!really ? { why: missed.length ? "The edge asked about didn't move." : "The join leaves out the same media as before: nothing moved." } : {}),
        ...(missed.length ? { missed } : {}), ...(unasked.length ? { unasked } : {}),
        ...(warnings.length ? { warning: warnings.join(" ") } : {}),
        ...(pulled.length ? { pulledBack: pulled, stillClipped: true } : {}),
        ...(sounding.length ? { sounding } : {}),
        id: rec?.id ?? newId, kind: note.kind, reason: note.reason, words: note.words ?? "", source: landed, was: c.source, at: Number(x.toFixed(3)), seconds: Number((y - x).toFixed(3)),
        left: Number(((L ? Math.max(0, landed[0] - L.end) : 0) + (R ? Math.max(0, R.start - landed[1]) : 0)).toFixed(3)),
        ...(crossed.length ? { crossed } : {}),
        ...(onFrames.length ? { onFrames, framesNote: onFrames.map((f) => `The ${f.edge} edge landed at ${f.landed} s, ${Math.abs(f.by)} s ${f.by > 0 ? "later" : "earlier"} than asked (${f.asked} s): ${Math.abs(f.by) < 1 / fps ? "cuts sit on whole frames" : "the gate placed it on measured quiet"}; it moved ${f.moved} s in all.`).join(" ") } : {}),
        ...(dips.length ? { dips } : {}), ...(reframed ? { framing: `${reframed} piece${reframed === 1 ? "" : "s"} kept the framing ${reframed === 1 ? "its" : "their"} media had (adjust adds no punch-ins)` } : {}),
        ...(trimmedTail ? { trimmedTail } : {}), ...(downstream?.length ? { downstream } : {}),
        ...(r.snapped?.length ? { snapped: r.snapped } : {}), ...(r.edges?.length ? { edges: r.edges } : {}), duration: trimmedTail ? call("get_timeline", { limit: 1 }).duration ?? null : r.compositionDuration ?? null,
      };
    };

    // Held cuts live in the project (on a clip of their media) until settled
    // or dismissed (w233: they lived only in tighten's return, and agents
    // trimming it to fit 16 KB lost them). A held id is on each review item
    // (`held`) and each of its options.
    const settleHeld = (id) => {
      if (typeof id !== "string") return;
      try { video({ operation: "settle_held", heldIds: [id] }); } catch { /* settled already */ }
    };
    // Each item and option carries the composition it is held in (w241: an
    // option read from a reel's composition and applied from Main cut Main's
    // clip, and dismissing it threw): apply and dismiss act there.
    const heldList = (composition) => {
      const comp = composition ? pm.ids.composition(composition) : currentCompId();
      if (comp !== currentCompId()) return makePm(comp).cuts.held();
      const t = call("get_timeline", { limit: 1, cuts: true });
      const tag = (o) => ({ ...o, held: o.held ?? null, composition: comp });
      // `options` is always a list (w244: typed optional, Sol's settle
      // script failed the strict check on it).
      return (t.held ?? []).map(({ heldAt, ...h }) => freshItem({ ...h, composition: comp, options: (h.options ?? []).map((o) => tag({ ...o, held: h.id })), ...(h.alternatives ? { alternatives: h.alternatives.map((o) => tag({ ...o, held: h.id })) } : {}) }));
    };
    // pm.cuts.settle (w246): every held cut settled by the cleanest of its
    // options, each one heard: an exact cut at a measured dip first, then
    // keeping the word where the sound changes (crossfaded), then the word
    // cut, then a held restart's other ways in their order. An option is
    // kept only when its join is heard clean (or nothing of it plays any
    // more); one heard otherwise is put back and the next is tried. What no
    // option settles stays held, with every verdict.
    const settleAll = async (composition) => {
      // With the noisy room's crossfades (pm.cuts.held adds them, w247).
      const items = await pm.cuts.held(composition);
      const settled = [], putBack = [], left = [];
      const rank = (x) => (x.gone ? 0 : x.exact ? 1 : typeof x.fade === "number" || x.keeps ? 2 : x.cut ? 3 : 4);
      for (const h of items) {
        const tries = [...(h.options ?? [])].sort((a, b) => rank(a) - rank(b)).concat(h.alternatives ?? []);
        const verdicts = [];
        let done = null;
        for (const x of tries) {
          const take = x.take ?? x.does ?? null;
          let r;
          // listen: apply puts it back itself when heard clipped, doubled,
          // garbled or still playing the cut word, and the cut stays held.
          try { r = await pm.cuts.apply({ ...x, listen: true }); } catch (e) { verdicts.push({ take, error: String(e?.message ?? e) }); continue; }
          const heard = r.heard ?? null;
          if (r.applied) {
            done = { held: h.id, text: h.text, kind: h.kind, take, heard: r.already ? "nothing plays" : heard ?? "not heard", cutIds: r.cutIds ?? [], at: r.at ?? null, removed: r.removed ?? 0, ...(r.warning ? { warning: r.warning } : {}) };
            break;
          }
          if (r.putBack) putBack.push({ held: h.id, text: h.text, take, heard: heard ?? "not heard" });
          verdicts.push({ take, heard, ...(r.why ? { why: r.why } : {}) });
        }
        if (done) settled.push(done);
        else left.push({ held: h.id, text: h.text, kind: h.kind, why: h.why, tried: verdicts, ...(tries.length ? {} : { note: "No option to settle it: keep it as it plays (pm.cuts.dismiss) or cut it by time." }) });
      }
      const unclean = settled.filter((x) => x.heard !== "clean" && x.heard !== "nothing plays");
      return {
        settled, putBack, held: left,
        summary: `${settled.length} of ${items.length} held cut${items.length === 1 ? "" : "s"} settled${unclean.length ? ` (${unclean.length} heard other than clean: ${unclean.map((x) => `"${x.text}" ${x.heard}`).join(", ")}; listen)` : ", each heard clean"}${putBack.length ? `; ${putBack.length} option${putBack.length === 1 ? "" : "s"} put back (heard clipped, doubled, garbled or still playing)` : ""}${left.length ? `; ${left.length} still held (pm.cuts.held(), or dismiss to keep as it plays)` : ""}.`,
      };
    };
    // The composition a held id is kept in: this one first, then the others.
    const heldHome = (id) => {
      const has = (comp) => (call("get_timeline", { limit: 1, cuts: true, ...(comp ? { compositionId: comp } : {}) }).held ?? []).some((h) => h.id === id);
      const here = currentCompId();
      if (has()) return here;
      return compositions().map((c) => c.id).find((c) => c !== here && has(c)) ?? null;
    };
    // Every review item that leaves a cut undone (held by the gate or put
    // back by listening, too short to cut, a gap with sound in it) is kept
    // with its media range, options and why.
    const holdReview = (s, items, all) => {
      const byI = new Map(all.map((w) => [w.i, w]));
      const rows = [];
      for (const it of items) {
        if (it.keptWords) continue;
        // Against the edit as the pass left it (its own cuts beside it).
        if (it.options) it.options = it.options.map(freshOption);
        let src = null;
        const [a, b] = Array.isArray(it.words) ? [byI.get(it.words[0]), byI.get(it.words[1])] : [];
        if (a && b) src = it.kind === "pause" ? [a.end, (all.find((w) => w.i > b.i) ?? b).start] : [a.start, b.end];
        else {
          const ts = (it.edges ?? []).map((e) => e.at).filter((t) => typeof t === "number");
          if (ts.length) src = [Math.min(...ts), Math.max(...ts)];
        }
        if (!src || !(src[1] >= src[0])) continue;
        // The item's media range, typed as NeedsReview.source (w242).
        if (!Array.isArray(it.source)) it.source = [Number(src[0].toFixed(3)), Number(src[1].toFixed(3))];
        rows.push({ it, item: { kind: it.kind, reason: it.reason ?? "", text: it.text ?? "", words: it.words ?? null, source: [Number(src[0].toFixed(3)), Number(src[1].toFixed(3))], why: it.why ?? "",
          ...(it.options ? { options: it.options } : {}), ...(it.alternatives ? { alternatives: it.alternatives } : {}), ...(it.heard ? { heard: it.heard } : {}) } });
      }
      if (!rows.length) return;
      const host = strips().find((x) => x.assetId === s.assetId && x.type === s.type);
      if (!host) return;
      let r;
      try { r = video({ operation: "hold", layerId: host.id, items: rows.map((x) => x.item) }); } catch { return; }
      rows.forEach((x, k) => {
        const id = r.held?.[k];
        if (!id) return;
        x.it.held = id;
        const comp = currentCompId();
        for (const o of [...(x.it.options ?? []), ...(x.it.alternatives ?? [])]) { o.held = id; o.composition = comp; }
      });
    };

    // A held cut settled by one of the options its review item lists (w230:
    // agents mapped source times to clips by hand): an exact cut at the
    // option's source range on whatever clip plays it now, or the option's
    // word cut through tighten on the piece that holds those words.
    // A join a cut outside tighten made (pm.cuts.apply) that plays one
    // framing straight into the same framing is a jump cut: the media's
    // pieces get their joins hidden again, as tighten lays them (punch-ins
    // alternating where the face jumps, dissolves where it barely moves).
    // Null when no join at `at` jumps.
    const relayJoins = async (asset, at) => {
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
      const pieces = strips().filter((x) => x.type === "video" && x.assetId === asset && typeof x.sourceIn === "number").sort((a, b) => a.from - b.from);
      if (pieces.length < 2 || typeof at !== "number") return null;
      const k = pieces.findIndex((x) => Math.abs(x.from - at) < 1.5 / fps);
      if (k < 1 || Math.abs(pieces[k - 1].end - pieces[k].from) > 1.5 / fps) return null;
      const ds = new Map((await getLayers([pieces[k - 1].id, pieces[k].id])).map((d) => [d.id, d]));
      const tf = (id) => TRANSFORM.map((path) => ds.get(id)?.properties.find((x) => x.path === path)?.value);
      const [ta, tb] = [tf(pieces[k - 1].id), tf(pieces[k].id)];
      const same = ta.every((v, j) => typeof v === "number" && typeof tb[j] === "number" && Math.abs(v - tb[j]) < 1e-3);
      if (!same || isObj(ds.get(pieces[k - 1].id)?.transitions?.out)) return null;
      // The way this media's joins are hidden now is the agent's choice
      // (w251: applying held cuts re-added punch-ins after the agent chose
      // dissolves): joins softened with dissolves and no piece punched in
      // stay that way.
      const all = new Map((await getLayers(pieces.map((x) => x.id))).map((d) => [d.id, d]));
      const scaleOf = (id) => all.get(id)?.properties.find((x) => x.path === "scale.x")?.value;
      const scales = pieces.map((x) => scaleOf(x.id)).filter((v) => typeof v === "number");
      const punched = scales.length > 1 && Math.max(...scales) - Math.min(...scales) > 0.5;
      const dissolved = pieces.some((x) => isObj(all.get(x.id)?.transitions?.out));
      const choice = !punched && dissolved ? { punchIn: false } : {};
      try {
        // Punch-ins laid before come off first (the framing of the nearest
        // piece they were made from), or a second round scales them again.
        const framings = pieces.map((x) => TRANSFORM.map((path) => all.get(x.id)?.properties.find((y) => y.path === path)).map((y) => (y && typeof y.value === "number" && !y.keyframes.length && !y.expression ? y.value : NaN)));
        const back = [];
        framings.forEach((f, i) => {
          const from = framings.map((g, j) => [Math.abs(i - j), g]).filter(([, g]) => Math.abs(f[0] - g[0] * PUNCH / 100) < 0.05 && Math.abs(f[1] - g[1] * PUNCH / 100) < 0.05).sort((a, b) => a[0] - b[0])[0]?.[1];
          if (from) TRANSFORM.forEach((path, j) => back.push({ type: "set_property", target: pieces[i].id, path, value: from[j], mode: "static" }));
        });
        if (back.length) await edit(back);
        const h = await hideJoins(pieces[0], pieces, { shots: [], fps, ...choice });
        return { relaid: true, punchedIn: h.punchedIn?.length ?? 0, dissolved: h.dissolved?.length ?? 0, ...(choice.punchIn === false ? { kept: "dissolves, as the other joins (no punch-ins)" } : {}) };
      } catch (e) { return { relaid: false, why: String(e?.message ?? e) }; }
    };
    // A held filler said in one breath with the word it keeps, over a
    // noisy room (w247: "first things first, uh, | most" and "Like |
    // I'm" over street noise: no quiet, no dip and no hiss, so every
    // option took the next word and the agent kept the fillers): cut
    // where the sound turns between them (pm.media.locate's boundary,
    // else where the spectrum turns most), crossfaded, and kept only
    // when both ears hear the kept word whole (`twoEars`).
    const turnOptions = async (h) => {
      if (!Array.isArray(h.words) || !Array.isArray(h.source) || h.kind === "pause") return [];
      const r3 = (x) => Number(x.toFixed(3));
      const out = [];
      for (const [side, k] of [["after", h.words[1]], ["before", h.words[0]]]) {
        let l;
        try { l = await settled("transcribe_media", { assetId: h.mediaId, perceive: "locate", word: k }); } catch { continue; }
        const n = l?.[side];
        // Apart with no quiet between (a noisy room's gap): the middle of
        // the gap first, then where its spectrum turns.
        const gap = !n?.joined && Array.isArray(n?.gap) ? { at: (n.gap[0] + n.gap[1]) / 2, by: "gap", strength: Number((n.gap[1] - n.gap[0]).toFixed(3)) } : null;
        if (!n?.joined && !gap) continue;
        // The change of sound first (a dip, a hiss), then the strongest
        // turns of the spectrum (w247: the strongest can sit inside the
        // filler's last consonant; listening says which one keeps it out).
        const cands = [gap, n.boundary, ...(Array.isArray(n.turns) ? n.turns : [n.spectral])].filter((b) => b && typeof b.at === "number");
        const end = side === "after";
        for (const b of cands.filter((x, k) => cands.findIndex((y) => Math.abs(y.at - x.at) < 0.01) === k)) {
          const src = end ? [h.source[0], b.at] : [b.at, h.source[1]];
          if (!(src[1] - src[0] > 0.05)) continue;
          const how = b.by === "gap" ? `the middle of the ${b.strength} s with no quiet` : b.by === "spectrum" ? `the spectrum turns (${b.strength} dB)` : b.by === "dip" ? `a ${b.strength} dB dip` : "the voice turns into a hiss";
          out.push({ take: `"${h.text}" only, keeping "${n.word}": cut where ${how} between them (${r3(b.at)} s), crossfaded ${Math.round(RUN_IN_FADE * 1000)} ms, kept only if both ears hear "${n.word}" whole`,
            source: src.map(r3), fade: RUN_IN_FADE, fadeEdge: end ? "end" : "start", keeps: n.word, twoEars: true, boundary: { at: r3(b.at), by: b.by, strength: b.strength },
            asset: h.mediaId, kind: h.kind ?? "filler", reason: h.reason ?? "filler said in one breath with the next word", words: h.text, held: h.id, composition: h.composition });
        }
      }
      return out;
    };
    const applyOption = async (opt) => {
      const usage = "pm.cuts.apply(option): pass one of a held review item's options or restart alternatives as it came back (review[i].options[k] or review[i].alternatives[k]).";
      if (!isObj(opt) || (!Array.isArray(opt.source) && !isObj(opt.cut))) fail(usage);
      const asset = opt.asset ?? (() => { const all = [...new Set(playing().map((x) => x.assetId))]; return all.length === 1 ? all[0] : fail(`${usage} This option names no media and ${all.length} play here.`); })();
      const covering = (a, b) => playing(asset).find((x) => x.sourceIn <= a + 1e-3 && (x.sourceOut ?? x.sourceIn + x.duration * (x.speed ?? 1)) >= b - 1e-3);
      if (opt.cut === undefined || Array.isArray(opt.source) && opt.exact) {
        const [a, b] = opt.source;
        if (!(typeof a === "number" && typeof b === "number" && b > a)) fail(`${usage} Its source is not a [start, end] range.`);
        // A restart's candidate (review[i].alternatives[k], w229): its source
        // range, cut exactly, recorded as the retake it removes.
        const restart = typeof opt.alt === "string";
        const note = { kind: opt.kind ?? (restart ? "retake" : "filler"), reason: opt.reason ?? (restart ? `restart (${opt.alt}): ${opt.does ?? "chosen candidate"}` : `held cut settled: ${opt.take ?? "exact"}`), ...(opt.words ?? opt.cuts ? { words: opt.words ?? opt.cuts } : {}), exact: true,
          ...(typeof opt.fade === "number" ? { fade: opt.fade, fadeEdge: opt.fadeEdge === "start" ? "start" : "end" } : {}) };
        // Only what still plays of the range is cut (w237: the pass's own
        // dead-air cuts had taken part of it, and the option failed).
        const parts = playingParts(asset, a, b);
        if (!parts.length) {
          settleHeld(opt.held);
          return { applied: true, already: true, take: opt.take ?? opt.does ?? null, cutIds: [], source: [a, b], removed: 0, why: `Nothing of ${a}–${b} s plays now: cuts since took it all, so the held cut is settled.`, duration: call("get_timeline", { limit: 1 }).duration ?? 0 };
        }
        const cutIds = [], edges = [], held = [];
        // Cuts beside it put back to cut as one (w245: when the join was then
        // heard bad and put back, the dead-air cut beside it was lost and
        // 1.8 s of air played): cut again as they were on a put-back.
        const besides = [];
        let removed = 0, duration = 0, at = null;
        // A sliver of a piece left either side of it (w247: a settled filler
        // left 3 frames of air between it and a pause cut, a flash frame)
        // goes with it when no word plays in it, so the cut meets the cut
        // beside it and is cut as one with it.
        {
          const fpsNow = call("get_timeline", { limit: 1 }).fps ?? 30;
          const spoken = (await dialogueWords(asset).catch(() => [])).map((w, k) => wordOf(w, k)).filter((w) => String(w.text).trim());
          const wordIn = (x, y) => spoken.some((w) => (w.start + w.end) / 2 > x && (w.start + w.end) / 2 < y);
          for (const p of parts) {
            const sp = p.host.speed ?? 1, out = p.host.sourceOut ?? p.host.sourceIn + p.host.duration * sp;
            const sliver = (x, y) => y - x > 1e-3 && (y - x) / sp < SLIVER_FRAMES / fpsNow && !wordIn(x, y);
            if (sliver(p.host.sourceIn, p.a)) p.a = p.host.sourceIn;
            if (sliver(p.b, out)) p.b = out;
          }
        }
        // Latest first, so the earlier parts' times hold.
        for (const p of [...parts].sort((x, y) => y.host.from - x.host.from)) {
          let host = p.host, lo = p.a, hi = p.b;
          const notes = [];
          // A part that meets a cut at its piece's join is cut as one with
          // that cut (put back, then cut again with its own id, kind and
          // reason): no empty piece is left, and no second cut stacks on
          // one join (two records there can't be put back one at a time).
          const hostOut = p.host.sourceOut ?? p.host.sourceIn + p.host.duration * (p.host.speed ?? 1);
          const touching = (call("get_timeline", { limit: 1, cuts: true }).cuts ?? [])
            .filter((c) => (c.mediaId ?? asset) === asset && Array.isArray(c.source)
              && ((p.a <= p.host.sourceIn + 2e-3 && Math.abs(c.source[1] - p.a) < 0.02) || (p.b >= hostOut - 2e-3 && Math.abs(c.source[0] - p.b) < 0.02)))
            .sort((x, y) => y.time - x.time);
          if (touching.length) {
            for (const c of touching) {
              video({ operation: "restore_cut", cutId: c.id });
              lo = Math.min(lo, c.source[0]);
              hi = Math.max(hi, c.source[1]);
              notes.push({ range: c.source, note: { id: c.id, kind: c.kind ?? "other", reason: c.reason ?? "", ...(c.words ? { words: c.words } : {}), ...(c.check ? { check: c.check } : {}), ...(Array.isArray(c.parts) && c.parts.length ? { parts: c.parts } : {}), exact: true } });
            }
            host = covering(lo, hi) ?? fail(`No one clip plays ${lo.toFixed(3)}–${hi.toFixed(3)} s of this media once the cuts beside it were put back.`);
          }
          besides.push(...notes);
          const sp = host.speed ?? 1, comp = (t) => host.from + (t - host.sourceIn) / sp;
          // The cuts put back keep their ids and parts: straight to the cut.
          // Ranges that meet meet exactly (w247: a cut put back and cut again
          // beside this one, its source times rounded, left a microsecond of
          // piece between them, and a blank frame where it fell out).
          const meet = (rs) => {
            const order = rs.map((x, k) => [x, k]).sort((x, y) => x[0][0] - y[0][0]);
            for (let k = 1; k < order.length; k++) {
              const [prev, cur] = [order[k - 1][0], order[k][0]];
              if (Math.abs(cur[0] - prev[1]) < 1e-3) cur[0] = prev[1];
            }
            return rs;
          };
          const r = notes.length
            ? video({ operation: "cut", layerId: host.id, ranges: meet([[comp(p.a), comp(p.b)], ...notes.map((n) => [comp(n.range[0]), comp(n.range[1])])]), notes: [note, ...notes.map((n) => n.note)] })
            : await cutClip(host.id, [{ start: comp(p.a), end: comp(p.b), ...note }], undefined, false);
          cutIds.push(...(r.cutIds ?? []));
          edges.push(...(r.edges ?? []));
          held.push(...(r.held ?? []));
          // Net: the cuts put back and cut again take what they took before.
          removed += notes.length ? (p.b - p.a) / sp : r.removed ?? 0;
          duration = notes.length ? r.compositionDuration ?? 0 : r.duration;
          at = Number(comp(lo).toFixed(3));
        }
        let applied = cutIds.length > 0;
        // The join where the cut landed (its edges sit on frames, w245: a
        // dip between frames put it a frame from `at`, and the listen found no join).
        if (applied) {
          const rec = (call("get_timeline", { limit: 1, cuts: true }).cuts ?? []).filter((c) => cutIds.includes(c.id)).sort((x, y) => x.time - y.time)[0];
          if (rec && typeof rec.time === "number") at = Number(rec.time.toFixed(3));
        }
        // Every join it makes is heard (w244) and the verdict reported. A
        // crossfaded run-in cut, or one asked to listen (reels.make settling
        // its holds, w245), is heard before it stays: a word that comes out
        // clipped, doubled or garbled, or the cut word still playing, puts it
        // back, and the held cut stays for the person.
        // Heard as pm.review hears it (w251: a local listen cleared "do" and
        // "being" that the full review then flagged clipped): the same
        // listener, each join ranked by the review's own judge (rankJoin),
        // and the joins beside it whose windows this cut reaches heard too,
        // so a neighbour it changes is said here, not first in the review.
        let heard = null, second = null, rank = null, neighbours = [];
        if (applied && at !== null) {
          try {
            const reach = (call("get_timeline", { limit: 1, cuts: true }).cuts ?? []).map((c) => c.time).filter((t) => typeof t === "number" && Math.abs(t - at) > 0.02 && Math.abs(t - at) < NEIGHBOUR_REACH).map((t) => Number(t.toFixed(3)));
            const js = ((await settled("transcribe_media", { perceive: "joins", compositionId: currentCompId(), listen: true, at: [at, ...reach] })).joins ?? []).map(rankJoin);
            const j = js.find((x) => Math.abs(x.at - at) < 0.02) ?? null;
            heard = j?.listen?.verdict ?? null;
            rank = j?.rank ?? null;
            // One verdict (w261: put back with heard "clean", for a problem
            // the result never named): a join the review blocks for its
            // levels is heard as that problem.
            const blockedBy = heard === "clean" && rank === "blocking" ? (j.ranked ?? []).find((x) => x.rank === "blocking")?.problem : null;
            if (blockedBy) heard = /stops abruptly/.test(blockedBy) ? "abrupt-stop" : /cuts into/.test(blockedBy) ? "edge-in-word" : `blocking: ${blockedBy}`;
            neighbours = js.filter((x) => x !== j && x.rank === "blocking").map((x) => ({ at: Number(x.at.toFixed(3)), heard: x.listen?.verdict ?? null, rank: x.rank, problems: (x.problems ?? []).slice(0, 2) }));
            // The second ear (the aligner's own model) on the side the kept
            // word plays: after the cut when the filler's end was cut.
            const kept = j?.listen?.secondEar?.[opt.fadeEdge === "start" ? "out" : "in"];
            second = kept ? (kept.verdict === "whole" ? "clean" : `${kept.verdict}:${kept.word}`) : null;
          } catch { heard = null; }
          // A noisy room's crossfade (twoEars, w247) stays only when both
          // ears hear the kept word whole: the speech model's verdict is
          // clean and the second ear hears the kept word whole; unheard
          // counts as not whole.
          const earMiss = opt.twoEars === true && heard === "clean" && second !== "clean" ? (second ?? "unheard") : null;
          if (opt.twoEars === true && !heard) heard = "unheard";
          if ((typeof opt.fade === "number" || opt.listen === true) && heard && (heard !== "clean" && (/^(clipped|doubled|garbled|left|unheard|missing)/.test(heard) || rank === "blocking") || earMiss)) {
            if (earMiss) heard = `second-ear:${earMiss}`;
            for (const id of [...cutIds].reverse()) { try { video({ operation: "restore_cut", cutId: id }); } catch { /* restored already */ } }
            for (const n of [...besides].sort((x, y) => y.range[0] - x.range[0])) {
              const h = covering(n.range[0], n.range[1]);
              if (!h) continue;
              const sp = h.speed ?? 1, c = (t) => h.from + (t - h.sourceIn) / sp;
              try { video({ operation: "cut", layerId: h.id, ranges: [[c(n.range[0]), c(n.range[1])]], notes: [n.note] }); } catch { /* left as it plays */ }
            }
            return { applied: false, take: opt.take ?? null, cutIds: [], source: [a, b], heard, removed: 0, putBack: true, why: `The ${typeof opt.fade === "number" ? "crossfaded " : ""}cut was heard ${heard.startsWith("left:") ? `still playing "${heard.slice(5)}"` : heard.replace(":", ": ")}, so it was put back and the held cut stays.${typeof opt.fade === "number" ? ` Keep "${opt.words ?? "it"}", or take "${opt.keeps ?? "the word beside it"}" with it (the item's other option).` : ""}`, duration: call("get_timeline", { limit: 1 }).duration ?? 0 };
          }
        }
        const heardNote = heard && heard !== "clean" ? { warning: `The join was heard ${heard.startsWith("left:") ? `still playing "${heard.slice(5)}", a word this cut removes` : heard.replace(":", ": ")}: listen (pm.look.join), nudge it with pm.cuts.adjust, or restore it.` } : {};
        if (applied) settleHeld(opt.held);
        // The join it made is hidden as tighten hides its own (w245: apply
        // left a jump cut that review raised and only realternate fixed).
        const relaid = applied && opt.relay !== false ? await relayJoins(asset, at) : null;
        const trimmed = Math.abs(parts[0].a - a) > 2e-3 || Math.abs(parts[parts.length - 1].b - b) > 2e-3 || parts.length > 1;
        return { applied, take: opt.take ?? opt.does ?? null, cutIds, source: [a, b], heard, ...(rank ? { rank } : {}), ...(neighbours.length ? { neighbours, neighboursNote: `${neighbours.length} join${neighbours.length === 1 ? "" : "s"} beside this one ${neighbours.length === 1 ? "is" : "are"} blocking as pm.review ranks ${neighbours.length === 1 ? "it" : "them"} now: listen there (the cut may have changed ${neighbours.length === 1 ? "its" : "their"} window).` } : {}), ...heardNote, ...(relaid ? { joins: relaid } : {}), ...(trimmed ? { cutSource: parts.map((p) => [Number(p.a.toFixed(3)), Number(p.b.toFixed(3))]), note: "Cuts since had taken part of this range; the part that still played was cut." } : {}), at, removed: Number(removed.toFixed(3)), ...(edges.length ? { edges } : {}), ...(held.length ? { held } : {}), duration };
      }
      // A word cut: the words by their source times when the option has them
      // (indices into whichever words tighten read), else by index.
      const words = (await dialogueWords(asset).catch(() => [])).map((w, i) => (Array.isArray(w) ? { i, text: w[0], start: w[1], end: w[2] } : { i, ...w }));
      let { from, to } = opt.cut;
      if (Array.isArray(opt.span)) {
        const inSpan = words.filter((w) => String(w.text).trim() && (w.start + w.end) / 2 > opt.span[0] - 1e-3 && (w.start + w.end) / 2 < opt.span[1] + 1e-3);
        if (inSpan.length) [from, to] = [inSpan[0].i, inSpan[inSpan.length - 1].i];
      }
      const first = words[from], last = words[to];
      if (!first || !last) fail(`Words ${from}–${to} aren't in this media's dialogue read.`);
      const host = covering(first.start, last.end) ?? fail(`No one clip plays "${first.text} … ${last.text}" now (cut or split since): nothing to apply.`);
      // The held cut it settles is the one held (w261: a word cut the gate
      // held again was held a second time, and settle left duplicates).
      const t = await tighten(host.id, { cuts: [{ ...opt.cut, from, to }], deadAir: false, minPiece: false, punchIn: false, hold: false });
      if (!(t.cuts > 0)) {
        const why = (t.review ?? []).map((x) => x.why).find((w) => typeof w === "string" && w) ?? t.summary ?? "The gate held the word cut.";
        return { applied: false, take: opt.take ?? null, cutIds: [], heard: null, removed: 0, why, duration: call("get_timeline", { limit: 1 }).duration ?? 0 };
      }
      // What its join sounds like (tighten heard it, or listen now).
      let heard = (t.ranges ?? []).map((x) => x.heard).find((v) => typeof v === "string" && v !== "clean") ?? (t.ranges ?? []).map((x) => x.heard).find((v) => typeof v === "string") ?? null;
      const at = (t.ranges ?? []).map((x) => x.at).find((v) => typeof v === "number");
      if (heard === null && t.cuts > 0 && typeof at === "number") {
        try { heard = ((await settled("transcribe_media", { perceive: "joins", compositionId: currentCompId(), listen: true, at: [at] })).joins ?? [])[0]?.listen?.verdict ?? null; } catch { heard = null; }
      }
      // Asked to listen (pm.cuts.settle): a word cut heard clipped, doubled,
      // garbled or still playing goes back, and the cut stays held.
      if (t.cuts > 0 && opt.listen === true && heard && /^(clipped|doubled|garbled|left|missing)/.test(heard)) {
        for (const id of [...(t.cutIds ?? [])].reverse()) { try { video({ operation: "restore_cut", cutId: id }); } catch { /* restored already */ } }
        return { applied: false, take: opt.take ?? null, cutIds: [], heard, removed: 0, putBack: true, why: `The word cut was heard ${heard.replace(":", ": ")}, so it was put back and the held cut stays.`, duration: call("get_timeline", { limit: 1 }).duration ?? 0 };
      }
      if (t.cuts > 0) settleHeld(opt.held);
      return { applied: t.cuts > 0, take: opt.take ?? null, cutIds: t.cutIds, heard, ...(heard && heard !== "clean" ? { warning: `The join was heard ${heard.startsWith("left:") ? `still playing "${heard.slice(5)}"` : heard.replace(":", ": ")}: listen, nudge it with pm.cuts.adjust, or restore it.` } : {}), ranges: t.ranges, review: t.review, removed: t.removed, duration: t.duration, summary: t.summary };
    };

    // Talking footage tightened the way an editor does it, by words: cuts
    // name transcript words (from..to, inclusive) and pauses name the word
    // they follow and how much air to leave. The app places every edge on
    // measured quiet; an edge it can't place safely comes back for review
    // with the measurement. Jump cuts inside one shot get an alternating
    // punch-in. Returns exactly what was taken out, each with a kind and a
    // reason.
    const TRANSFORM = ["scale.x", "scale.y", "position.x", "position.y"];
    // Each video piece's framing as it is: its source range and its plain
    // transform (null when animated or driven by an expression).
    const framingsNow = async () => {
      const vids = strips().filter((x) => x.type === "video" && x.assetId && typeof x.sourceIn === "number");
      const ds = new Map((await getLayers(vids.map((x) => x.id)).catch(() => [])).map((d) => [d.id, d]));
      return vids.map((x) => {
        const t = ds.get(x.id) ? TRANSFORM.map((path) => ds.get(x.id).properties.find((y) => y.path === path)) : [];
        const plain = t.length === 4 && t.every((y) => y && typeof y.value === "number" && !y.keyframes.length && !y.expression);
        return { id: x.id, asset: x.assetId, src: [x.sourceIn, x.sourceOut ?? x.sourceIn + x.duration * (x.speed ?? 1)], t: plain ? t.map((y) => y.value) : null };
      });
    };
    // A put-back cut joins the pieces either side into one clip with one
    // framing (w260: restored media across a camera change played the
    // speaker's whole shot at the interviewer's framing, half out of
    // frame). Where the pieces it joined were framed apart and the clip now
    // crosses a shot change, it is split there and each part takes its
    // shot's framing: framed again per shot where the composition was
    // reframed, else the plain framing its side had.
    const reframeRestored = async (clipId, before) => {
      const x = strips().find((y) => y.id === clipId);
      if (!x || x.type !== "video" || !x.assetId || typeof x.sourceIn !== "number") return null;
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30, speed = x.speed ?? 1;
      const [a, b] = [x.sourceIn, x.sourceOut ?? x.sourceIn + x.duration * speed];
      const sides = before.filter((f) => f.asset === x.assetId && f.src[0] < b - 1 / fps && f.src[1] > a + 1 / fps);
      const same = (u, v) => u.t && v.t && u.t.every((q, j) => Math.abs(q - v.t[j]) < 1e-3);
      if (sides.length < 2 || sides.every((f) => same(f, sides[0]))) return null;
      const cuts = (await shotsIn(x.assetId, a, b, fps)).filter((t) => t > a + 1 / fps && t < b - 1 / fps);
      if (!cuts.length) return null;
      const comp = currentCompId();
      if (reframeState().plans.some((p) => p.comp === comp && sides.some((f) => f.id === p.id))) {
        const rr = await reframeClipsNow([clipId]);
        return { split: (rr.split ?? []).map((q) => q.source), note: `The restored clip crossed a camera change (source ${cuts.map((t) => t.toFixed(2)).join(", ")} s): split there and each shot framed again.` };
      }
      const parts = [clipId];
      for (const t of [...cuts].reverse()) {
        const tail = video({ operation: "split", layerId: clipId, at: x.from + (t - a) / speed }).tailId;
        if (tail) parts.push(tail);
      }
      const commands = [];
      for (const pid of parts) {
        const q = strips().find((y) => y.id === pid);
        if (!q) continue;
        const mid = q.sourceIn + (q.duration * (q.speed ?? 1)) / 2;
        const was = sides.find((f) => f.t && f.src[0] <= mid && f.src[1] >= mid) ?? sides.filter((f) => f.t).sort((u, v) => Math.min(Math.abs(u.src[0] - mid), Math.abs(u.src[1] - mid)) - Math.min(Math.abs(v.src[0] - mid), Math.abs(v.src[1] - mid)))[0];
        if (was) TRANSFORM.forEach((path, j) => commands.push({ type: "set_property", target: pid, path, value: was.t[j], mode: "static" }));
      }
      if (commands.length) await edit(commands);
      return { split: cuts.map((t) => Number(t.toFixed(3))), note: `The restored clip crossed a camera change (source ${cuts.map((t) => t.toFixed(2)).join(", ")} s): split there, each part with the framing its shot had.` };
    };
    const WORD_KINDS = ["filler", "retake", "aside", "other"];
    // The narrowest word cut (s): a tiny word's timing is not its sound.
    const MIN_WORD_CUT = 0.08;
    // Joins this near a new one (s) share its listening window (a second
    // either side, stretched to a word up to 0.6 s): heard again with it.
    const NEIGHBOUR_REACH = 3.3;
    // Words that can go with a filler said in one breath with them.
    // Speaking-level sound in a gap under this (seconds, all told) is a blip,
    // not words the transcript missed.
    const BLIP_SOUND = 0.2;
    // Speaking-level sound this long inside a pause cut stops it (a word,
    // not a click or a breath's peak).
    const SPEECH_IN_PAUSE = 0.06;
    // A rough cut (pm.timeline.roughCut) hears a join only where an edge
    // has less measured quiet than this before the voice (s), and cuts
    // pauses this long or longer by default.
    const NEAR_SPEECH = 0.04, ROUGH_DEAD_AIR = 0.5;
    const DISPOSABLE = new Set(["and", "but", "so", "or", "like", "um", "uh", "er", "erm", "ah", "well"]);
    // A word said twice for emphasis ("very, very"), not a restart (w245).
    const EMPHASIS_WORDS = /^(very|really|so|super|too|much|far|way|many|more|never|ever)$/;
    // Of those, the ones that carry a sentence's meaning (joined: "take" leaves them).
    const CONJUNCTIONS = new Set(["and", "but", "so", "or", "because", "cause"]);
    // A kept word's release (a stop's burst after its closure, a decay) may
    // sound this long past its time; quiet this long ends it (s).
    const RELEASE_REACH = 0.15, RELEASE_GAP = 0.06;
    // The least air left between sentences, natural pacing (s). The air
    // heard runs past it: edges sit on quiet past the words, and air counts
    // from where a word stops sounding (its release), so 0.15 here (w241)
    // stacked on w236's centring and round 10 heard 0.19–0.26 (w244).
    const BETWEEN_MIN = 0.09;
    // A held edge's exact-cut option needs its lowest point this far (dB)
    // under the speech either side.
    const HELD_DIP_DB = 3;
    // A reel's pauses: dead air from this long, pieces down to this short (w245).
    const REEL_DEAD_AIR = 0.2, REEL_MIN_PIECE = 0.6;
    // Frames read per piece for a reel's faces and insets (w245).
    const REEL_FACE_FRAMES = 3;
    // The joins after an adjusted cut heard again (w245).
    const DOWNSTREAM_JOINS = 2;
    // The crossfade across a held filler cut where it runs into a word kept (s).
    const RUN_IN_FADE = 0.03;
    // A piece shorter than this many frames left between two cuts flashes
    // (review's flash frames are under 3): an applied cut takes it along.
    const SLIVER_FRAMES = 4;
    // A pause trimmed less for a short piece beside it (folded) still cuts
    // at least this much (s); less, it is kept whole.
    const MIN_FOLD_TRIM = 0.06;
    // The asset's words as the dialogue read gives them (aligned, brought
    // to the measured sound, with the words its holes held): the same edges
    // and indices as pm.media.understand(…, { dialogue: true }).dialogue.words,
    // pm.media.words(…, { dialogue: true }) and the cut gate. Without a
    // word-timing model, the transcript's words.
    const dialogueRead = async (asset) => {
      try {
        const d = await dialogueRaw(asset);
        if (Array.isArray(d.words) && d.words.length) return { read: true, words: d.words.map(([text, start, end, speaker]) => ({ text, start, end, ...(typeof speaker === "number" ? { speaker } : {}) })), gaps: d.gaps ?? [], speakers: d.speakers ?? null, overlapped: d.overlapped ?? [], voice: Array.isArray(d.voice) ? d.voice : null, music: Array.isArray(d.music) ? d.music : [] };
      } catch { /* no word-timing model: the transcript below */ }
      return { read: false, words: (await pm.media.transcribe({ asset })).words };
    };
    const dialogueWords = async (asset) => (await dialogueRead(asset)).words;
    // What tighten keeps whole on a clip (source seconds): the protected
    // sections pm.media.structure finds on its media (unless protect: false
    // or structure: false) and the agent's own protect: [[s, e]]; with the
    // sections found either way (pauses.leave may exceed 2 s in one) and
    // where the picture changes.
    const programmeOf = async (assetId, o) => {
      const asked = [];
      if (o.protect !== undefined && o.protect !== false) {
        if (!Array.isArray(o.protect) || !o.protect.every((x) => Array.isArray(x) && x.length === 2 && x.every((v) => typeof v === "number" && Number.isFinite(v)) && x[1] > x[0]))
          fail(`protect is a list of source spans to keep whole, [[start, end], …] in seconds (end after start), or false; got ${JSON.stringify(o.protect)}.`);
        for (const [a, b] of o.protect) asked.push({ start: a, end: b, kind: "asked", why: "protected as asked" });
      }
      let st = null;
      if (o.structure !== false) { try { st = await structureOf(assetId); } catch { /* no structure read: only what was asked */ } }
      const detected = (st?.sections ?? []).filter((x) => x.protect).map((x) => ({ start: x.start, end: x.end, kind: x.kind, why: x.why }));
      const spans = [...asked, ...(o.protect === false ? [] : detected)].sort((a, b) => a.start - b.start);
      return { spans, detected, shotChanges: st?.shotChanges ?? [] };
    };
    // A programme's structure (w251): real footage is not only talking. Its
    // non-speech sections — music (a bed, a sting), graphics and title cards,
    // cutaways and b-roll, a fade to black — are read where nobody speaks,
    // from the sound (music over the recording's own noise, tonal, not
    // speech-like) and the picture (a shot mostly unspoken: text on it is a
    // card, a different picture a cutaway, black a fade). Each section's span
    // takes in its own transitions (the dissolve or fade into and out of a
    // card), so a cut that meets it keeps them. Protected sections are what
    // tighten, reels.make and cleanup never shorten.
    const STRUCTURE_GAP = 1, MUSIC_MIN = 2, SHOT_UNSPOKEN = 0.25, SHOT_SPOKEN_MAX = 1, WORD_CAP = 0.6, ON_CAMERA = 0.7, SHOT_FACELESS = 0.5;
    const structureKept = new Map();
    const structureOf = async (asset, o = {}) => {
      const m = media().find((x) => x.id === asset) ?? fail(`No media asset "${asset}". pm.media.list() lists them.`);
      if (!o.fresh && structureKept.has(asset)) return structureKept.get(asset);
      const duration = m.duration ?? 0;
      const [read, pic] = await Promise.all([
        m.kind === "video" || m.kind === "audio" ? dialogueRead(asset).catch(() => ({ read: false, words: [], music: [] })) : { read: false, words: [], music: [] },
        m.kind === "video" ? parallel("sample_media_frames", { assetId: asset, structure: true }).catch((e) => ({ error: String(e?.message ?? e) })) : null,
      ]);
      const words = (read.words ?? []).filter((w) => String(w.text ?? "").trim() && w.end > w.start).map((w) => [w.start, w.end]).sort((a, b) => a[0] - b[0]);
      const end = Math.max(duration, words.length ? words[words.length - 1][1] : 0, pic?.window?.[1] ?? 0);
      // Where nobody speaks: gaps of STRUCTURE_GAP s or more, the head and tail too.
      const quiet = [];
      let at = 0;
      for (const [a, b] of words) { if (a - at >= STRUCTURE_GAP) quiet.push([at, a]); at = Math.max(at, b); }
      if (end - at >= STRUCTURE_GAP) quiet.push([at, end]);
      if (!words.length && end > 0) quiet.splice(0, quiet.length, [0, end]);
      const spoken = (a, b) => words.reduce((n, [x, y]) => n + Math.max(0, Math.min(b, y) - Math.max(a, x)), 0);
      // Speech by its words, each at most WORD_CAP s (a word the transcript
      // stretched over a music bed, "mean." for 2.9 s, is no 2.9 s of talk).
      const said = (a, b) => words.reduce((n, [x, y]) => n + Math.max(0, Math.min(b, Math.min(y, x + WORD_CAP)) - Math.max(a, x)), 0);
      const r3 = (x) => Number(x.toFixed(3));
      const found = [];
      for (const run of read.music ?? []) {
        const long = run.end - run.start >= MUSIC_MIN;
        found.push({ kind: long ? "music" : "sound", start: run.start, end: run.end, confidence: long ? run.confidence : Number((run.confidence * 0.6).toFixed(2)),
          why: long ? `tonal sound ${run.overNoiseDb} dB over the recording's noise where nobody speaks (a music bed or sting)` : `a short burst of tonal sound ${run.overNoiseDb} dB over the noise (a laugh, a reaction or a sting): not protected unless you protect it`, music: long });
      }
      const shots = Array.isArray(pic?.shots) ? pic.shots : [];
      // Is the talking on camera? Most of the speech in shots with a face.
      const faceRead = shots.filter((x) => Array.isArray(x.faces));
      const talk = faceRead.reduce((n, x) => n + said(x.start, x.end), 0);
      const onCamera = faceRead.length > 1 && talk > 0 && faceRead.filter((x) => x.faces.length).reduce((n, x) => n + said(x.start, x.end), 0) >= ON_CAMERA * talk;
      const iou = (a, b) => { const w = Math.max(0, Math.min(a[2], b[2]) - Math.max(a[0], b[0])), h = Math.max(0, Math.min(a[3], b[3]) - Math.max(a[1], b[1])); const i = w * h; return i / Math.max(1e-9, (a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - i); };
      // The speaker's faces: those in shots that are spoken in (a second
      // or more of speech, a quarter of the shot or more).
      const speakerFaces = faceRead.filter((x) => x.faces.length && said(x.start, x.end) > SHOT_SPOKEN_MAX && said(x.start, x.end) >= SHOT_UNSPOKEN * (x.end - x.start)).flatMap((x) => x.faces);
      for (const sh of shots) {
        const len = sh.end - sh.start;
        if (len < 0.4) continue;
        // Programme picture holds (almost) no speech: under a quarter of it
        // and a second at most (a word at its edge); a speaker's own shot,
        // however long its pauses, holds more. Where the talking is on
        // camera, a shot with no face whose words fill under half of it is
        // programme too: its words are likely the transcript hearing the
        // music (w251: "mean." and "I would tell uh" over two question cards).
        const heard = said(sh.start, sh.end), share = heard / len;
        const strict = share < SHOT_UNSPOKEN && heard <= SHOT_SPOKEN_MAX;
        // No face, or none where the speaker's face sits in the shots they
        // clearly speak in (a photo of someone else on a card).
        const strangers = Array.isArray(sh.faces) && sh.faces.every((r) => !speakerFaces.some((q) => iou(r, q) >= 0.3));
        const faceless = onCamera && strangers && share < SHOT_FACELESS;
        const insideWords = words.filter(([x, y]) => (x + y) / 2 > sh.start && (x + y) / 2 < sh.end).length;
        if (!strict && !faceless) continue;
        const textArea = (sh.text ?? []).reduce((n, r) => n + (r[2] - r[0]) * (r[3] - r[1]), 0);
        const faces = sh.faces ?? null;
        const [kind, why, confidence] = sh.black
          ? ["fade", "the picture goes to black where nobody speaks (a designed pause)", 0.75]
          : textArea >= 0.01
            ? ["card", `a shot with text on it (${Math.round(textArea * 100)}% of the frame) where ${share ? `almost ` : ""}nobody speaks: a title or question card`, 0.85]
            : ["cutaway", `a shot ${faces && faces.length ? "with a face (not the speaker's) and no one speaking in it" : "with no face"} where ${share ? "almost " : ""}nobody speaks: a cutaway or b-roll`, faces && !faces.length ? 0.7 : 0.6];
        // The shot's own transitions are part of it (a gradual one known to
        // a frame step, so a step more); a hard cut's side ends on the next
        // shot's first frame, narrowed to the frame.
        const pad = pic?.step ?? 0.25;
        const a = sh.opened && sh.opened.kind !== "cut" ? Math.max(0, sh.opened.start - pad) : sh.start;
        const b = sh.closed ? (sh.closed.kind !== "cut" ? sh.closed.end + pad : sh.closed.end) : sh.end;
        const inside = faceless ? insideWords : 0;
        found.push({ kind, start: a, end: b, confidence: inside ? Math.min(confidence, 0.75) : confidence, why: inside ? `${why}; the ${inside} word${inside === 1 ? "" : "s"} the transcript has in it ${inside === 1 ? "is" : "are"} likely music misheard (no face on screen where the talking is on camera)` : why, shot: [sh.start, sh.end], ...(inside ? { whole: true, wordsInside: inside } : {}), transitions: { in: sh.opened?.kind ?? null, out: sh.closed?.kind ?? null }, ...(faces ? { faces: faces.length } : {}), ...(sh.text ? { text: sh.text.length } : {}) });
      }
      // A fade out and back in around a stretch nobody speaks in.
      for (const bd of pic?.boundaries ?? []) {
        if (bd.kind !== "fadeOut") continue;
        const back = (pic.boundaries ?? []).find((x) => x.kind === "fadeIn" && x.start >= bd.end - 1e-3 && x.start - bd.end < 10);
        const [a, b] = [bd.start, back ? back.end : bd.end];
        if (spoken(a, b) / Math.max(1e-3, b - a) < SHOT_UNSPOKEN) found.push({ kind: "fade", start: Math.max(0, a - (pic?.step ?? 0.25)), end: b + (pic?.step ?? 0.25), confidence: 0.75, why: `a fade ${back ? "to black and back" : "out"} where nobody speaks`, transitions: { in: "fadeOut", out: back ? "fadeIn" : null } });
      }
      // Each found section is kept where nobody speaks (its transitions
      // with it), then the ones that meet merge into one, the strongest
      // naming it.
      const rank = { card: 4, fade: 3, cutaway: 2, music: 1, sound: 0 };
      const pieces = [];
      for (const f of found) {
        // A faceless shot read as programme over words the transcript misheard is kept whole.
        if (f.whole) { pieces.push(f); continue; }
        for (const [qa, qb] of quiet) {
          const [a, b] = [Math.max(f.start, qa - 0.05), Math.min(f.end, qb + 0.05)];
          if (b - a >= Math.min(0.5, (f.end - f.start) * 0.5)) pieces.push({ ...f, start: a, end: b });
        }
      }
      pieces.sort((x, y) => x.start - y.start);
      const sections = [];
      for (const p of pieces) {
        const last = sections[sections.length - 1];
        if (last && p.start <= last.end + 0.05 && (p.kind === "sound") === (last.kind === "sound")) {
          const lead = rank[p.kind] > rank[last.kind] ? p : last;
          last.evidence.push(p.kind);
          Object.assign(last, { kind: lead.kind, why: lead === p ? `${p.why}; ${last.why}` : `${last.why}; ${p.why}`, end: Math.max(last.end, p.end), confidence: Math.min(0.97, Math.max(last.confidence, p.confidence) + 0.1),
            music: last.music || p.music || undefined, transitions: lead.transitions ?? last.transitions, shot: lead.shot ?? last.shot, wordsInside: lead.wordsInside ?? last.wordsInside, faces: lead.faces ?? last.faces, text: lead.text ?? last.text });
        } else sections.push({ ...p, evidence: [p.kind] });
      }
      const out = {
        asset, duration: r3(end),
        sections: sections.map((x) => ({ kind: x.kind, start: r3(x.start), end: r3(x.end), seconds: r3(x.end - x.start), confidence: x.confidence, protect: x.kind !== "sound", why: x.why,
          ...(x.music && x.kind !== "music" ? { music: true } : {}), ...(x.wordsInside ? { wordsInside: x.wordsInside } : {}), ...(x.transitions ? { transitions: x.transitions } : {}), ...(x.shot ? { shot: x.shot.map(r3) } : {}), ...(x.faces !== undefined ? { faces: x.faces } : {}), evidence: [...new Set(x.evidence)] })),
        shots: shots.length,
        // Where the picture changes (source seconds): a join there is a real
        // shot change, never a jump to hide.
        shotChanges: (pic?.boundaries ?? []).map((x) => r3((x.start + x.end) / 2)),
        ...(pic?.error ? { note: `The picture could not be read (${pic.error}): sections come from the sound alone.` } : !read.read ? { note: "No dialogue read: sections come from the picture alone and every shot counts as unspoken where no transcript says otherwise." } : {}),
      };
      structureKept.set(asset, out);
      return out;
    };
    // The dialogue read as the host gives it, its words spelled as
    // corrected (w234: timeline.transcript showed "INEV" while the captions
    // said "I interview"): every read, the edit's transcript and the
    // captions use one corrected word list. Indices and times never change.
    const dialogueRaw = async (asset) => {
      const d = await settled("transcribe_media", { assetId: asset, perceive: "dialogue" });
      if (!Array.isArray(d.words) || !d.words.length) return d;
      const texts = corrected(d.words.map((w) => w[0]));
      return texts.every((t, i) => t === d.words[i][0]) ? d : { ...d, words: d.words.map((w, i) => [texts[i], ...w.slice(1)]) };
    };
    // Word texts with this run's corrections (heard → said, one word or a
    // phrase, matched without case or edge punctuation): a phrase said in
    // more words than were heard puts the rest on its last word; in fewer,
    // the words left over read "" (their times stay).
    const corrected = (texts) => {
      const map = captionCorrections();
      const bare = (w) => String(w).toLowerCase().replace(/[’‘]/g, "'").replace(/^[^\p{L}\p{N}']+|[^\p{L}\p{N}']+$/gu, "");
      const rules = Object.keys(map).map((k) => ({ heard: String(k).trim().split(/\s+/).map(bare), said: String(map[k]).trim().split(/\s+/).filter(Boolean) }))
        .filter((r) => r.heard.length && r.heard.every(Boolean) && r.said.length).sort((x, y) => y.heard.length - x.heard.length);
      if (!rules.length) return texts;
      const b = texts.map(bare), out = [...texts];
      for (let i = 0; i < out.length; i++) {
        const r = rules.find((r) => r.heard.every((h, j) => b[i + j] === h));
        if (!r) continue;
        const k = r.heard.length, m = r.said.length;
        // Words both sides share at the start and end stay on their own
        // words ("INEV billionaires" → "I interview billionaires": "I
        // interview" lands on "INEV"); the rest is spread over the rest.
        let pre = 0, suf = 0;
        while (pre < Math.min(k, m) - 1 && bare(r.said[pre]) === r.heard[pre]) pre++;
        while (suf < Math.min(k, m) - pre - 1 && bare(r.said[m - 1 - suf]) === r.heard[k - 1 - suf]) suf++;
        const core = r.said.slice(pre, m - suf), kc = k - pre - suf;
        const saidAt = (j) => {
          if (j < pre) return r.said[j];
          if (j >= k - suf) return r.said[m - (k - j)];
          const c = j - pre;
          return c < kc - 1 ? (core[c] ?? "") : core.slice(c).join(" ");
        };
        for (let j = 0; j < k; j++) {
          let said = saidAt(j);
          // The heard word's own punctuation stays when the fix has none.
          const tail = String(texts[i + j]).match(/[^\p{L}\p{N}']+$/u)?.[0] ?? "";
          if (said && tail && !/[^\p{L}\p{N}']$/u.test(said)) said += tail;
          if (said && /^\p{Lu}/u.test(String(texts[i + j])) && j === 0 && /^\p{Ll}/u.test(said) && !/^\p{Lu}/u.test(String(r.said[0]))) said = said[0].toUpperCase() + said.slice(1);
          out[i + j] = said;
        }
        i += k - 1;
      }
      return out;
    };
    // The dialogue read on its own (w230: understand plus the skills ran past
    // the 16 KB a script returns for every agent). compact: words as
    // [i, text, start, end, speaker?] (times to 0.01 s, speaker only with
    // two voices or more), sentences as lines, and gaps, fillers, restarts and
    // cues by word index. A long clip's words come a page at a time (w232:
    // the 5.6-minute clip returned none): the first page has everything
    // else and as many words as fit; `nextCursor` reads the next page.
    const COMPACT_BUDGET = Math.floor(RETURN_BYTES * 0.82);
    const dialogueOf = async (asset, o = {}) => {
      if (typeof asset !== "string" || !asset) fail("pm.media.dialogue(asset, { compact?, cursor? }): a media asset id (pm.media.list()).");
      if (o.cursor !== undefined && !(Number.isInteger(o.cursor) && o.cursor >= 0)) fail(`pm.media.dialogue: cursor is the word index to read from (the last page's nextCursor); got ${JSON.stringify(o.cursor)}.`);
      const d = await dialogueRaw(asset);
      const word = ([text, start, end, speaker]) => ({ text, start: Number(start.toFixed(3)), end: Number(end.toFixed(3)), ...(typeof speaker === "number" ? { speaker } : {}) });
      // One name for the restarts in both reads (w244: Sol read `retakes`
      // off the compact read, `restarts` off the full one): each read has
      // both, the other name an alias a script can use but that isn't
      // returned twice.
      const alias = (x, name, of) => Object.defineProperty(x, name, { get() { return this[of]; }, enumerable: false, configurable: true });
      // The voice stretches are the cut's own measure, not for reading.
      if (o.compact === false) return alias({ ...Object.fromEntries(Object.entries(d).filter(([k]) => k !== "voice")), words: (d.words ?? []).map(word), holes: (d.holes ?? []).map((h) => ({ ...h, words: (h.words ?? []).map(word) })) }, "restarts", "retakes");
      const c2 = (x) => (typeof x === "number" ? Math.round(x * 100) / 100 : x);
      const words = (d.words ?? []).map(([text, start, end, speaker]) => ({ text: String(text).trim(), start, end, speaker: typeof speaker === "number" ? speaker : 0 }));
      const voices = d.speakers?.count ?? 1;
      const tuples = words.map((w, i) => (voices > 1 ? [i, w.text, c2(w.start), c2(w.end), w.speaker] : [i, w.text, c2(w.start), c2(w.end)]));
      // Sentences (or 14 words, or a 0.6 s pause) per line: [first, start, end, text, speaker?].
      const lines = [];
      let from = 0;
      for (let i = 0; i < words.length; i++) {
        const w = words[i], next = words[i + 1];
        const ends = !next || /[.?!]["')\]]*$/.test(w.text) || next.start - w.end >= 0.6 || i - from + 1 >= 14 || (voices > 1 && next.speaker !== w.speaker);
        if (!ends) continue;
        const text = words.slice(from, i + 1).map((x) => x.text).join(" ");
        lines.push(voices > 1 ? [from, c2(words[from].start), c2(w.end), text, words[from].speaker] : [from, c2(words[from].start), c2(w.end), text]);
        from = i + 1;
      }
      const out = {
        asset, words: tuples, lines,
        room: d.room ?? null, speakers: voices, recoveredWords: d.recoveredWords ?? 0, ...(d.heardFillers ? { heardFillers: d.heardFillers } : {}), ...((d.reheard ?? []).length ? { reheard: d.reheard } : {}), ...((d.overlapped ?? []).length ? { overlapped: d.overlapped } : {}),
        // [afterWord, beforeWord, start, end, says]: quiet, or seconds of unexplained sound ("no speech": read again, no words).
        gaps: (d.gaps ?? []).map((g) => [g.afterWord, g.beforeWord, c2(g.start), c2(g.end), g.quiet ? "quiet" : `${g.noSpeech ? "no speech, sound" : "sound"} ${c2((g.sound ?? []).reduce((n, [x, y]) => n + y - x, 0))} s`]),
        // [word (null: heard, no word), text, start, end, by]
        fillers: (d.fillers ?? []).map((f) => [f.word ?? null, f.text ?? null, c2(f.start), c2(f.end), f.note?.startsWith("heard, not written") ? "sound, not written" : f.note ? "sound, written as a word" : f.by]),
        ...((d.relocated ?? []).length ? { relocated: d.relocated.map((r) => [r.word, r.text, c2(r.was[0]), c2(r.now[0]), c2(r.now[1])]) } : {}),
        // Each restart: its kind, the phrase, and its deliveries as [fromWord, toWord] (usually keep the last).
        restarts: (d.retakes ?? []).map((r) => ({ kind: r.kind, phrase: r.phrase, deliveries: (r.deliveries ?? []).map((x) => [x.fromWord, x.toWord]), ...(r.sameWord?.some((x) => x.capable) ? { sameWord: true } : {}) })),
        cues: (d.cues ?? []).map((c) => [c.fromWord, c.toWord, c.text]),
        holes: (d.holes ?? []).length,
      };
      // Words a page at a time, each page whole on its own (w234: later
      // pages held words alone and the first left 138 lines out): from the
      // cursor, a run of words with the lines, gaps, fillers, restarts and
      // cues of those words, and the rest of the read.
      const cursor = Math.min(o.cursor ?? 0, tuples.length);
      if (!tuples.length || (cursor === 0 && JSON.stringify(out).length <= COMPACT_BUDGET)) return alias({ ...out, wordsTotal: tuples.length }, "retakes", "restarts");
      const paged = resultCall({ op: "paginate", value: out, budget: COMPACT_BUDGET, from: cursor });
      const page = { ...(paged.value ?? { ...out, words: [] }), wordsTotal: tuples.length };
      if (cursor > 0) page.cursor = cursor;
      if (typeof paged.next === "number") {
        const [a, b] = paged.words ?? [cursor, paged.next - 1];
        page.nextCursor = paged.next;
        page.note = `Words ${a}–${b} of ${tuples.length}, with their sentence lines, gaps, fillers, restarts and cues (the ${RETURN_KB} KB a script returns holds a page). Read the next with pm.media.dialogue(asset, { compact: true, cursor: ${paged.next} }), or a span with pm.media.words(asset, { dialogue: true, start, end }) (each tuple starts with its index).`;
      }
      return alias(page, "retakes", "restarts");
    };
    // The edit as heard: every word the composition's clips play, in
    // playback order with composition times (the dialogue read's words,
    // each once when picture and sound play it together).
    const editTranscript = async (known) => {
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
      // Only what plays sound: a muted cutaway's words are not the edit's.
      const pieces = strips().filter((x) => (x.type === "video" || x.type === "audio") && x.assetId && x.visible !== false && x.audible !== false && typeof x.sourceIn === "number")
        .sort((a, b) => a.from - b.from);
      const reads = new Map();
      for (const a of new Set(pieces.map((x) => x.assetId))) reads.set(a, known?.has(a) ? known.get(a) : await dialogueWords(a).catch(() => []));
      const out = [];
      for (const p of pieces) {
        const speed = p.speed ?? 1, out_ = p.sourceOut ?? p.sourceIn + p.duration * speed;
        (reads.get(p.assetId) ?? []).forEach((w, i) => {
          const [text, start, end] = Array.isArray(w) ? w : [w.text, w.start, w.end];
          const mid = (start + end) / 2;
          if (!String(text).trim() || mid <= p.sourceIn || mid >= out_) return;
          // A sliver under 50 ms at a piece's very edge is what a cut left of a
          // word, not a word that plays (w227: a 0.02 s "uh," captioned).
          if (end - start < 0.05 && (start - p.sourceIn < 0.01 || out_ - end < 0.01)) return;
          const at = p.from + (start - p.sourceIn) / speed;
          if (out.some((x) => x.asset === p.assetId && x.index === i && Math.abs(x.start - at) < 0.5 / fps)) return;
          out.push({ text: String(text).trim(), start: Number(at.toFixed(3)), end: Number((p.from + (end - p.sourceIn) / speed).toFixed(3)), index: i, source: [start, end], clip: p.id, asset: p.assetId });
        });
      }
      out.sort((a, b) => a.start - b.start);
      // What the last listening pass heard (pm.review({ listen: true })),
      // while the cuts are still those it listened to: a word inside a
      // window it heard that it didn't hear there plays nothing of itself (a
      // 40 ms "Um" timed onto the tail of "crazy."), so it is left out of the
      // text, with heard: false (w227).
      const lastListen = safeStateGet(`__listened:${currentCompId()}`);
      if (lastListen && lastListen.sig === cutSig()) {
        const tok = (t) => String(t).toLowerCase().replace(/[^a-z0-9']/g, "");
        for (const w of out) {
          const win = lastListen.windows.find((x) => w.start >= x.w[0] + 0.2 && w.end <= x.w[1] - 0.2);
          if (!win) continue;
          const said = new Set(win.heard.split(/\s+/).map(tok));
          // Listening placed it nowhere, or didn't hear a word too short to
          // be one (under 80 ms); a longer word it missed may be its own miss.
          if (win.unplaced.includes(w.text) || (!said.has(tok(w.text)) && w.end - w.start < 0.08)) {
            w.heard = false;
            w.listened = `listening heard "${win.heard}" here`;
          }
        }
      }
      // A word in the kept audio stays in the text even when listening
      // didn't hear it (w230: dropping them hid words that play): it is
      // marked low-confidence instead.
      const unheard = out.filter((w) => w.heard === false);
      for (const w of unheard) w.confidence = "low";
      // A word a recorded cut names, whose middle still plays because the
      // cut's edge sits on its quiet tail or onset, plays nothing of itself
      // (w231: a cut "Um" listed twice): marked cut, and left out of text.
      const tokOf = (t) => String(t ?? "").toLowerCase().replace(/[^a-z0-9']/g, "");
      const cutList = call("get_timeline", { limit: 1, cuts: true }).cuts ?? [];
      // How many of a word a cut names are still to account for: the copies
      // it names less those whose middle it removed (w237: a same-word join
      // names "that" once and takes the first delivery; the second, whose
      // onset the join trims, is the one that plays: "believer that you"
      // read "believer you").
      const owed = new Map();
      const owing = (c, w) => {
        const key = `${c.id}|${tokOf(w.text)}`;
        if (!owed.has(key)) {
          const named = String(c.words ?? "").split(/[\s,]+/).map(tokOf).filter((t) => t === tokOf(w.text)).length;
          const gone = (reads.get(w.asset) ?? []).map((x) => (Array.isArray(x) ? { text: x[0], start: x[1], end: x[2] } : x))
            .filter((x) => tokOf(x.text) === tokOf(w.text) && (x.start + x.end) / 2 > c.source[0] && (x.start + x.end) / 2 < c.source[1]).length;
          owed.set(key, named - gone);
        }
        return key;
      };
      const named = out.map((w) => {
        const c = cutList.find((c) => (c.mediaId ?? c.media) === w.asset && Array.isArray(c.source) && w.source[0] < c.source[1] + 0.02 && w.source[1] > c.source[0] - 0.02
          && String(c.words ?? "").split(/[\s,]+/).map(tokOf).includes(tokOf(w.text)));
        if (!c) return null;
        const clip = strips().find((x) => x.id === w.clip);
        const played = Math.min(w.source[1], clip?.sourceOut ?? Infinity) - Math.max(w.source[0], clip?.sourceIn ?? -Infinity);
        return { w, c, whole: played >= (w.source[1] - w.source[0]) - 1e-3 };
      }).filter(Boolean);
      // A word a cut names that plays whole but has no sound at speaking
      // level plays nothing of itself: its transcript time sits on the quiet
      // beside the cut, and its sound went with the cut (w237: tighten's
      // keptWords said so of an "Um" the transcript still read, three rounds
      // running). Measured as tighten measures it, over the clip's media.
      const levels = new Map();
      for (const asset of new Set(named.filter((x) => x.whole).map((x) => x.w.asset))) {
        const mine = pieces.filter((x) => x.assetId === asset);
        const lo = Math.min(...mine.map((x) => x.sourceIn)), hi = Math.max(...mine.map((x) => x.sourceOut ?? x.sourceIn + x.duration * (x.speed ?? 1)));
        const q = await measureQuiet(asset, lo - 1, hi + 1).catch(() => null);
        if (q && typeof q === "object") levels.set(asset, q);
      }
      const sounds = (asset, x, y) => {
        const q = levels.get(asset);
        if (!q) return true;
        for (let t = x; t <= y + 1e-9; t += q.step) if ((q.at(t) ?? -100) >= q.sound) return true;
        return false;
      };
      for (const { w, c, whole } of named) {
        if (whole) {
          if (sounds(w.asset, w.source[0], w.source[1])) continue;
          w.silent = true;
        }
        const key = owing(c, w);
        if (!(owed.get(key) > 0)) continue;
        owed.set(key, owed.get(key) - 1);
        w.cut = true;
        w.cutId = c.id;
      }
      // `words` is what plays, as `text` reads it (w241: agents joined
      // words into their own text and read the cut "Um" back, four rounds
      // running). A word a cut removes is in neither (w261: listing them
      // apart read as the edit still holding a removed "know,").
      const shown = out.filter((w) => !w.cut);
      return { text: shown.map((w) => w.text).join(" "), duration: call("get_timeline", { limit: 1 }).duration ?? 0, words: shown, ...(unheard.length ? { unheard: unheard.map((w) => ({ index: w.index, text: w.text, start: w.start, confidence: "low", why: `not heard when the joins were listened to (${w.listened}): the transcript's time for it may hold another word's sound or quiet; it stays in the text, low-confidence` })) } : {}) };
    };
    // The nearest quiet either side of a source moment (within 0.75 s).
    const quietNear = (q, t) => {
      let before = null, after = null;
      for (let d = q.step; d <= 0.75 + 1e-9 && (before === null || after === null); d += q.step) {
        if (before === null && q.quiet(t - d)) before = Number((t - d).toFixed(3));
        if (after === null && q.quiet(t + d)) after = Number((t + d).toFixed(3));
      }
      return { quietBefore: before, quietAfter: after };
    };
    // A measured quiet (quietOf) that also counts the noise as quiet: sound
    // that is neither voice nor over the noise's range, by the dialogue
    // read's stretches (source seconds). Speaking-level sound (keepSound,
    // voiceOf) must be in them too.
    const withVoice = (q, runs) => {
      if (!Array.isArray(runs)) return q;
      const voiced = (t) => {
        let lo = 0, hi = runs.length;
        while (lo < hi) { const m = (lo + hi) >> 1; if (runs[m][1] <= t) lo = m + 1; else hi = m; }
        return lo < runs.length && runs[lo][0] <= t;
      };
      return { ...q, voiced, quiet: (t) => q.quiet(t) || !voiced(t) };
    };
    const measureQuiet = (asset, start, end) =>
      pm.media.waveform({ asset }, { start: Math.max(0, start), end, levels: true, minSilence: 0.3 })
        .then((w) => (w.levels ? quietOf(w.levels) : "no levels came back"), (e) => String(e?.message ?? e));
    // A restart's ways to cut (w229), in order of preference: (a) the same-
    // word join (the gate makes it when the first delivery runs into the
    // second with no quiet), (b) the first delivery from the word boundary
    // before it, (c) the second delivery's repeat instead, keeping a clean
    // first, (d) the whole false start back to where its phrase begins, and
    // (e) the deepest point between the deliveries. One that drops a word the
    // speaker never says again goes after those that keep every word.
    const RESTART_DOES = {
      a: "join the two deliveries on the same word",
      b: "cut the first delivery",
      c: "cut the second delivery's repeat, keeping the first",
      d: "cut the whole false start, back to where its phrase begins",
      e: "cut at the deepest point between the deliveries",
    };
    // Words a first delivery may add that still fit before the second's
    // continuation ("I actually | I read now" → "I actually read now").
    const INSERTABLE = new Set(["actually", "really", "just", "also", "even", "still", "literally", "basically", "honestly", "definitely", "totally", "probably", "truly", "seriously", "genuinely", "usually"]);
    const CONTRACTED = { ill: "i", im: "i", ive: "i", id: "i", youll: "you", youre: "you", youve: "you", youd: "you", theyre: "they", theyll: "they", theyve: "they", itll: "it", its: "it", thats: "that", whats: "what", theres: "there", heres: "here", lets: "let", weve: "we", dont: "do", doesnt: "does", didnt: "did", cant: "can", wont: "will", isnt: "is", wanna: "want", gonna: "going" };
    // A word as said: lower case, letters only, a contraction as the word it starts with.
    const sayKey = (t) => {
      const k = String(t ?? "").toLowerCase().replace(/[^a-z0-9']/g, "").replace(/'/g, "");
      return CONTRACTED[k] ?? k;
    };
    const FILLER_WORDS = /^(um|uh|uhm|er|erm|ah|hmm|mm)$/;
    // The candidates for a restart cut `p` ({ kind, reason, gone: the first
    // delivery's words, L / R: the kept words either side, a, b: its source
    // range, leave }), in the order to try them; null when it isn't a restart
    // with a second delivery to measure against. ctx: { byIndex (word index
    // to word, source seconds), cut(i) (a word another cut takes), ends (a
    // sentence-ending word's end), frame(source → source on a frame) }.
    const restartCandidates = (p, ctx) => {
      if (p.kind !== "retake" || p.exact || !p.gone?.length || !p.L || !p.R) return null;
      const { byIndex, cut, ends, frame } = ctx;
      const locked = ctx.locked ?? new Set();
      // The restart's own words (w231: a filler or aside cut beside it keeps
      // its own handling; the words after it go with every candidate).
      const D1 = p.restartGone?.length ? p.restartGone : p.gone;
      const after = p.gone.filter((w) => w.i > D1[D1.length - 1].i);
      const lastAll = p.gone[p.gone.length - 1];
      // The second delivery: the kept words from R on, a few past the first's length.
      const D2 = [];
      for (let i = p.R.i; D2.length < D1.length + 4; i++) {
        const w = byIndex.get(i);
        if (!w || cut(i)) break;
        D2.push(w);
      }
      const before = [];
      for (let i = p.L.i; before.length < 6; i--) {
        const w = byIndex.get(i);
        if (!w || cut(i)) break;
        before.unshift(w);
      }
      const said = new Set([...before, ...D2].map((w) => sayKey(w.text)));
      // The words a candidate drops that are said nowhere else nearby (a
      // filler or a disposable joiner is no loss).
      const lostOf = (gone) => gone.filter((w) => !DISPOSABLE.has(sayKey(w.text)) && !FILLER_WORDS.test(sayKey(w.text)) && !said.has(sayKey(w.text))).map((w) => w.text);
      const half = (p.leave ?? 0.1) / 2;
      const text = (list) => list.map((w) => w.text).join(" ");
      const cands = [{ alt: "b", a: p.a, b: p.b, gone: p.gone, L: p.L, R: p.R, text: text(p.gone), reason: p.reason, lost: lostOf(p.gone) }];
      // (c) Keep the first delivery and cut the second's repeat of it: only
      // when the first is clean (no word doubled inside it, not broken off
      // into a longer word the second says) and what it adds past the
      // repeat still fits before the second's next words.
      const k0 = (w) => sayKey(w?.text);
      const last = D1[D1.length - 1];
      const clean = D1.every((w, k) => !k || k0(w) !== k0(D1[k - 1]))
        && !D2.some((w) => k0(w).length > k0(last).length + 2 && k0(w).startsWith(k0(last)));
      if (clean && k0(D1[0]) && k0(D1[0]) === k0(D2[0])) {
        let k = 1;
        while (k < D1.length && k < D2.length && k0(D1[k]) === k0(D2[k])) k++;
        const next = D2[k];
        if (next && D1.slice(k).every((w) => INSERTABLE.has(k0(w)))) {
          const head = D2.slice(0, k);
          cands.push({ alt: "c", a: frame(Math.min(last.end + half, (after[0] ?? head[0]).start)), b: frame(Math.max(next.start - half, head[k - 1].end)), gone: [...after, ...head], L: last, R: next, text: text([...after, ...head]),
            reason: `${p.reason} (the second delivery's "${text(head)}" cut instead, keeping the first)`, lost: [], keepsFirst: true });
        }
      }
      // (d) Back to where the phrase begins: a sentence or clause end, or a
      // pause of 0.15 s or more. Never through a kept word nobody named
      // (w231: "I'm a firm believer" went with a false start): only a
      // filler or a joiner goes with it.
      let start = p.gone[0];
      for (let n = 0; n < 6; n++) {
        const prev = byIndex.get(start.i - 1);
        if (!prev || cut(prev.i) || ends.has(prev.end) || /[,;:]$/.test(prev.text) || start.start - prev.end >= 0.15) break;
        if (locked.has(prev.i) || !(DISPOSABLE.has(k0(prev)) || FILLER_WORDS.test(k0(prev)))) break;
        start = prev;
      }
      const L = start !== p.gone[0] ? byIndex.get(start.i - 1) : null;
      if (L && !cut(L.i) && p.jointA === undefined) {
        const gone = [];
        for (let i = start.i; i <= lastAll.i; i++) if (byIndex.get(i)) gone.push(byIndex.get(i));
        cands.push({ alt: "d", a: frame(Math.min(L.end + half, start.start)), b: p.b, gone, L, R: p.R, text: text(gone),
          reason: `${p.reason} (the whole false start, from "${start.text}")`, lost: lostOf(gone) });
      }
      // (e) The deepest point anywhere between the deliveries (the gate
      // measures it; a join there is crossfaded).
      cands.push({ alt: "e", a: p.a, b: p.b, gone: p.gone, L: p.L, R: p.R, text: text(p.gone), reason: p.reason, lost: lostOf(p.gone),
        dip: [Math.max((lastAll.start + lastAll.end) / 2, lastAll.end - 0.08), Math.min((p.R.start + p.R.end) / 2, p.R.start + 0.08)] });
      // Every word kept goes first, then the rest, each group in order; none
      // that takes a locked word (keep).
      const free = cands.filter((c) => !c.gone.some((w) => locked.has(w.i)));
      const ordered = [...free.filter((c) => !c.lost.length), ...free.filter((c) => c.lost.length)];
      return ordered;
    };
    // One candidate's verdict for the person: what it does and how it went.
    const restartRow = (c, verdict) => ({ alt: c.alt, does: RESTART_DOES[c.alt], cuts: c.text, source: [Number(c.a.toFixed(3)), Number(c.b.toFixed(3))], ...(c.lost?.length ? { drops: c.lost.join(" ") } : {}), verdict });
    // ── natural joins (w236) ──
    // A face that moves by this share of its width across a cut (or changes
    // size) shows the jump; under JOIN_FACE_SMALL on a static frame a short
    // dissolve hides it. With no face, the picture's slide and its 8×8 grid
    // change (the scorer's natural section uses the same numbers).
    // The slide is read on 64×36 pictures: one pixel (1/64) already shows
    // on a still shot (w236: a ceiling light moving 1 px showed as a bump).
    const JOIN_FACE_SEEN = 0.05, JOIN_FACE_SMALL = 0.15, JOIN_SHIFT_SEEN = 0.015, JOIN_SHIFT_SMALL = 0.05, JOIN_CHANGE_SEEN = 0.015, JOIN_CHANGE_SMALL = 0.04, JOIN_NEW_SHOT = 0.15;
    // A framing held under this long reads as a flash: that join dissolves.
    const JOIN_MIN_SHOT = 1.2;
    const faceJumpOf = (fa, fb) => {
      const big = (f) => f[2] - f[0] >= 0.04;
      const [xa, xb] = [(fa ?? []).filter(big), (fb ?? []).filter(big)];
      if (!xa.length || !xb.length) return null;
      let worst = 0;
      for (const a of xa) {
        const wa = a[2] - a[0], ca = [(a[0] + a[2]) / 2, (a[1] + a[3]) / 2];
        worst = Math.max(worst, Math.min(...xb.map((b) => Math.hypot((b[0] + b[2]) / 2 - ca[0], (b[1] + b[3]) / 2 - ca[1]) / wa + 2 * Math.abs(Math.log(Math.max(1e-3, b[2] - b[0]) / wa)))));
      }
      return worst;
    };
    // A face big enough to frame on either side of a join's pictures.
    const faceIn = (m) => [m?.faces?.[0], m?.faces?.[1]].some((fs) => (fs ?? []).some((f) => Array.isArray(f) && f[2] - f[0] >= 0.04));
    const dissolveTransition = () => {
      const ids = (REG.transitions ?? []).map((t) => t.id);
      return ids.find((id) => id === "crossfade") ?? ids.find((id) => /dissolve|cross/i.test(id)) ?? null;
    };
    // The media either side of a cut that a dissolve of `frames` plays (its
    // handles): no word there, and quiet where the levels were read.
    const handlesQuiet = (a, b, frames, o) => {
      const d = (frames / 2 / o.fps) * (o.speed ?? 1) + 0.01;
      const spans = [[a.sourceOut, a.sourceOut + d], [b.sourceIn - d, b.sourceIn]];
      for (const [x, y] of spans) {
        if ((o.words ?? []).some((w) => w.start < y && w.end > x)) return false;
        if (o.q) for (let t = x; t <= y + 1e-9; t += o.q.step) if (!o.q.quiet(t)) return false;
      }
      return true;
    };
    // The point a punch-in scales about, moved as little as it takes for
    // every baked-in inset (a guest's picture-in-picture, in composition
    // pixels) to stay whole in the frame (w236, w242: punch-ins cropped the
    // inset at the frame's edge). Scaling by k about F keeps [x0, x1] inside
    // [0, W] when (x1·k − W)/(k − 1) ≤ F ≤ x0·k/(k − 1); null when no point
    // does (an inset too big for this punch).
    const insetSafeFocus = (fx, fy, k, insets, W, H) => {
      if (!insets?.length || !(k > 1)) return [fx, fy];
      let [xa, xb, ya, yb] = [0, W, 0, H];
      for (const r of insets) {
        xa = Math.max(xa, (r.x1 * k - W) / (k - 1)); xb = Math.min(xb, (r.x0 * k) / (k - 1));
        ya = Math.max(ya, (r.y1 * k - H) / (k - 1)); yb = Math.min(yb, (r.y0 * k) / (k - 1));
      }
      if (xa > xb + 0.5 || ya > yb + 0.5) return null;
      return [Math.min(Math.max(fx, xa), xb), Math.min(Math.max(fy, ya), yb)];
    };
    // Each join between a clip's pieces, hidden per its measured jump.
    const PUNCH = 112;
    const hideJoins = async (s, pieces, o) => {
      const { fps } = o;
      const r3 = (x) => (typeof x === "number" ? Number(x.toFixed(3)) : null);
      const out = { joins: [], jumps: [], punchedIn: [], dissolved: [], skipped: 0, scale: null, summary: "", dissolveId: dissolveTransition() };
      const pairs = [];
      for (let i = 0; i + 1 < pieces.length; i++) {
        const [a, b] = [pieces[i], pieces[i + 1]];
        const shot = o.shots.some((x) => x > a.sourceOut - 1 / fps && x < b.sourceIn + 1 / fps);
        out.jumps.push({ at: r3(b.from), jump: !shot });
        pairs.push({ a, b, shot, butts: Math.abs(b.from - (a.from + a.duration)) < 1.5 / fps });
      }
      if (!pairs.length) return out;
      const opts = typeof o.punchIn === "object" && o.punchIn ? o.punchIn : {};
      let allowPunch = o.punchIn !== false;
      const scale = opts.scale ?? PUNCH;
      if (!(scale > 100 && scale <= 130)) fail(`punchIn.scale is a percentage, 101–130 (110–115 is usual); got ${scale}.`);
      // Insets baked into the footage stay whole: the punch-in scales about
      // a point that keeps them in frame, or isn't made at all.
      let insets = [];
      if (allowPunch) {
        try { insets = (await insetsOver(pieces.map((x) => x.id), { whole: true })).insets ?? []; } catch { insets = []; }
        const c0 = openComp();
        if (insets.length && c0?.width && insetSafeFocus(c0.width / 2, c0.height / 2, scale / 100, insets, c0.width, c0.height) === null) {
          allowPunch = false;
          out.insetKept = `A ${scale}% punch-in would crop the inset in the footage, so joins are dissolved or left instead.`;
        }
      }
      // The picture either side of each cut: faces, the slide and the change.
      const measured = new Map();
      const want = pairs.filter((p) => !p.shot && p.butts);
      for (let k = 0; k < want.length; k += 64) {
        const part = want.slice(k, k + 64);
        try {
          const r = call("sample_media_frames", { assetId: s.assetId, faces: true, compare: part.map(({ a, b }) => [Math.max(0, a.sourceOut - (a.speed ?? 1) / fps), b.sourceIn + 0.5 * (b.speed ?? 1) / fps]) });
          part.forEach((p, i) => measured.set(p, r.compare?.[i] ?? null));
        } catch { /* no picture to read: every jump counts as showing */ }
      }
      const all = strips();
      const order = new Map(all.map((x, i) => [x.id, i]));
      // Other media over the cut (an inset, b-roll), above the piece.
      // A piece with a title card (or another section kept whole) in it plays
      // at its own framing: a punch-in would push in on the card too.
      const whole = o.whole ?? (await programmeOf(s.assetId, {})).spans;
      const cardIn = (x) => whole.find((w) => w.kind !== "music" && w.end > x.sourceIn + 1 / fps && w.start < x.sourceOut - 1 / fps);
      const cutaway = (b) => all.some((x) => (order.get(x.id) ?? 0) < (order.get(b.id) ?? 0) && (x.type === "video" || x.type === "image") && x.assetId && x.assetId !== s.assetId
        && x.visible !== false && x.from <= b.from + 1e-3 && x.from + x.duration >= b.from - 1e-3);
      let level = 0, lastChange = pieces[0].from, focus = null;
      const levels = [0], focusOf = [null];
      for (const p of pairs) {
        const m = measured.get(p) ?? null;
        const row = { at: r3(p.b.from), source: [r3(p.a.sourceOut), r3(p.b.sourceIn)], pieces: [p.a.id, p.b.id] };
        let did = "none", why;
        const fj = m ? faceJumpOf(m.faces?.[0], m.faces?.[1]) : null;
        const shift = m && typeof m.shift === "number" ? m.shift : null, change = m && typeof m.change === "number" ? m.change : null;
        if (m) Object.assign(row, { faceJump: r3(fj), shift: r3(shift), change: r3(change) });
        const card = cardIn(p.b);
        if (card && level) {
          did = "punch-out";
          why = `back out: the next piece holds a section kept whole (${card.kind})`;
          level = 0;
          lastChange = p.b.from;
        } else if (p.shot) why = "a shot change (shots)";
        else if (!p.butts) why = "the pieces don't meet";
        else if (cutaway(p.b)) why = "it lands under a cutaway (other media plays over it)";
        else if (change !== null && change >= JOIN_NEW_SHOT && (fj === null || fj >= 1)) why = `the picture changes wholesale (change ${r3(change)}): a new shot, no jump`;
        else if (change !== null && (fj ?? 0) < JOIN_FACE_SEEN && (shift ?? 0) < JOIN_SHIFT_SEEN && change < JOIN_CHANGE_SEEN) why = `the jump is invisible (${fj !== null ? `face moves ${r3(fj)} of its width, ` : ""}change ${r3(change)})`;
        else if (m && !faceIn(m)) {
          // No face either side (a ceiling, a wall: w241): a punch-in has
          // nothing to frame. A short dissolve where its handles are quiet,
          // else the cut stays as it is; either way said per join.
          const what = `no face to frame (the picture slides ${r3(shift)} of the frame, change ${r3(change)})`;
          const frames = (shift ?? 0) < 0.02 && (change ?? 0) < JOIN_CHANGE_SMALL ? 2 : 3;
          if (out.dissolveId && change !== null && handlesQuiet(p.a, p.b, frames, o)) {
            did = "dissolve";
            why = `${what}: a dissolve softens it, no punch-in`;
            row.frames = frames;
          } else why = `${what}: no punch-in, and ${out.dissolveId ? "the dissolve's handles would play sound" : "no dissolve is installed"}, so it stays a cut`;
          row.noFace = true;
        } else {
          const small = change !== null && (fj === null || fj < JOIN_FACE_SMALL) && (shift ?? 0) <= JOIN_SHIFT_SMALL && change < JOIN_CHANGE_SMALL;
          const held = p.b.from - lastChange;
          const what = change === null ? "the picture could not be read, so the jump counts as showing" : fj !== null ? `the face jumps ${r3(fj)} of its width` : `the picture slides ${r3(shift)} of the frame (change ${r3(change)})`;
          // A dissolve runs each piece on past the cut by half its length:
          // only where that is quiet (no word and no sound in the handles).
          const frames = small && (fj ?? 0) < 0.08 && (shift ?? 0) < 0.02 ? 2 : small ? 3 : 4;
          const quietHandles = handlesQuiet(p.a, p.b, frames, o);
          if (out.dissolveId && change !== null && quietHandles && (small || !allowPunch || card || held < JOIN_MIN_SHOT)) {
            did = "dissolve";
            why = card ? `${what}; the next piece holds a section kept whole (${card.kind}), so a dissolve softens it` : small ? `the head barely moves on a static frame (${what})` : !allowPunch ? `${what}; no punch-ins asked, so a dissolve softens it` : `${what}, but a punch here would hold the last framing only ${r3(held)} s`;
            row.frames = frames;
          } else if (card) why = `${what}; the next piece holds a section kept whole (${card.kind}), so no punch-in`;
          else if (allowPunch) {
            did = level ? "punch-out" : "punch-in";
            const face = (m?.faces?.[1] ?? [])[0];
            why = did === "punch-in" ? `${what}: a ${scale}% punch-in${face ? " on the face" : ""}` : `${what}: back out to the wide framing`;
            level = 1 - level;
            lastChange = p.b.from;
            // Framed on the face the incoming piece opens on, kept for its run.
            if (level) focus = face ? [(face[0] + face[2]) / 2, (face[1] + face[3]) / 2] : opts.focus ?? [0.5, 0.4];
          } else why = `${what}; no punch-ins asked and no dissolve installed, so it shows`;
        }
        row.did = did;
        row.why = why;
        out.joins.push(row);
        levels.push(level);
        focusOf.push(level ? focus : null);
      }
      // Punched pieces: scaled about the face (fractions of the frame the
      // clip fills), so the face stays put and the frame still covers.
      const comp = call("get_project_state", { layerLimit: 1, propertyLimit: 1, keyframeLimit: 0, cueLimit: 0 }).composition;
      const k = scale / 100;
      const commands = [];
      const ups = pieces.filter((_, i) => levels[i] === 1);
      if (ups.length) {
        for (const d of await getLayers(ups.map((x) => x.id))) {
          const props = TRANSFORM.map((path) => d.properties.find((x) => x.path === path));
          if (props.some((x) => !x || typeof x.value !== "number" || x.keyframes.length || x.expression)) {
            out.skipped++;
            continue;
          }
          const f = focusOf[pieces.findIndex((x) => x.id === d.id)] ?? [0.5, 0.4];
          const [sx, sy, px, py] = props.map((x) => x.value);
          // The face's place in the composition: the picture as it sits now
          // (its size at 100%, scaled, centred on its position).
          let [fx, fy] = [f[0] * comp.width, f[1] * comp.height];
          try {
            const [vw, vh] = pictureSize(d.content ?? {}, comp.width, comp.height);
            [fx, fy] = [px + (f[0] - 0.5) * vw * sx / 100, py + (f[1] - 0.5) * vh * sy / 100];
          } catch { /* no picture size: the frame's own fractions */ }
          if (insets.length) [fx, fy] = insetSafeFocus(fx, fy, k, insets, comp.width, comp.height) ?? [fx, fy];
          for (const [path, value] of [["scale.x", sx * k], ["scale.y", sy * k], ["position.x", fx + (px - fx) * k], ["position.y", fy + (py - fy) * k]]) {
            commands.push({ type: "set_property", target: d.id, path, value: Number(value.toFixed(3)), mode: "static" });
          }
          out.punchedIn.push(d.id);
        }
        out.scale = scale;
      }
      for (const row of out.joins.filter((x) => x.did === "dissolve")) {
        commands.push({ type: "set_transition", layer: row.pieces[0], edge: "out", pairedWith: row.pieces[1], transition: { type: out.dissolveId, dur: Number((row.frames / fps).toFixed(4)) } });
        out.dissolved.push(row.at);
      }
      if (commands.length) await edit(commands);
      const count = (did) => out.joins.filter((x) => x.did === did).length;
      const left = out.joins.filter((x) => x.did === "none");
      out.summary = [
        count("punch-in") + count("punch-out") ? `${count("punch-in")} punched in and ${count("punch-out")} back out on the face (${scale}%)` : "",
        count("dissolve") ? `${count("dissolve")} dissolved (2–4 frames)` : "",
        left.length ? `${left.length} left as cuts (${[...new Set(left.map((x) => x.why.split(" (")[0].split(":")[0]))].join("; ")})` : "",
      ].filter(Boolean).join(", ");
      return out;
    };
    // The sound at each join between a clip's pieces (w236), as the join
    // read hears it: a piece whose voice sits 4 dB or more off the clip's
    // typical level, with a step at its join, is evened with clip gain
    // (at most 6 dB); a room-tone or tone step is bridged with a 2-frame
    // crossfade of the clip's own air either side. A piece holding a section
    // kept whole (a card's music) is only eased next to the join.
    const JOIN_LEVEL_FIX_DB = 4, JOIN_GAIN_MAX_DB = 6;
    // A voice step at one join this big (dB) is eased there (JOIN_RAMP_HOLD s
    // at the new level next to the join, JOIN_RAMP s back to the piece's own).
    const JOIN_STEP_DB = 6, JOIN_RAMP_HOLD = 1, JOIN_RAMP = 0.5;
    const smoothJoins = async (s, pieces, hidden, o) => {
      let read;
      try { read = (await settled("transcribe_media", { perceive: "joins", compositionId: currentCompId() })).joins ?? []; } catch { return null; }
      const ids = new Set(pieces.map((x) => x.id));
      const mine = read.filter((j) => ids.has(j.outLayer) && ids.has(j.inLayer));
      if (!mine.length) return null;
      const r1 = (x) => (typeof x === "number" ? Number(x.toFixed(1)) : null);
      const heardAt = new Map();
      for (const j of mine) {
        for (const [id, db] of [[j.outLayer, j.audio?.speechDb?.out], [j.inLayer, j.audio?.speechDb?.in]]) if (typeof db === "number") heardAt.set(id, [...(heardAt.get(id) ?? []), db]);
      }
      const levelOf = new Map([...heardAt].map(([id, xs]) => [id, xs.reduce((a, b) => a + b, 0) / xs.length]));
      const sorted = [...levelOf.values()].sort((a, b) => a - b);
      const typical = sorted.length >= 3 ? sorted[Math.floor(sorted.length / 2)] : null;
      const commands = [], gained = new Map(), rows = [];
      // A clip's sound has a gain property only once something set it (w241:
      // IMG_6254's pieces had none, so no level fix ever applied): it is
      // made at unity first.
      const gainLayers = async (ids) => {
        const gainPath = (d) => (d.type === "audio" ? "c.gain" : "c.audioGain");
        let ds = await getLayers(ids);
        const bare = ds.filter((d) => !d.properties.some((x) => x.path === gainPath(d)));
        if (bare.length) {
          for (const d of bare) { try { video({ operation: "audio", layerId: d.id, gain: 1 }); } catch { /* no sound to gain */ } }
          ds = await getLayers(ids);
        }
        return ds;
      };
      const stepped = (id) => mine.some((j) => (j.outLayer === id || j.inLayer === id) && Math.abs(j.audio?.levelJumpDb ?? 0) >= JOIN_LEVEL_FIX_DB);
      if (typical !== null) {
        const off = pieces.filter((x) => levelOf.has(x.id) && !o.whole.some((w) => w.end > x.sourceIn && w.start < x.sourceOut) && Math.abs(levelOf.get(x.id) - typical) >= JOIN_LEVEL_FIX_DB && stepped(x.id));
        if (off.length) {
          for (const d of await gainLayers(off.map((x) => x.id))) {
            const path = d.type === "audio" ? "c.gain" : "c.audioGain";
            const prop = d.properties.find((x) => x.path === path);
            if (!prop || typeof prop.value !== "number" || prop.keyframes.length || prop.expression) continue;
            const db = Math.max(-JOIN_GAIN_MAX_DB, Math.min(JOIN_GAIN_MAX_DB, typical - levelOf.get(d.id)));
            commands.push({ type: "set_property", target: d.id, path, value: Number(Math.min(4, prop.value * Math.pow(10, db / 20)).toFixed(4)), mode: "static" });
            gained.set(d.id, r1(db));
          }
        }
      }
      // A voice step at one join that per-piece gain leaves (w241: "like
      // completely." trailed off at -27 dB and "So basically" came in at
      // -17, a 9.4 dB step, while both pieces sat at the clip's level):
      // the quieter side is raised and the louder lowered next to the join,
      // half each, until the step is JOIN_LEVEL_FIX_DB, easing back to the
      // piece's own level.
      const ramps = new Map(), eased = new Map();
      for (const j of mine) {
        const step = j.audio?.levelJumpDb;
        if (typeof step !== "number" || Math.abs(step) < JOIN_STEP_DB || gained.has(j.outLayer) || gained.has(j.inLayer)) continue;
        const half = (Math.sign(step) * Math.min(2 * JOIN_GAIN_MAX_DB, Math.abs(step) - JOIN_LEVEL_FIX_DB)) / 2;
        ramps.set(j.outLayer, { ...(ramps.get(j.outLayer) ?? {}), tail: half });
        ramps.set(j.inLayer, { ...(ramps.get(j.inLayer) ?? {}), head: -half });
        eased.set(j.at, r1(half));
      }
      if (ramps.size) {
        for (const d of await gainLayers([...ramps.keys()])) {
          const path = d.type === "audio" ? "c.gain" : "c.audioGain";
          const prop = d.properties.find((x) => x.path === path);
          if (!prop || typeof prop.value !== "number" || prop.keyframes.length || prop.expression) { for (const j of mine) if (j.outLayer === d.id || j.inLayer === d.id) eased.delete(j.at); continue; }
          const { head, tail } = ramps.get(d.id), dur = d.end - d.start, base = prop.value;
          const ramp = Math.min(JOIN_RAMP, dur / 2), hold = Math.max(0, Math.min(JOIN_RAMP_HOLD, dur / 2 - ramp));
          const at = (db) => Number(Math.min(4, base * Math.pow(10, db / 20)).toFixed(4));
          const keys = [];
          if (head !== undefined) keys.push([0, at(head)], [hold, at(head)], [hold + ramp, base]);
          else keys.push([0, base]);
          if (tail !== undefined) keys.push([dur - hold - ramp, base], [dur - hold, at(tail)], [dur, at(tail)]);
          else keys.push([dur, base]);
          const seen = new Set();
          const kf = keys.map(([t, v]) => [Number(Math.max(0, Math.min(dur, t)).toFixed(4)), v]).sort((x, y) => x[0] - y[0]).filter(([t]) => (seen.has(t) ? false : (seen.add(t), true)));
          commands.push({ type: "replace_keyframes", target: d.id, path, keyframes: kf.map(([time, value]) => ({ time, value })) });
        }
      }
      const dissolved = new Set(hidden.dissolved.map((t) => t.toFixed(3)));
      for (const j of mine) {
        const problems = (j.problems ?? []).filter((x) => /room tone steps|the air turns/.test(x));
        const pa = pieces.find((x) => x.id === j.outLayer), pb = pieces.find((x) => x.id === j.inLayer);
        const row = { at: j.at, levelJumpDb: r1(j.audio?.levelJumpDb), roomJumpDb: r1(j.audio?.roomJumpDb), toneJumpDb: r1(j.audio?.toneJumpDb), did: [] };
        if (gained.has(j.inLayer)) row.did.push(`gain ${gained.get(j.inLayer)} dB on the piece after`);
        if (gained.has(j.outLayer)) row.did.push(`gain ${gained.get(j.outLayer)} dB on the piece before`);
        if (eased.has(j.at)) row.did.push(`voice step eased: ${eased.get(j.at) > 0 ? "+" : ""}${eased.get(j.at)} dB on the piece before and ${eased.get(j.at) > 0 ? "" : "+"}${-eased.get(j.at)} dB on the piece after, next to the join`);
        if (problems.length) {
          const covered = dissolved.has(Number(j.at).toFixed(3)) || [...dissolved].some((t) => Math.abs(Number(t) - j.at) < 0.02);
          if (covered) row.did.push("bridged by the dissolve");
          else if (!pa || !pb || !handlesQuiet(pa, pb, 2, o)) row.did.push("left: no quiet either side to bridge with");
          else if (hidden.dissolveId) {
            commands.push({ type: "set_transition", layer: j.outLayer, edge: "out", pairedWith: j.inLayer, transition: { type: hidden.dissolveId, dur: Number((2 / o.fps).toFixed(4)) } });
            row.did.push("bridged with a 2-frame crossfade");
          }
          row.heard = problems;
        }
        rows.push(row);
      }
      if (commands.length) await edit(commands);
      const n = (re) => rows.filter((x) => x.did.some((d) => re.test(d))).length;
      const parts = [gained.size ? `${gained.size} piece${gained.size === 1 ? "" : "s"} evened with clip gain` : "", eased.size ? `${eased.size} voice step${eased.size === 1 ? "" : "s"} eased at the join` : "", n(/crossfade/) ? `${n(/crossfade/)} room-tone step${n(/crossfade/) === 1 ? "" : "s"} bridged` : ""].filter(Boolean);
      return { joins: rows, summary: parts.length ? parts.join(", ") : "no level or room-tone steps to fix" };
    };
    // A dead-space rough cut (w255: "cut out the dead space" ran 16–22 s,
    // reading faces for punch-ins and hearing every join): tighten with dead
    // air only, its edges on quiet at the words by sound, the joins left as
    // plain cuts, and only the joins near speech heard. Programme (cards,
    // music, fades) stays whole as in tighten.
    const ROUGH_KEYS = new Set(["deadAir", "leave", "rhythm", "minPiece", "breaths", "protect", "structure", "jumpCuts", "punchIn", "shots", "sound", "audio", "listen", "voice"]);
    const roughCut = async (clipId, o = {}) => {
      for (const k of Object.keys(o)) if (!ROUGH_KEYS.has(k)) fail(`pm.timeline.roughCut takes ${[...ROUGH_KEYS].join(", ")}; got ${k}. Word cuts (fillers, restarts) are pm.timeline.tighten's.`);
      if (o.deadAir === false) fail("pm.timeline.roughCut cuts dead air: deadAir is the shortest pause to cut, in seconds (0.5 by default).");
      const r = await tighten(clipId, { ...o, deadAir: o.deadAir ?? ROUGH_DEAD_AIR, jumpCuts: o.jumpCuts ?? (o.punchIn !== undefined ? undefined : false), listen: o.listen === true ? undefined : o.listen ?? "near" });
      return { ...r, roughCut: true, summary: `Rough cut: ${r.summary}${o.jumpCuts === undefined && o.punchIn === undefined && (r.clips ?? []).length > 1 ? " Joins are plain cuts (a rough cut); pm.timeline.tighten hides jump cuts with punch-ins and dissolves." : ""}` };
    };
    const tighten = async (clipId, o = {}) => {
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
      const s = strips().find((x) => x.id === clipId) ?? fail(`No layer "${clipId}".`);
      if (!s.assetId || (s.type !== "video" && s.type !== "audio")) fail(`${s.name} is a ${s.type} layer; tighten works on a video or audio clip with media.`);
      const speed = s.speed ?? 1, sourceIn = s.sourceIn ?? 0;
      const toComp = (x) => s.from + (x - sourceIn) / speed;
      const toSource = (x) => sourceIn + (x - s.from) * speed;
      const sourceOut = toSource(s.end);
      const deadAir = o.deadAir === false ? Infinity : o.deadAir ?? 1;
      // A join takes a breath whole (default) or keeps it whole, never half.
      if (o.breaths !== undefined && o.breaths !== false && o.breaths !== "take" && o.breaths !== "keep") fail(`breaths is "take" (default), "keep" or false; got ${JSON.stringify(o.breaths)}.`);
      const breaths = o.breaths === false ? null : o.breaths ?? "take";
      const within = o.leave?.withinSentence ?? 0.1, between = o.leave?.betweenSentences ?? 0.15;
      for (const v of [within, between, ...(o.cuts ?? []).map((x) => x.leave ?? 0)]) {
        if (!(v >= 0 && v <= 2)) fail(`A leave is the air kept at a join, 0–2 s (0.1–0.18 s is usual); got ${v}.`);
      }
      // A pause's leave over 2 s only where its gap holds a programme section (checked once the words are read).
      for (const x of o.pauses ?? []) if (!(x.leave >= 0 && x.leave <= 120)) fail(`A leave is the air kept at a join, 0–2 s (0.1–0.18 s is usual; more only where the gap holds a card, music or a fade); got ${x.leave}.`);
      const fmt = (x) => Number(x.toFixed(3));
      const sec = (x) => Number(x.toFixed(1));
      // With the dialogue read, the app's cut gate measures every edge on
      // the same words and sound: an edge the levels here can't place goes
      // to it (it cuts words said in one breath at their dip, crossfaded, or
      // holds the cut with the quiet either side).
      const [read, measured, prog] = await Promise.all([
        dialogueRead(s.assetId).catch(() => ({ read: false, words: null })),
        o.audio === false ? null : measureQuiet(s.assetId, sourceIn - 1, sourceOut + 1),
        programmeOf(s.assetId, o),
      ]);
      // The protected spans that play in this clip, merged (source seconds).
      const guard = [];
      for (const x of prog.spans) {
        const [a, b] = [Math.max(x.start, sourceIn), Math.min(x.end, sourceOut)];
        if (b - a < 0.05) continue;
        const last = guard[guard.length - 1];
        if (last && a <= last.end + 0.02) Object.assign(last, { end: Math.max(last.end, b), kind: last.kind === x.kind ? last.kind : `${last.kind}+${x.kind}` });
        else guard.push({ start: a, end: b, kind: x.kind, why: x.why });
      }
      const protIn = (lo, hi) => guard.filter((x) => x.start < hi - 1e-3 && x.end > lo + 1e-3);
      const keptWhole = new Map();
      const heard = o.transcript?.words ?? read.words ?? fail(`${s.name}'s media has no transcript yet.`);
      const gated = read.read;
      // The dialogue read's gaps (by the word they follow), when the indices
      // are its own: sound at speaking level in a gap is words the
      // transcript missed as often as a breath.
      const gapAfter = gated && heard.length === read.words.length ? new Map((read.gaps ?? []).map((g) => [g.afterWord, g])) : new Map();
      // Quiet is no voice as well as low level (w249): in a street at
      // speaking level the level never drops to the room between words, so
      // a word's release ran on into the noise, edges found no quiet to sit
      // on and every join kept up to 0.15 s more air. The dialogue read
      // says where the sound is voice, against the recording's own noise.
      const q = measured && typeof measured === "object" ? withVoice(measured, gated ? read.voice : null) : null;
      const audioNote = typeof measured === "string" ? ` The audio could not be measured (${measured}): edges sit on word times and none was checked against the sound.` : "";
      // Word index = position in the transcript's words, as the agent read them.
      const all = heard.map((w, k) => { const x = wordOf(w, k); return { i: x.i, text: String(x.text).trim(), start: x.start, end: x.end }; }).filter((w) => w.text);
      // Words passed in raw come in to the measured sound too (the dialogue
      // read's words already sit on it, so they stay).
      // (Never the dialogue read's own words: on a music bed or a noisy
      // room its quiet runs are not the speaker's, and shrinking words
      // widened gaps under deadAir into pause cuts through them, w222.)
      const words = (q && !(gated && !o.transcript?.words) ? fitToAudio(all, quietRuns(q)) : all).filter((w) => w.end > sourceIn + 1e-3 && w.start < sourceOut - 1e-3);
      const ends = new Set(sentencesOf(words).map((x) => x.end));
      const textOf = (list) => list.map((w) => w.text).join(" ");
      for (const x of o.pauses ?? []) {
        if (x.leave <= 2) continue;
        const k = words.findIndex((w) => w.i === x.after);
        const [lo, hi] = [k >= 0 ? words[k].end : NaN, k >= 0 && k + 1 < words.length ? words[k + 1].start : sourceOut];
        if (!(k >= 0 && prog.detected.some((y) => y.start < hi && y.end > lo))) fail(`A leave over 2 s keeps a programme section's air (a card, music, a fade: pm.media.structure); the gap after word ${x.after} holds none. A leave is 0–2 s (0.1–0.18 s is usual); got ${x.leave}.`);
      }
      // The air each join leaves (w236: fixed 0.10 / 0.15 s made every beat
      // the same length). Natural by default: more after a line that lands
      // (a question, the end of a point), less mid-thought, a breath before a
      // new thought, each pause kept in the shape of the speaker's own fluent
      // pauses (its rank among them), around the same 0.10 / 0.15 s. Fixed
      // numbers when asked (`leave`, or `rhythm: "even"`).
      if (o.rhythm !== undefined && o.rhythm !== "natural" && o.rhythm !== "even") fail(`rhythm is "natural" (default) or "even"; got ${JSON.stringify(o.rhythm)}.`);
      const natural = (o.rhythm ?? (o.leave ? "even" : "natural")) === "natural";
      const own = { inside: [], between: [] };
      for (let k = 0; k + 1 < words.length; k++) {
        const [x, y] = [words[k], words[k + 1]];
        const gap = y.start - x.end;
        if (gap >= 0.05 && gap < 1 && !FILLER_WORDS.test(sayKey(x.text)) && !FILLER_WORDS.test(sayKey(y.text))) own[ends.has(x.end) ? "between" : "inside"].push(gap);
      }
      for (const k of ["inside", "between"]) own[k].sort((a, b) => a - b);
      const rankIn = (list, g) => (list.length >= 4 ? list.filter((x) => x < g).length / list.length : 0.5);
      const NEW_THOUGHT = /^(so|now|anyway|anyways|okay|ok|alright|but|first|second|third|next|also|then|finally|because|honestly|look|well)$/;
      const leaveFor = (L, R, fallback, pauseOnly) => {
        if (!natural || !L || !R) return { leave: fallback, why: null };
        const lt = String(L.text).trim(), next = sayKey(R.text);
        const gap = R.start - L.end;
        if (ends.has(L.end)) {
          // Measured edges sit on quiet past the words and air counts from
          // a word's release, so the air heard runs over the leave: centred
          // well under 0.15 (w236 scored 0.18 at 0.13; w244: 0.19–0.26 with
          // the release and a 0.15 floor).
          let leave = between - 0.045, why = "the end of a sentence";
          if (/\?["'”’)]*$/.test(lt)) [leave, why] = [between + 0.03, "a question lands"];
          else if (/!["'”’)]*$/.test(lt)) [leave, why] = [between + 0.02, "a line that lands"];
          if (NEW_THOUGHT.test(next) || gap >= 1.2) [leave, why] = [leave + 0.02, `${why}, then a breath before a new thought`];
          if (pauseOnly) leave += (rankIn(own.between, gap) - 0.5) * 0.04;
          // Never under BETWEEN_MIN between sentences (w241: a join met the
          // next sentence with no air while it said "then a breath").
          return { leave: Number(Math.max(BETWEEN_MIN, Math.min(between + 0.04, Math.max(between - 0.06, leave))).toFixed(3)), why };
        }
        let leave = within - 0.03, why = "mid-thought";
        if (/[,;:\u2014\u2013-]["'”’)]*$/.test(lt)) [leave, why] = [within, "a clause ends"];
        if (pauseOnly) leave += (rankIn(own.inside, gap) - 0.5) * 0.03;
        return { leave: Number(Math.min(within + 0.03, Math.max(within - 0.05, leave)).toFixed(3)), why };
      };
      // The kept words that play between two source moments.
      const kept_words = (lo, hi) => words.filter((w) => !cutAt.has(w.i) && (w.start + w.end) / 2 > lo && (w.start + w.end) / 2 < hi);
      const review = [];
      const cutAt = new Map();
      // Words locked against every cut (keep: word indices, for all or on a
      // cut): no restart candidate, joined filler or folded strand takes them.
      const locked = new Set();
      for (const list of [o.keep, ...(o.cuts ?? []).map((c) => c.keep)]) {
        if (list === undefined) continue;
        if (!Array.isArray(list) || !list.every((i) => Number.isInteger(i) && i >= 0)) fail(`keep is a list of word indices to lock (never cut); got ${JSON.stringify(list)}.`);
        for (const i of list) locked.add(i);
      }
      for (const c of o.cuts ?? []) {
        if (!Number.isInteger(c.from) || !Number.isInteger(c.to) || c.to < c.from) fail(`A cut names words by index, from ≤ to; got ${JSON.stringify(c)}.`);
        const lockedHere = [...locked].filter((i) => i >= c.from && i <= c.to);
        if (lockedHere.length) fail(`The cut ${c.from}–${c.to} names word${lockedHere.length === 1 ? "" : "s"} ${lockedHere.join(", ")}, locked by keep. Name the cut without ${lockedHere.length === 1 ? "it" : "them"}, or unlock ${lockedHere.length === 1 ? "it" : "them"}.`);
        // "restart" is a retake whose other ways to cut are tried (w229).
        const kind = c.kind === "restart" ? "retake" : c.kind ?? "retake";
        if (!WORD_KINDS.includes(kind)) fail(`A cut's kind is ${WORD_KINDS.join(", ")} or restart; got ${kind}.`);
        const mine = words.filter((w) => w.i >= c.from && w.i <= c.to);
        if (!mine.length) {
          review.push({ kind, reason: c.reason ?? "", words: [c.from, c.to], text: "", why: "None of these words play in this clip." });
          continue;
        }
        const spec = { ...c, kind };
        // A restart named with the filler or joiner it opens on ("Like | I
        // actually … I read now"): that word is a filler cut of its own, so
        // the restart's other ways to cut see the delivery itself (w231).
        if (kind === "retake") {
          const nextKept = words.find((w) => w.i > c.to);
          let k = 0;
          while (k + 1 < mine.length && (FILLER_WORDS.test(sayKey(mine[k].text)) || DISPOSABLE.has(sayKey(mine[k].text))) && sayKey(mine[k].text) !== sayKey(nextKept?.text)) k++;
          if (k) {
            const lead = { kind: "filler", reason: `"${textOf(mine.slice(0, k))}" opening the restart`, leadOf: spec };
            for (const w of mine.slice(0, k)) cutAt.set(w.i, lead);
            for (const w of mine.slice(k)) cutAt.set(w.i, spec);
            continue;
          }
        }
        for (const w of mine) cutAt.set(w.i, spec);
      }
      // joined: "take": a filler said in one breath with the conjunction or
      // filler beside it ("but um", "and uh") goes with that word, which
      // has no quiet of its own to cut against.
      if (o.joined !== undefined && o.joined !== "take" && o.joined !== "hold") fail(`joined is "take" or "hold" (default); got ${JSON.stringify(o.joined)}.`);
      const joinedTaken = [], joinedKept = [];
      if (o.joined === "take" && q) {
        const token = (t) => t.toLowerCase().replace(/[^a-z']/g, "");
        const oneBreath = (a, b) => {
          if (b.start - a.end >= 0.1) return false;
          for (let t = Math.min(a.end, b.start) - 0.02; t <= Math.max(a.end, b.start) + 0.02; t += q.step) if (q.quiet(t)) return false;
          return true;
        };
        for (const [i, spec] of [...cutAt]) {
          if (spec.kind !== "filler") continue;
          const w = words.find((x) => x.i === i);
          for (const n of [words.find((x) => x.i === i - 1), words.find((x) => x.i === i + 1)]) {
            if (!n || cutAt.has(n.i) || locked.has(n.i) || !DISPOSABLE.has(token(n.text))) continue;
            if (!(n.i < i ? oneBreath(n, w) : oneBreath(w, n))) continue;
            // A conjunction carries the sentence ("…simple, but um it
            // changed…" without "but" changes the meaning, w237): never
            // taken with a filler unless a cut names it.
            if (CONJUNCTIONS.has(token(n.text))) {
              joinedKept.push({ word: n.i, text: n.text, with: w.text, why: `"${n.text}" carries the sentence: name it in a cut to take it with "${w.text}"` });
              continue;
            }
            cutAt.set(n.i, { ...spec, reason: `${spec.reason ?? "filler"} (with "${n.text}", said in one breath with it)` });
            joinedTaken.push({ word: n.i, text: n.text, with: w.text });
          }
        }
      }
      const kept = words.filter((w) => !cutAt.has(w.i));
      // Where each word's voice is (w245, reels: `voice: true`): the read
      // times a word onto the sound around it, so a 0.2–0.4 s pause whose
      // air is a room or music bed under speaking level read as 0.02–0.12 s
      // and stayed (reels ran 0.21 s inside sentences). A word's voice runs
      // from its first to its last moment at speaking level; a pause is
      // measured between voices, and its edges may sit in the bed under it
      // (listening checks the joins).
      const voiceOf = new Map();
      if (o.voice === true && q && gated) {
        for (const w of words) {
          let vs = null, ve = null;
          for (let t = w.start; t <= w.end + 1e-9; t += q.step) { const v = q.at(t); if (v !== null && v >= q.sound && (!q.voiced || q.voiced(t))) { vs ??= t; ve = t + q.step; } }
          if (vs !== null && ve - vs >= 0.06) voiceOf.set(w.i, [vs, Math.min(ve, w.end)]);
        }
      }
      const vStart = (w) => Math.max(w.start, voiceOf.get(w.i)?.[0] ?? w.start), vEnd = (w) => Math.min(w.end, voiceOf.get(w.i)?.[1] ?? w.end);
      // Words whose edge a voice pause moved, for the gate's word list.
      const shrunkEnd = new Set(), shrunkStart = new Set();
      // The joins to make: between each pair of kept words (and at the
      // clip's head and tail), what goes and the air to leave.
      // Sound of 0.15 s or more inside a gap that no word explains.
      const soundIn = (lo, hi) => {
        if (!q) return false;
        let run = 0;
        for (let t = lo + 0.1; t < hi - 0.1; t += q.step) {
          run = q.quiet(t) ? 0 : run + q.step;
          if (run >= 0.15) return true;
        }
        return false;
      };
      // Energy guard (w246: "Okay" timed 0.3 s before it sounds left 0.18 s
      // of it in the gap after its time, read as a blip, and the pause cut
      // took the word): speaking-level sound inside a pause cut stays. The
      // cut keeps to the quiet on one side of it (the longer), with the air
      // asked beside the sound, else nothing is cut and review says why.
      // `null`: no such sound in [pa, pb].
      const keepSound = (pa, pb, leave) => {
        if (!q || o.audio === false) return null;
        let s0 = null, s1 = null, run = 0, from = null;
        for (let t = pa + q.step / 2; t < pb - q.step / 2; t += q.step) {
          const db = q.at(t);
          if (typeof db === "number" && db >= q.sound && (!q.voiced || q.voiced(t))) {
            from ??= t; run += q.step;
            if (run >= SPEECH_IN_PAUSE - 1e-9) { s0 ??= from; s1 = t + q.step / 2; }
          } else { run = 0; from = null; }
        }
        if (s0 === null) return null;
        const left = [pa, s0 - leave / 2], right = [s1 + leave / 2, pb];
        const side = left[1] - left[0] >= right[1] - right[0] ? left : right;
        return { sound: [Number(s0.toFixed(3)), Number(s1.toFixed(3))], cut: side[1] - side[0] >= 0.1 ? side : null };
      };
      const plan = [];
      const shorter = [];
      const used = new Set();
      // Where a cut that opens a restart meets it: the quietest moment
      // between their words, on a frame. Both cuts take this one edge,
      // pinned (w231: the joint edge is chosen once).
      const jointOf = (x, y) => {
        let t = Math.min(y.start, Math.max(x.end, (x.end + y.start) / 2));
        if (q && y.start - x.end > q.step) {
          let best = Infinity;
          for (let u = x.end; u <= y.start + 1e-9; u += q.step) {
            const db = q.at(u) ?? 0;
            if (db < best - 1e-9) [best, t] = [db, u];
          }
        }
        return toSource(Math.round((toComp(t) - s.from) * fps) / fps + s.from);
      };
      // Where a kept word stops sounding, by the measured sound (w241: the
      // "k" of "trick." sounds after its closure, past the word's time):
      // its air is counted from there, never from inside its release.
      const releaseEnd = (w, limit) => {
        if (!q || !w) return w ? w.end : 0;
        const stop = Math.min(w.end + RELEASE_REACH, limit);
        let last = w.end, run = 0;
        for (let t = w.end; t < stop - 1e-9; t += q.step) {
          if (q.quiet(t)) { run += q.step; if (run >= RELEASE_GAP - 1e-9) break; }
          else { run = 0; last = Math.min(stop, t + q.step); }
        }
        return last;
      };
      const join = (L, R) => {
        const gone = words.filter((w) => cutAt.has(w.i) && (!L || w.i > L.i) && (!R || w.i < R.i));
        const lo = L ? L.end : sourceIn, hi = R ? R.start : sourceOut;
        // The out edge's air starts where L stops sounding.
        const la = L ? Math.max(lo, releaseEnd(L, gone.length ? gone[0].start : hi)) : lo;
        const paced = leaveFor(L, R, !L || !R || ends.has(L.end) ? between : within, !gone.length);
        const fallback = paced.leave;
        if (gone.length) {
          let specs = [...new Set(gone.map((w) => cutAt.get(w.i)))];
          // A restart among cuts that meet keeps its own handling (its other
          // ways to cut): a cut before it is its own range up to the joint,
          // the restart (with any cut after it) the next (w231: "Like" + "I
          // actually" was one filler cut that dropped "actually").
          const rs = specs.find((c) => c.kind === "retake");
          const restartGone = rs && specs.length > 1 ? gone.filter((w) => cutAt.get(w.i) === rs) : null;
          if (restartGone && gated && !o.exact && !rs.exact && R && restartGone.every((w, k) => !k || w.i === restartGone[k - 1].i + 1)) {
            const pre = gone.filter((w) => w.i < restartGone[0].i);
            if (pre.length) {
              const joint = jointOf(pre[pre.length - 1], restartGone[0]);
              const preSpecs = [...new Set(pre.map((w) => cutAt.get(w.i)))];
              const preParts = preSpecs.map((c) => ({ kind: c.kind, reason: c.reason ?? `${c.kind} removed`, words: textOf(pre.filter((w) => cutAt.get(w.i) === c)) }));
              const leave = preSpecs[0].leave ?? fallback;
              plan.push({
                kind: preSpecs[0].kind, reason: [...new Set(preSpecs.map((c) => c.reason).filter(Boolean))].join("; ") || `${preSpecs[0].kind} removed`,
                parts: preParts.length > 1 ? preParts : null, exact: false, words: [pre[0].i, pre[pre.length - 1].i], text: textOf(pre), gone: pre, L, R: restartGone[0], leave,
                a: L ? Math.max(lo, Math.min(la + leave / 2, pre[0].start)) : sourceIn, b: joint, pinB: true, jointB: joint, spanA: [lo, pre[0].start], spanB: [joint, joint],
              });
              const rest = gone.filter((w) => w.i >= restartGone[0].i);
              const restSpecs = [...new Set(rest.map((w) => cutAt.get(w.i)))];
              const restParts = restSpecs.map((c) => ({ kind: c.kind, reason: c.reason ?? `${c.kind} removed`, words: textOf(rest.filter((w) => cutAt.get(w.i) === c)), wordRange: [rest.filter((w) => cutAt.get(w.i) === c)[0].i, rest.filter((w) => cutAt.get(w.i) === c).pop().i] }));
              const rleave = rs.leave ?? fallback;
              plan.push({
                kind: "retake", reason: restSpecs.length > 1 ? restParts.map((x) => `${x.kind}: ${x.reason}`).join("; ") : rs.reason ?? "retake removed",
                parts: restParts.length > 1 ? restParts : null, exact: false, words: [rest[0].i, rest[rest.length - 1].i], text: textOf(rest), gone: rest, restartGone, L: L ?? pre[pre.length - 1], R, leave: rleave,
                check: rs.check, a: joint, pinA: true, jointA: joint,
                b: Math.min(hi, Math.max(hi - rleave / 2, rest[rest.length - 1].end, (rest[0].start + rest[rest.length - 1].end) / 2 + MIN_WORD_CUT / 2)),
                spanA: [joint, joint], spanB: [rest[rest.length - 1].end, hi], beside: preParts,
              });
              return;
            }
            // Only cuts after it: one range, handled as the restart it starts with.
            specs = [rs, ...specs.filter((c) => c !== rs)];
          }
          // A pause named after the word before the cut (or one of its words)
          // sets this join's air (w231: it was refused next to a filler cut).
          const askedHere = (o.pauses ?? []).find((x) => (L && x.after === L.i) || gone.some((w) => w.i === x.after));
          if (askedHere) used.add(askedHere);
          const leave = specs[0].leave ?? askedHere?.leave ?? fallback;
          // Cuts that meet (an aside, a retake, a filler in a row) go as one
          // range, each keeping its own kind, reason and words.
          const parts = specs.map((c) => {
            const mine = gone.filter((w) => cutAt.get(w.i) === c);
            return { kind: c.kind, reason: c.reason ?? `${c.kind} removed`, words: textOf(mine), wordRange: [mine[0].i, mine[mine.length - 1].i], ...(c.check ? { check: c.check } : {}) };
          });
          const mixed = new Set(parts.map((x) => x.kind)).size > 1;
          // The pause asked for keeps its air on its own side of the cut
          // (w251: a pause marked exact lost 0.64 s to the filler cut beside
          // it, its air halved either side of the cut): the air the agent
          // named stays where the pause was, the rest of the leave on the
          // other side, and its exact holds.
          const g0 = gone[0].start, g1 = gone[gone.length - 1].end;
          let airSplit = null;
          if (askedHere && L && R && specs[0].leave === undefined) {
            if (askedHere.after === L.i) { const x = Math.min(leave, Math.max(0, g0 - la)); airSplit = [x, Math.max(0, leave - x)]; }
            else { const y = Math.min(leave, Math.max(0, hi - g1)); airSplit = [Math.max(0, leave - y), y]; }
          }
          const exactHere = !!(o.exact || specs.some((x) => x.exact) || askedHere?.exact);
          plan.push({
            kind: specs[0].kind, reason: mixed ? parts.map((x) => `${x.kind}: ${x.reason}`).join("; ") : [...new Set(specs.map((x) => x.reason).filter(Boolean))].join("; ") || `${specs[0].kind} removed`,
            parts: parts.length > 1 ? parts : null, exact: exactHere, ...(airSplit ? { airSplit, asked: true } : {}),
            words: [gone[0].i, gone[gone.length - 1].i], text: textOf(gone), gone, L, R, leave, check: specs.find((x) => x.check)?.check, ...(restartGone && specs[0] === rs ? { restartGone } : {}),
            ...(paced.why && leave === fallback ? { paced: paced.why } : {}),
            // A word cut is at least MIN_WORD_CUT wide around its words (a
            // 20 ms "uh" timed at its onset), within the words either side.
            a: L ? Math.max(lo, Math.min(la + (airSplit ? airSplit[0] : R ? leave / 2 : leave), gone[0].start, (gone[0].start + gone[gone.length - 1].end) / 2 - MIN_WORD_CUT / 2)) : sourceIn,
            b: R ? Math.min(hi, Math.max(hi - (airSplit ? airSplit[1] : L ? leave / 2 : leave), gone[gone.length - 1].end, (gone[0].start + gone[gone.length - 1].end) / 2 + MIN_WORD_CUT / 2)) : sourceOut,
            spanA: [lo, gone[0].start], spanB: [gone[gone.length - 1].end, hi],
          });
          return;
        }
        const gap = hi - lo;
        const asked = L && (o.pauses ?? []).find((x) => x.after === L.i);
        if (asked) used.add(asked);
        const edge = !L || !R;
        const leave = asked ? asked.leave : edge ? between : fallback;
        // A gap holding a protected section (a card, music, a fade, a span
        // asked for) keeps it whole, its own transitions with it: only the
        // dead air either side of it goes, to the section's edge (pinned
        // there, so no edge moves into it), with air beside the words.
        const P = protIn(lo, hi);
        if (P.length) {
          const [first, last] = [P[0], P[P.length - 1]];
          const side = asked ? Math.min(asked.leave / 2, 2) : between;
          for (const x of P) keptWhole.set(fmt(x.start), { kind: x.kind, source: [fmt(x.start), fmt(x.end)], seconds: fmt(x.end - x.start), why: x.why, ...(L ? { after: L.text } : {}), ...(R ? { before: R.text } : {}) });
          const need = asked ? 0.02 : deadAir;
          const before = [L ? Math.max(lo, la + side) : sourceIn, first.start];
          if (first.start - lo >= need && before[1] - before[0] >= 0.1) {
            plan.push({ asked: !!asked, kind: "pause", reason: `${sec(first.start - lo)} s of dead air before the ${first.kind} (kept whole)`, words: null, text: "", L, R: null, leave: side, parts: null, exact: false,
              a: before[0], b: before[1], pinB: true, spanA: [lo, first.start], spanB: [first.start, first.start], protects: first.kind });
          }
          const after = [last.end, R ? Math.min(hi, hi - side) : sourceOut];
          if (hi - last.end >= need && after[1] - after[0] >= 0.1) {
            plan.push({ asked: !!asked, kind: "pause", reason: `${sec(hi - last.end)} s of dead air after the ${last.kind} (kept whole)`, words: null, text: "", L: null, R, leave: side, parts: null, exact: false,
              a: after[0], b: after[1], pinA: true, spanA: [last.end, last.end], spanB: [last.end, hi], protects: last.kind });
          }
          return;
        }
        const pacedWhy = !asked && !edge ? paced.why : null;
        const voiced = L && !asked ? (gapAfter.get(L.i)?.sound ?? []).reduce((n, [x, y]) => n + y - x, 0) : 0;
        // A gap the dialogue read hears speaking-level sound in (words the
        // transcript missed, a laugh) is never trimmed as a pause, however
        // short: it goes to review.
        // A blip under BLIP_SOUND (a "mm", a lip smack) in a long gap is no
        // missed word: the gap is trimmed, and its reason says what it held
        // (w233: a 1.7 s pause holding 0.11 s of voicing stayed in a reel).
        // A gap the read heard again with no words in it (a music bed, b-roll
        // sound, noise: `noSpeech`) holds no speech either: dead air (w248).
        // Its edges sit in that sound, where no word is: cut where asked
        // (exact), not held for a quiet the bed never has, and the energy
        // guard doesn't keep its sound (it is no word).
        const noSpeech = !asked && gapAfter.get(L ? L.i : null)?.noSpeech === true;
        if (!asked && gap >= deadAir && voiced >= 0.05 && (voiced < BLIP_SOUND || noSpeech)) {
          let [ba, bb] = [la + leave / 2, hi - leave / 2];
          const kept = noSpeech ? null : keepSound(ba, bb, leave);
          if (kept && !kept.cut) {
            review.push({ kind: "pause", reason: "", words: [L.i, L.i], text: "", why: `The ${sec(gap)} s gap after "${L.text}" sounds at speaking level at ${kept.sound[0]}–${kept.sound[1]} s (source): a word timed elsewhere or missed, not a breath. Its quiet is too short to trim beside it; listen, then cut it by time if it should go.`, edges: [], source: [Number(ba.toFixed(3)), Number(bb.toFixed(3))], sounding: kept.sound });
            return;
          }
          if (kept) [ba, bb] = kept.cut;
          plan.push({
            asked: false, kind: "pause", reason: noSpeech ? `${sec(gap)} s with no speech (its ${voiced.toFixed(2)} s of sound read again with no words: music or noise)` : kept ? `${sec(bb - ba)} s of dead air beside ${sec(kept.sound[1] - kept.sound[0])} s of sound at speaking level, which stays` : `${sec(gap)} s of dead air holding ${voiced.toFixed(2)} s of sound no word explains (a breath or a "mm")`, words: null, text: "", L, R, leave, ...(pacedWhy ? { paced: pacedWhy } : {}),
            parts: null, exact: !!o.exact || noSpeech, a: ba, b: bb, spanA: [lo, hi], spanB: [lo, hi], ...(kept ? { soundKept: kept.sound } : {}),
          });
        } else if (!asked && gap >= deadAir && voiced >= 0.05) {
          // The energy guard holds here too (w258: a held "pause" was a word
          // timed short, and cutting it as a pause took the word): the held
          // item says the sound is speech-level and where, and its only
          // option cuts the quiet beside it, never the sound.
          const [ba, bb] = [la + leave / 2, hi - leave / 2];
          const kept = keepSound(ba, bb, leave);
          const options = kept?.cut ? [{ take: `the ${sec(kept.cut[1] - kept.cut[0])} s of quiet beside the sound (the sound stays)`, source: [fmt(kept.cut[0]), fmt(kept.cut[1])], exact: true, asset: s.assetId, kind: "pause", reason: `dead air beside ${sec(kept.sound[1] - kept.sound[0])} s of sound at speaking level, which stays` }] : [];
          review.push({ kind: "pause", reason: "", words: [L.i, L.i], text: "", speech: true, ...(kept ? { sounding: kept.sound } : {}), why: `The ${sec(gap)} s gap after "${L.text}" holds ${voiced.toFixed(2)} s of sound at speaking level that no word explains${kept ? ` (${kept.sound[0]}–${kept.sound[1]} s, source)` : ""}: words the transcript missed or timed short, or a laugh, not a pause. Listen before cutting any of it${options.length ? "; the option cuts only the quiet beside it" : ""}.`, edges: [], ...(options.length ? { options } : {}) });
        } else if (!asked && voiceOf.size && L && R && gap < deadAir && vStart(R) - vEnd(L) >= deadAir && (() => {
          // Only a bed under speaking level all through (no word missed in it).
          for (let t = vEnd(L) + 0.02; t <= vStart(R) - 0.02 + 1e-9; t += q.step) if ((q.at(t) ?? 0) >= q.sound) return false;
          return true;
        })()) {
          const [vl, vr] = [vEnd(L), vStart(R)];
          shrunkEnd.add(L.i); shrunkStart.add(R.i);
          plan.push({
            asked: false, kind: "pause", reason: `${sec(vr - vl)} s between the voices (the words' times ran into the room under them)`, words: null, text: "", L: { ...L, end: vl }, R: { ...R, start: vr }, leave, voice: true,
            ...(pacedWhy ? { paced: pacedWhy } : {}), parts: null, exact: !!o.exact, a: vl + leave / 2, b: vr - leave / 2, spanA: [vl, vr], spanB: [vl, vr],
          });
        } else if (asked ? gap > leave + 0.02 : gap >= deadAir) {
          let [pa, pb] = [L ? la + (R ? leave / 2 : leave) : sourceIn, R ? hi - (L ? leave / 2 : leave) : sourceOut];
          // A word that sounds past its transcript time (or before it) holds
          // no edge there: the edge moves onto the measured quiet inside the
          // gap, leaving more air on that side (w234: "action | day", a
          // 0.44 s pause, was held whole because "action" rings on 0.15 s
          // past its time, so reels kept pauses of 0.2–0.5 s).
          if (q && L && R && !(o.exact || asked?.exact) && o.audio !== false) {
            const slid = (t, dir) => {
              if (q.quiet(t)) return t;
              for (let u = t; dir > 0 ? u <= hi : u >= lo; u += dir * q.step) if (q.quiet(u) && q.quiet(u + dir * q.step)) return u + dir * 0.02;
              return null;
            };
            const [sa, sb] = [slid(pa, 1), slid(pb, -1)];
            if (sa !== null && sb !== null && sb - sa >= 0.08 && (sa > pa + 1e-6 || sb < pb - 1e-6)) [pa, pb] = [Math.max(pa, sa), Math.min(pb, sb)];
          }
          // A release that fills the gap leaves nothing to trim.
          if (L && R && pb - pa < 0.04) { shorter.push(gap); return; }
          const kept = asked || noSpeech ? null : keepSound(pa, pb, leave);
          if (kept && !kept.cut) {
            review.push({ kind: "pause", reason: "", words: [L ? L.i : R.i, L ? L.i : R.i], text: "", why: `The ${sec(gap)} s gap ${L ? `after "${L.text}"` : `before "${R.text}"`} sounds at speaking level at ${kept.sound[0]}–${kept.sound[1]} s (source): a word timed elsewhere or missed. Its quiet is too short to trim beside it; listen, then cut it by time if it should go.`, edges: [], source: [Number(pa.toFixed(3)), Number(pb.toFixed(3))], sounding: kept.sound });
            return;
          }
          if (kept) [pa, pb] = kept.cut;
          plan.push({
            asked: !!asked,
            kind: "pause", reason: asked?.reason ?? (asked ? `pause trimmed to ${leave} s` : noSpeech ? `${sec(gap)} s with no speech (its sound read again with no words: music or noise)` : kept ? `${sec(pb - pa)} s of dead air beside ${sec(kept.sound[1] - kept.sound[0])} s of sound at speaking level, which stays` : soundIn(lo, hi) ? `${sec(gap)} s gap holding a sound no word explains (a held um or a breath)` : `${sec(gap)} s of dead air`), words: null, text: "", L, R, leave, ...(kept ? { soundKept: kept.sound } : {}),
            ...(pacedWhy ? { paced: pacedWhy } : {}),
            parts: null, exact: !!(o.exact || asked?.exact || noSpeech),
            a: pa, b: pb, spanA: [lo, hi], spanB: [lo, hi],
          });
        } else if (L && R && gap >= 0.15) shorter.push(gap);
      };
      if (kept.length) {
        join(null, kept[0]);
        for (let k = 0; k + 1 < kept.length; k++) join(kept[k], kept[k + 1]);
        join(kept[kept.length - 1], null);
      }
      for (const x of o.pauses ?? []) {
        if (!used.has(x)) review.push({ kind: "pause", reason: x.reason ?? "", words: [x.after, x.after], text: "", why: `No pause after word ${x.after} to trim here: it is next to a cut (whose leave sets that join), has no word after it, or is outside this clip.` });
      }
      // A word cut never reaches into a protected section: its edge stops at
      // the section (pinned there); one naming words inside a span asked for
      // goes to review.
      for (let k = plan.length - 1; k >= 0; k--) {
        const p = plan[k];
        if (!p.gone?.length) continue;
        const [g0, g1] = [p.gone[0].start, p.gone[p.gone.length - 1].end];
        for (const x of protIn(p.a, p.b)) {
          if (x.start >= g1 - 1e-3) { p.b = Math.min(p.b, x.start); p.pinB = true; }
          else if (x.end <= g0 + 1e-3) { p.a = Math.max(p.a, x.end); p.pinA = true; }
          else {
            review.push({ kind: p.kind, reason: p.reason, words: p.words, text: p.text, why: `These words play inside a protected ${x.kind} (${fmt(x.start)}–${fmt(x.end)} s source): left whole. Pass protect: false (or a protect list without it) to cut them.`, edges: [] });
            plan.splice(k, 1);
            break;
          }
        }
      }
      // Edges onto measured quiet; what can't be placed safely is handed back.
      const placed = [];
      // A held edge comes back with the nearest quiet either side of it
      // (source seconds; atNow / quietNow once the cut has closed up).
      const heldEdge = (edge, at) => ({ edge, at: fmt(at), db: q?.at(at) ?? null, ...(q ? quietNear(q, at) : { quietBefore: null, quietAfter: null }) });
      // audio: false puts every edge on the word times alone: cut exactly there.
      if (o.audio === false) for (const p of plan) p.exact = true;
      for (const p of plan) {
        let [a, b, near] = [p.a, p.b, null];
        // With the dialogue read, the app's cut gate places every edge (one
        // measure: quiet, the local room tone, or the dip where words run
        // together) from where the words and the air asked put it.
        if (q && !p.exact && !gated) {
          const ea = p.L ? snapEdge(q, p.a, ...p.spanA) : { ok: true, at: p.a, quiet: true };
          const eb = p.R ? snapEdge(q, p.b, ...p.spanB) : { ok: true, at: p.b, quiet: true };
          const measuredAt = { startDb: q.at(p.a), endDb: q.at(p.b), floorDb: q.floor, quietBelowDb: q.thr };
          const item = { kind: p.kind, reason: p.reason, words: p.words, text: p.text, ...(p.parts ? { parts: p.parts } : {}), measured: measuredAt };
          if (!ea.ok || !eb.ok) {
            review.push({ ...item, why: `The ${ea.ok ? "end" : "start"} can't leave sound: ${(ea.ok ? eb : ea).why}.`, edges: [...(ea.ok ? [] : [heldEdge("start", p.a)]), ...(eb.ok ? [] : [heldEdge("end", p.b)])] });
            continue;
          }
          if (!ea.quiet && !eb.quiet) {
            review.push({ ...item, why: "Both edges sit in running speech (words said in one breath).", edges: [heldEdge("start", p.a), heldEdge("end", p.b)] });
            continue;
          }
          [a, b] = [ea.at, eb.at];
          // Off the kept voice, through quiet, toward the air asked for
          // (within the 0.12 s an edge may move).
          const want = Math.min(0.06, (p.L && p.R ? p.leave / 2 : p.leave) - 0.005);
          if (p.L) for (const lim = Math.min(p.spanA[1], p.a + 0.12); toSpeech(q, a, -1) < want && a + q.step <= lim && q.quiet(a + q.step); ) a += q.step;
          if (p.R) for (const lim = Math.max(p.spanB[0], p.b - 0.12); toSpeech(q, b, 1) < want && b - q.step >= lim && q.quiet(b - q.step); ) b -= q.step;
        }
        // On the nearest whole frame that stays in quiet (the cut lands on
        // frames; rounding inward would add up to two frames of air).
        const frame = (x, keep) => {
          if (!keep) return x;
          const k = (toComp(x) - s.from) * fps;
          for (const f of Math.abs(k - Math.round(k)) < 1e-6 ? [Math.round(k)] : [Math.round(k), Math.round(k) === Math.floor(k) ? Math.ceil(k) : Math.floor(k)]) {
            const y = toSource(s.from + f / fps);
            if (!q || q.quiet(y)) return y;
          }
          return x;
        };
        [a, b] = [frame(a, !!p.L && !p.exact && !gated), frame(b, !!p.R && !p.exact && !gated)];
        if (p.exact || gated) [a, b] = [p.L ? toSource(Math.round((toComp(a) - s.from) * fps) / fps + s.from) : a, p.R ? toSource(Math.round((toComp(b) - s.from) * fps) / fps + s.from) : b];
        if (q && !p.exact && !gated) near = Math.min(p.L ? toSpeech(q, a, -1) : 1, p.R ? toSpeech(q, b, 1) : 1);
        if (b - a < Math.max(0.1, 2 / fps)) {
          review.push({ kind: p.kind, reason: p.reason, words: p.words, text: p.text, ...(p.parts ? { parts: p.parts } : {}), why: `Only ${fmt(Math.max(0, b - a))} s would go, under 0.10 s / 2 frames.` });
          continue;
        }
        placed.push({ ...p, a, b, near });
      }
      // Where each held edge and its quiet sit now that the cut has closed up.
      const nowComp = (spans) => (x) => {
        if (typeof x !== "number") return null;
        const t = toComp(x);
        return fmt(t - spans.filter(([, y]) => y <= t + 1e-6).reduce((n, [u, v]) => n + v - u, 0));
      };
      const stampNow = (spans) => {
        const nowOf = nowComp(spans);
        for (const item of review) for (const e of item.edges ?? []) Object.assign(e, { atNow: nowOf(e.at), quietNow: [nowOf(e.quietBefore), nowOf(e.quietAfter)] });
      };
      stampNow([]);
      const base = { removed: 0, cuts: 0, cutIds: [], clips: [clipId], duration: call("get_timeline", { limit: 1 }).duration ?? 0, ranges: [], review, shortest: fmt(s.duration), jumps: [], punchedIn: [], littleDeadSpace: true, folded: [], joinedTaken: [], ...(joinedKept.length ? { joinedKept } : {}) };
      const keptNote = !shorter.length ? ""
        : Number.isFinite(deadAir)
          ? ` ${shorter.length} shorter pause${shorter.length === 1 ? "" : "s"} (under ${deadAir} s, ${sec(shorter.reduce((n, g) => n + g, 0))} s) ${shorter.length === 1 ? "is the speaker's rhythm and stays" : "are the speaker's rhythm and stay"}.`
          : ` Dead air was left as asked (deadAir: false): ${shorter.length} pause${shorter.length === 1 ? "" : "s"} of ${sec(shorter.reduce((n, g) => n + g, 0))} s stay.`;
      const reviewNote = () => (review.length ? ` ${review.length} join${review.length === 1 ? " needs" : "s need"} review (see review).` : "");
      // A piece shorter than minPiece left between two cuts plays as a
      // stutter: the pause trim beside it (the shorter one) is dropped, so the
      // piece joins its neighbour. Never one that would leave dead air.
      const minPiece = o.minPiece === false ? 0 : o.minPiece ?? 1;
      if (!(minPiece >= 0 && minPiece <= 5)) fail(`minPiece is the shortest piece to leave between cuts, 0–5 s (about 1 s is usual) or false; got ${o.minPiece}.`);
      const folded = [];
      const shortKept = [];
      // Pause trims the fold dropped, with the cut beside them: put back
      // when that cut is held (no short piece to protect then).
      const droppedBeside = [];
      // What a restart's candidates are measured on (w229).
      const byIndex = new Map(words.map((w) => [w.i, w]));
      const rctx = { byIndex, cut: (i) => cutAt.has(i), ends, locked, frame: (x) => toSource(Math.round((toComp(x) - s.from) * fps) / fps + s.from) };
      for (let again = true; again && minPiece > 0; ) {
        again = false;
        placed.sort((x, y) => x.a - y.a);
        for (let k = 0; k + 1 < placed.length; k++) {
          const [x, y] = [placed[k], placed[k + 1]];
          const piece = (y.a - x.b) / speed;
          if (piece >= minPiece || piece <= 0) continue;
          // A pause between two kept words whose whole gap stays under 1 s.
          const foldable = (p) => p.kind === "pause" && !p.words && p.L && p.R && (p.R.start - p.L.end) / speed < 1;
          const drop = [x, y].filter(foldable).sort((u, v) => (u.b - u.a) - (v.b - v.a))[0];
          // A piece holding a word the agent kept (keep) is never folded
          // into a long pause: it stays short, said (w233: "but" played after
          // a 0.5 s pause, alone before a cut).
          const lockedWord = drop && [drop.L, drop.R, ...words.filter((w) => w.start >= x.b - 1e-3 && w.end <= y.a + 1e-3)].find((w) => w && locked.has(w.i));
          if (lockedWord && (drop.R.start - drop.L.end) / speed > between + 0.2) {
            if (!shortKept.some((z) => Math.abs(z.source - x.b) < 1e-3)) shortKept.push({ source: fmt(x.b), piece: fmt(piece), text: textOf(kept_words(x.b, y.a)), why: `folding would leave a ${sec((drop.R.start - drop.L.end) / speed)} s pause beside "${lockedWord.text}", a word you kept (keep), so the piece plays at ${fmt(piece)} s` });
            continue;
          }
          // Trimmed less, not kept whole (w249: reels kept every pause
          // beside a short piece, 0.2–0.5 s each): the pause keeps just the
          // air the piece needs to reach minPiece, when the rest of its trim
          // is still worth cutting.
          const need = (minPiece - piece) * speed + 1e-3;
          if (drop && !drop.trimmedLess && (drop === x ? x.b - need - x.a : y.b - (y.a + need)) >= MIN_FOLD_TRIM) {
            if (drop === x) x.b = x.b - need;
            else y.a = y.a + need;
            drop.trimmedLess = fmt(need / speed);
            folded.push({ source: fmt(drop.a), at: fmt(drop.a), pause: fmt((drop.b - drop.a) / speed), piece: fmt(piece), text: textOf(kept_words(x.b, y.a)), joined: "", trimmedLess: fmt(need / speed) });
            again = true;
            break;
          }
          if (drop) {
            droppedBeside.push({ drop, beside: drop === x ? y : x });
            const lo = drop === x ? x.a : x.b, hi = drop === x ? y.a : y.b;
            folded.push({ source: fmt(drop.a), at: fmt(drop.a), pause: fmt((drop.b - drop.a) / speed), piece: fmt(piece), text: textOf(kept_words(x.b, y.a)), joined: textOf(kept_words(lo, hi)) });
            placed.splice(placed.indexOf(drop), 1);
            again = true;
            break;
          }
          // No pause to keep instead: a piece with no complete word worth
          // keeping (a stranded "Like", a breath) goes with the cuts either
          // side, as one range (w227).
          // A restart that can keep its first delivery (c) may keep what
          // plays before it: no strand to fold until the gate places it.
          if (gated && [x, y].some((p) => restartCandidates(p, rctx)?.[0]?.alt === "c")) continue;
          const inPiece = words.filter((w) => !cutAt.has(w.i) && w.end > x.b + 1e-3 && w.start < y.a - 1e-3);
          const whole = inPiece.filter((w) => w.start >= x.b - 1e-3 && w.end <= y.a + 1e-3);
          if (whole.some((w) => !DISPOSABLE.has(w.text.toLowerCase().replace(/[^a-z']/g, ""))) || inPiece.some((w) => locked.has(w.i))) continue;
          // A protected section between them stays: never folded away.
          if (protIn(x.b, y.a).length) continue;
          const partsOf = (p) => p.parts ?? [{ kind: p.kind, reason: p.reason, words: p.text, ...(p.words ? { wordRange: p.words } : {}), ...(p.check ? { check: p.check } : {}) }];
          const word = [x, y].find((p) => p.kind !== "pause") ?? y;
          const fillerish = inPiece.length && inPiece.every((w) => /^(um|uh|er|erm|ah|like|well)$/.test(w.text.toLowerCase().replace(/[^a-z']/g, "")));
          const strand = inPiece.length
            ? [{ kind: fillerish ? "filler" : word.kind, reason: `"${textOf(inPiece)}" left on its own between two cuts (${fmt(piece)} s, under minPiece)`, words: textOf(inPiece), wordRange: [inPiece[0].i, inPiece[inPiece.length - 1].i] }]
            : [];
          for (const w of inPiece) cutAt.set(w.i, { kind: strand[0].kind, reason: strand[0].reason });
          const gone = [...(x.gone ?? []), ...inPiece, ...(y.gone ?? [])];
          const parts = [...partsOf(x), ...strand, ...partsOf(y)].filter((q) => q.kind !== "pause" || !q.words);
          const kinds = new Set(parts.map((q) => q.kind));
          const merged = {
            ...y, a: x.a, L: x.L, spanA: x.spanA, asked: false, near: x.near === null || y.near === null ? null : Math.min(x.near, y.near),
            kind: word.kind, exact: x.exact || y.exact, check: y.check ?? x.check,
            gone: gone.length ? gone : null, words: gone.length ? [gone[0].i, gone[gone.length - 1].i] : null, text: textOf(gone),
            parts: parts.length > 1 ? parts : null,
            reason: kinds.size > 1 ? parts.map((q) => `${q.kind}: ${q.reason}`).join("; ") : [...new Set(parts.map((q) => q.reason))].join("; "),
          };
          folded.push({ source: fmt(x.b), at: fmt(x.b), piece: fmt(piece), text: textOf(inPiece), into: merged.kind, cut: true });
          placed.splice(k, 2, merged);
          again = true;
          break;
        }
      }
      if (!words.length) return { ...base, summary: `${s.name} has no speech, so nothing was tightened.${audioNote}` };
      if (!placed.length) {
        if (o.hold !== false) holdReview(s, review, words);
        return { ...base, folded, ...(keptWhole.size ? { protected: [...keptWhole.values()] } : {}), summary: `There was little dead space: nothing was cut.${keptNote}${joinedKept.length ? ` ${joinedKept.map((x) => `"${x.text}"`).join(", ")} said in one breath with a filler ${joinedKept.length === 1 ? "was" : "were"} kept: a conjunction carries the sentence (joinedKept; name it in a cut to take it).` : ""}${reviewNote()}${audioNote}` };
      }
      // Every word, the cut ones too: the gate sees where a filler runs
      // into the next word (the cut's own words don't hold its edges off:
      // its ranges take them).
      const compWords = words.map((w) => [w.text, toComp(shrunkStart.has(w.i) ? vStart(w) : w.start), toComp(shrunkEnd.has(w.i) ? vEnd(w) : w.end)]);
      // A cut's note for the gate, in the composition times `comp` gives.
      const noteOf = (p, comp = toComp, sp = speed) => ({
        kind: p.kind, reason: p.reason, ...(p.text ? { words: p.text } : {}), ...(p.check ? { check: p.check } : {}),
        ...(p.exact ? { exact: true } : {}), ...(p.parts ? { parts: p.parts.map(({ wordRange, ...x }) => x) } : {}),
        // A joint with the cut beside it is cut exactly where it was chosen.
        ...(p.pinA || p.pinB ? { pin: [!!p.pinA, !!p.pinB] } : {}),
        // The gate keeps every edge outside the words this cut names, and
        // takes or keeps a breath at the join whole.
        ...(p.gone ? { named: [comp(p.gone[0].start), comp(p.gone[p.gone.length - 1].end)] } : {}),
        // …and never moves an edge into the words either side it keeps.
        keep: [p.L ? comp(p.L.end) : null, p.R ? comp(p.R.start) : null],
        // …and leaves at least the air asked beside them (w227: pauses
        // trimmed to 0.06 / 0.10 s came out "left 0.00").
        air: [p.L ? (p.airSplit ? p.airSplit[0] : p.R ? p.leave / 2 : p.leave) / sp : null, p.R ? (p.airSplit ? p.airSplit[1] : p.L ? p.leave / 2 : p.leave) / sp : null],
        // A pause trimmed to the air asked for keeps that air: no breath
        // move takes it (w227: leave 0.35 came out 0.16).
        ...(breaths && !p.asked ? { breaths } : {}),
      });
      // A restart's candidates (w229): the cut goes to the gate with the
      // others behind it, each placed in turn; the first placed is cut.
      const candidateOf = (p, c) => ({ ...p, a: c.a, b: c.b, gone: c.gone, L: c.L, R: c.R, text: c.text, words: [c.gone[0].i, c.gone[c.gone.length - 1].i], reason: c.reason, parts: c.alt === "b" ? p.primaryParts : null,
        pinA: p.jointA !== undefined && Math.abs(c.a - p.jointA) < 1e-6, pinB: p.jointB !== undefined && Math.abs(c.b - p.jointB) < 1e-6 });
      const candNote = (p, c, comp = toComp, sp = speed) => ({ ...noteOf(candidateOf(p, c), comp, sp), parts: c.alt === "b" && p.primaryParts ? p.primaryParts.map(({ wordRange, ...x }) => x) : null,
        alt: c.alt, sameWord: c.alt === "b", ...(c.dip ? { dipJoin: c.dip.map(comp) } : {}) });
      // The words a candidate takes become the cut's (the first delivery's go back).
      const adopt = (p, c) => {
        const spec = cutAt.get(p.gone[0].i) ?? { kind: p.kind, reason: p.reason };
        for (const w of p.gone) cutAt.delete(w.i);
        for (const w of c.gone) cutAt.set(w.i, spec);
        Object.assign(p, candidateOf(p, c), { won: c });
      };
      if (gated && o.alternatives !== false) {
        for (const p of placed) {
          const cands = restartCandidates(p, rctx);
          if (cands && cands.length > 1) Object.assign(p, { cands, primaryParts: p.parts ?? null });
        }
        for (const p of placed.filter((p) => p.cands)) adopt(p, p.cands[0]);
      }
      // Every range inside the clip: a cut on its first or last word (a word
      // that starts before the clip) stops at the clip's edge (w230).
      for (const p of placed) [p.a, p.b] = [Math.max(p.a, sourceIn), Math.min(p.b, sourceOut)];
      // Each cut is recorded with its kind and reason for the person's review.
      const r = video({
        operation: "cut", layerId: clipId, ranges: placed.map((p) => [toComp(p.a), toComp(p.b)]), words: compWords,
        notes: placed.map((p) => (p.cands ? { ...candNote(p, p.cands[0]), alternatives: p.cands.slice(1).map((c) => ({ range: [toComp(c.a), toComp(c.b)], ...candNote(p, c) })) } : noteOf(p))),
      });
      // Which candidate each restart's gate placed (the rest stay behind it
      // for listening), and every candidate's verdict.
      for (const p of placed.filter((p) => p.cands)) {
        const e = (r.alternatives ?? []).find((x) => Math.abs(x.range[0] - toComp(p.a)) < 6e-3 && Math.abs(x.range[1] - toComp(p.b)) < 6e-3);
        if (!e) continue;
        const byAlt = (alt) => p.cands.find((c) => c.alt === (alt === "a" ? "b" : alt));
        const rows = [];
        for (const t of e.tried ?? []) {
          const c = byAlt(t.alt);
          if (!c) continue;
          rows.push({ ...restartRow(c, t.placed ? "placed" : `held: ${String(t.why ?? "the gate held it").replace(/\.+$/, "")}`), ...(t.alt === "a" ? { alt: "a", does: RESTART_DOES.a } : {}), placed: !!t.placed, cand: c });
        }
        p.rows = rows;
        if (e.won) {
          const w = byAlt(e.won);
          if (w && w !== p.won) adopt(p, w);
          p.wonAlt = e.won;
        }
      }

      const spans = r.cut ?? [];
      const overlap = (p) => ([x, y]) => x < toComp(p.b) - 1e-3 && y > toComp(p.a) + 1e-3;
      // A range the cut held (an edge would split a sounding word) goes to review.
      const heldPlans = placed.filter((p) => !spans.some(overlap(p)));
      for (const p of heldPlans) {
        const h = (r.held ?? []).find((h) => h.range && h.range[0] < toComp(p.b) && h.range[1] > toComp(p.a));
        // A held restart is told as asked, with every candidate's verdict.
        const primary = p.cands?.find((c) => c.alt === "b");
        if (primary && primary !== p.won) adopt(p, primary);
        const src = (t) => (typeof t === "number" ? fmt(toSource(t)) : null);
        // What the agent can do instead: cut at the lowest point between the
        // words (exact, with its measurement), or take the word the filler
        // runs into too when it is disposable ("but um").
        const options = [];
        const plain = [];
        // A dip under the speech by less than this is no edge to offer (w227:
        // "Okay," before "bye" had its lowest point 1.6 dB above the speech).
        if (h?.dip && !(h.dip.belowDb >= HELD_DIP_DB)) plain.push(`the lowest point there is ${h.dip.belowDb < 0 ? `${-h.dip.belowDb} dB louder than` : `only ${h.dip.belowDb} dB under`} the speech, no place to cut`);
        if (h?.dip && h.dip.belowDb >= HELD_DIP_DB) {
          const at = toSource(h.dip.at);
          options.push({ take: `${p.text || p.kind} only, cut exactly at the lowest point (${h.dip.db} dBFS, ${h.dip.belowDb} dB under the speech)`, source: h.edge === "start" ? [fmt(at), fmt(p.b)] : [fmt(p.a), fmt(at)], db: h.dip.db, belowDb: h.dip.belowDb, exact: true, asset: s.assetId, kind: p.kind, reason: p.reason, ...(p.text ? { words: p.text } : {}) });
        }
        const near = h?.edge === "end" ? p.R : p.L;
        const runsInto = p.words && near && (h?.edge === "end" ? near.start - p.gone[p.gone.length - 1].end : p.gone[0].start - near.end) < 0.1;
        // Offered even when that word is one to keep (w233), said so.
        const keepWord = runsInto && (!DISPOSABLE.has(near.text.toLowerCase().replace(/[^a-z']/g, "")) || CONJUNCTIONS.has(near.text.toLowerCase().replace(/[^a-z']/g, "")) || locked.has(near.i));
        if (keepWord) plain.push(`"${near.text}", which it runs into, is a word to keep`);
        if (runsInto) {
          const from = h?.edge === "end" ? p.words[0] : near.i, to = h?.edge === "end" ? near.i : p.words[1];
          const span = h?.edge === "end" ? [p.gone[0].start, near.end] : [near.start, p.gone[p.gone.length - 1].end];
          options.push({ take: h?.edge === "end" ? `${p.text} ${near.text}` : `${near.text} ${p.text}`, cut: { from, to, kind: p.kind, reason: `${p.reason} (with "${near.text}", said in one breath with it)` }, quietAt: src(h?.edge === "end" ? h.quietAfter : h?.quietBefore), asset: s.assetId, span: [fmt(span[0]), fmt(span[1])],
            ...(keepWord ? { note: `takes "${near.text}" too, a word ${locked.has(near.i) ? "keep locks" : "the sentence may need"}: apply it only if the line reads without it` } : {}) });
          // Keeping the word it runs into (w241), only where the sound
          // changes between them (w244: round 10's crossfade at the midpoint
          // of "for like" and "but um" left a scrap of the filler or a
          // clipped "for"): the gate measures the boundary, a dip or voicing
          // turning into a hiss. Where it runs straight through there is no
          // such edge, and the option isn't offered. pm.cuts.apply listens
          // and puts it back if a word comes out clipped or the filler plays.
          if (!options.some((x) => x.exact) && h?.edge !== "both") {
            const start = h?.edge === "start";
            const bd = h?.boundary ?? null;
            const joint = bd ? toSource(bd.at) : null;
            if (joint !== null && (start ? p.b - joint > MIN_WORD_CUT / 2 : joint - p.a > MIN_WORD_CUT / 2)) {
              const how = bd.by === "dip" ? `a ${bd.strength} dB dip` : "where the voice turns into a hiss";
              options.push({ take: `${p.text} only, keeping "${near.text}": cut where the sound changes between them (${how}), crossfaded ${Math.round(RUN_IN_FADE * 1000)} ms`, source: start ? [fmt(joint), fmt(p.b)] : [fmt(p.a), fmt(joint)], fade: RUN_IN_FADE, fadeEdge: start ? "start" : "end", keeps: near.text,
                boundary: { at: fmt(joint), by: bd.by, strength: bd.strength },
                asset: s.assetId, kind: p.kind, reason: p.reason, ...(p.text ? { words: p.text } : {}),
                note: `no quiet between "${p.text}" and "${near.text}", but the sound changes between them (${how}): cut there with a ${Math.round(RUN_IN_FADE * 1000)} ms crossfade; pm.cuts.apply listens to the join and puts the cut back if a word comes out clipped or the filler still plays` });
            } else {
              plain.push(`"${p.text}" runs straight into "${near.text}" (no dip and no change of sound between them), so no edge keeps "${near.text}" whole without part of "${p.text}"`);
            }
          }
        }
        review.push({
          kind: p.kind, reason: p.reason, words: p.words, text: p.text, ...(p.parts ? { parts: p.parts } : {}), why: `The cut held it: ${(h?.note ?? "an edge would split a sounding word").replace(/\.+$/, "")}.${h?.sameWord?.note ? ` ${h.sameWord.note}` : ""}${p.rows ? ` No other way to cut this restart placed safely either: ${p.rows.slice(1).map((x) => `(${x.alt}) ${x.does}: ${x.verdict}`).join("; ")} (alternatives).` : ""}${!options.some((x) => !x.note) && plain.length ? ` No clean cut: ${plain.join(", and ")}. Keep "${p.text || p.kind}"${options.some((x) => x.fade) ? `, cut it crossfaded where it runs into "${near.text}" (keeping it)` : ""}${options.some((x) => x.cut) ? `, or take "${near.text}" with it` : ""}${options.length ? " (options)" : ""}.` : ""}`,
          ...(h?.sameWord ? { sameWord: { word: h.sameWord.word, r: h.sameWord.r, offset: h.sameWord.offset, capable: false } } : {}),
          ...(p.rows ? { alternatives: p.rows.map(({ cand, placed, ...x }) => x) } : {}),
          edges: h ? [{ edge: h.edge, at: src(h.at), db: h.db ?? null, quietBefore: src(h.quietBefore), quietAfter: src(h.quietAfter), ...(h.dip ? { dip: { at: src(h.dip.at), db: h.dip.db, belowDb: h.dip.belowDb } } : {}) }] : [heldEdge("start", p.a), heldEdge("end", p.b)],
          ...(options.length ? { options } : {}),
        });
      }
      stampNow(spans);
      // Option times in composition time now, ready for pm.timeline.cut.
      for (const item of review) for (const x of item.options ?? []) if (x.source) x.now = [nowComp(spans)(x.source[0]), nowComp(spans)(x.source[1])];
      // The measured level at each edge of an exact cut: the gate's when it
      // measured them, else the levels read here.
      const exactEdges = (sa, sb, a, b) => {
        const gate = (r.edges ?? []).filter((e) => e.range[0] < sb && e.range[1] > sa);
        return gate.length ? gate.map(({ edge, db, quiet, sounding }) => ({ edge, db, quiet, sounding: sounding ?? null }))
          : q ? [["start", a], ["end", b]].map(([edge, t]) => ({ edge, db: q.at(t), quiet: q.quiet(t), sounding: null })) : [];
      };
      // The words a cut names that still play (their middle outside [a, b]).
      // A word timed onto quiet or its neighbour's tail plays nothing there:
      // it counts only when its kept part reaches speaking level.
      const audible = (x, y) => {
        if (!q) return true;
        for (let t = x; t <= y + 1e-9; t += q.step) if ((q.at(t) ?? -100) >= q.sound) return true;
        return false;
      };
      // Every named word whose middle still plays (where pm.timeline.transcript
      // puts it), with whether any of it reaches speaking level: a word
      // timed onto its neighbour's quiet tail plays nothing of itself (w227:
      // "Um" 65.08–65.12 on the tail of "crazy.").
      const keptOf = (p, a, b) => (p.gone ?? []).flatMap((w) => {
        const mid = (w.start + w.end) / 2;
        if (mid < a - 1e-3) return [{ ...w, sounding: audible(w.start, Math.min(w.end, a)) }];
        if (mid > b + 1e-3) return [{ ...w, sounding: audible(Math.max(w.start, b), w.end) }];
        return [];
      });
      const keptAll = [];
      const rangePlans = placed.filter((p) => spans.some(overlap(p)));
      const ranges = rangePlans.map((p) => {
        const [sa, sb] = spans.find(overlap(p));
        const [a, b] = [toSource(sa), toSource(sb)];
        // Joined on the same word said twice (the gate's sameWord).
        const same = (r.sameWord ?? []).find((x) => x.to[0] < sb + 1e-3 && x.to[1] > sa - 1e-3);
        return {
          kind: p.kind, reason: p.reason, words: p.words, text: p.text, start: fmt(sa), end: fmt(sb), seconds: fmt(sb - sa), source: [fmt(a), fmt(b)],
          before: p.L ? textOf(kept.filter((w) => w.i <= p.L.i && !cutAt.has(w.i)).slice(-3)) : "", after: p.R ? textOf(kept.filter((w) => w.i >= p.R.i && !cutAt.has(w.i)).slice(0, 3)) : "",
          left: fmt((p.L ? Math.max(0, a - p.L.end) : 0) + (p.R ? Math.max(0, p.R.start - b) : 0)), ...(p.L && p.R ? { leave: fmt(p.leave), ...(p.paced ? { paced: p.paced } : {}) } : {}), ...(p.near !== null && p.near < Math.min(0.06, p.leave / 2) - 0.005 ? { nearSpeech: fmt(p.near) } : {}),
          ...(p.parts ? { parts: p.parts } : {}),
          ...(p.L && p.R && (Math.max(0, a - p.L.end) + Math.max(0, p.R.start - b)) < p.leave - 0.015 ? { airShort: fmt(p.leave) } : {}),
          ...(p.exact ? { exact: true, edges: exactEdges(sa, sb, a, b) } : {}),
          ...(same ? { sameWord: { word: same.word, r: same.r, offset: same.offset } } : {}),
          ...(() => {
            const k = keptOf(p, a, b);
            if (!k.length) return {};
            keptAll.push(...k);
            const quiet = k.filter((w) => !w.sounding);
            return { keptWords: { words: k.map((w) => w.i), text: textOf(k), sounding: k.filter((w) => w.sounding).map((w) => w.i), ...(quiet.length ? { note: `${textOf(quiet)} (${quiet.map((w) => `${fmt(w.start)}–${fmt(w.end)} s`).join(", ")}): no sound at speaking level there, the transcript's time sits on the quiet next to it; the sound of it went with the cut.` } : {}) } };
          })(),
        };
      });
      // A cut removes every word it names, or says exactly which still play.
      for (const x of ranges.filter((x) => x.keptWords?.sounding.length)) {
        const loud = x.keptWords.sounding;
        const text = textOf(words.filter((w) => loud.includes(w.i)));
        review.push({ kind: x.kind, reason: x.reason, words: x.words, text: x.text, why: `The cut kept "${text}" (word${loud.length === 1 ? "" : "s"} ${loud.join(", ")}): an edge could not reach past ${loud.length === 1 ? "it" : "them"} without cutting into sound. Cut ${loud.length === 1 ? "it" : "them"} with pm.timeline.cut (exact) or leave ${loud.length === 1 ? "it" : "them"}.`, edges: [], keptWords: x.keptWords });
      }
      // Every join is heard before tighten returns (w227: the gate called all
      // 18 of a reel's edges safe and listening heard 9 clipped). A same-word
      // join that doesn't sound clean is put back; a join heard clipping a
      // word is widened on that word's side (pm.cuts.adjust, through the
      // gate) and heard again, up to twice, else put back. Each range says
      // what was heard; the ones changed or put back go to review.
      // Each restart's range says which candidate was cut and how every one fared.
      const restartOf = new Map();
      ranges.forEach((x, k) => {
        const p = rangePlans[k];
        if (!p.rows) return;
        restartOf.set(x, p);
        x.restart = { won: p.wonAlt, does: RESTART_DOES[p.wonAlt], tried: p.rows.map(({ cand, placed, ...y }) => y) };
      });
      // An edge in a word said over another voice: its times are a weak
      // read, so the range says so (w233: "Blood of Jesus" over the guest).
      if (gated && (read.overlapped ?? []).length) {
        const over = new Set(read.overlapped);
        for (const x of ranges) {
          const hit = words.filter((w) => over.has(w.i) && [x.source[0], x.source[1]].some((t) => t > w.start - 0.02 && t < w.end + 0.02));
          if (hit.length) x.overlap = `${hit.length === 1 ? "an edge sits" : "edges sit"} at "${textOf(hit)}", said over another voice: its times and speaker are a weak read. Listen to this join (pm.look.join) before keeping it.`;
        }
      }
      // One range per removal (w233: an aside and the retake it met came back
      // as two ranges with the same span, and the totals counted it twice).
      for (let k = ranges.length - 1; k > 0; k--) {
        const j = ranges.findIndex((y, i) => i < k && Math.abs(y.start - ranges[k].start) < 1e-3 && Math.abs(y.end - ranges[k].end) < 1e-3);
        if (j < 0) continue;
        const [x, y] = [ranges[j], ranges[k]];
        const partsOf = (z) => z.parts ?? [{ kind: z.kind, reason: z.reason, words: z.text, ...(z.words ? { wordRange: z.words } : {}) }];
        const parts = [...partsOf(x), ...partsOf(y)];
        const spansW = parts.map((q) => q.wordRange).filter(Boolean);
        const keep = restartOf.has(y) && !restartOf.has(x) ? y : x;
        Object.assign(keep, {
          parts, text: parts.map((q) => q.words).filter(Boolean).join(" "),
          words: spansW.length ? [Math.min(...spansW.map((w) => w[0])), Math.max(...spansW.map((w) => w[1]))] : keep.words,
          reason: new Set(parts.map((q) => q.kind)).size > 1 ? parts.map((q) => `${q.kind}: ${q.reason}`).join("; ") : [...new Set(parts.map((q) => q.reason))].join("; "),
          before: x.before, after: y.after,
        });
        ranges.splice(j, 1, keep);
        ranges.splice(k, 1);
      }
      const restoredIds = [];
      const swapped = new Map();
      const listening = { joins: 0, widened: [], restored: [], heard: {} };
      if (o.listen !== undefined && o.listen !== false && o.listen !== "near") fail(`listen is false (keep joins unheard) or "near" (hear only joins near speech); every join is heard by default; got ${JSON.stringify(o.listen)}.`);
      // listen: "near" (the rough cut, w255): only joins that could clip a
      // word are heard: a cut that names words, a same-word or restart join,
      // an exact edge, or an edge with under NEAR_SPEECH of measured quiet
      // before the voice. A pause cut with quiet on both sides is left as
      // the gate placed it.
      const nearSpeech = (x) => !q || x.words || x.sameWord || x.restart || x.exact || toSpeech(q, x.source[0], -1) < NEAR_SPEECH || toSpeech(q, x.source[1], 1) < NEAR_SPEECH;
      const toHear = o.listen === "near" ? ranges.filter(nearSpeech) : ranges;
      if (o.listen === "near") listening.quiet = ranges.length - toHear.length;
      if (gated && toHear.length && o.listen !== false) {
        const joinNow = (t) => fmt(t - spans.filter(([, y]) => y <= t + 1e-6).reduce((n, [u, v]) => n + v - u, 0));
        const hear = async (at) => (await settled("transcribe_media", { perceive: "joins", compositionId: currentCompId(), listen: true, at })).joins ?? [];
        const cutsAt = () => call("get_timeline", { limit: 1, cuts: true }).cuts ?? [];
        const tok = (t) => String(t ?? "").toLowerCase().replace(/[^a-z0-9']/g, "");
        let heardJoins = null;
        try { heardJoins = await hear(toHear.map((x) => joinNow(x.start))); } catch { /* no listening here: the joins stay as the gate made them */ }
        if (heardJoins) {
          listening.joins = heardJoins.length;
          let cutsNow = cutsAt();
          // A join heard clipping a word is widened on that word's side (an
          // in edge earlier, an out edge later) and heard again, up to twice.
          // Re-placed on the clipped word's side: first onto the measured
          // quiet before that word's sound (exactly, w230: "today" and
          // "fire." stayed clipped while the gate snapped a 0.04 s nudge
          // back), then wider by 0.04 s through the gate, heard each time.
          const widen = async (x, c, v, j) => {
            const word = tok(v.slice(8));
            const inSide = tok(j.listen.words?.in?.word) === word || (tok(j.listen.words?.out?.word) !== word && tok(j.inWords?.split(" ")[0]) === word);
            const sideOf = (src) => (inSide ? src[1] : src[0]);
            const startAt = sideOf(c.source);
            const goneW = (x.words ?? null) && words.filter((w) => w.i >= x.words[0] && w.i <= x.words[1]);
            const stop = inSide ? (goneW?.length ? goneW[goneW.length - 1].end : -Infinity) : (goneW?.length ? goneW[0].start : Infinity);
            const quietStep = () => {
              if (!q) return null;
              const here = sideOf(c.source);
              for (let d = q.step; d <= 0.25 + 1e-9; d += q.step) {
                const t = inSide ? here - d : here + d;
                if (inSide ? t < stop - 1e-3 : t > stop + 1e-3) return null;
                if (q.quiet(t)) return inSide ? -(d + q.step) : d + q.step;
              }
              return null;
            };
            let tries = 0, fixed = false, how = null;
            const plan = [];
            for (; tries < 3 && !fixed; tries++) {
              const quiet = tries === 0 ? quietStep() : null;
              const step = quiet !== null ? { by: quiet, exact: true } : { by: inSide ? -0.04 : 0.04 };
              if (tries === 0 && quiet === null) tries++;
              let a;
              try { a = await adjustCut(c.id, inSide ? { inEdge: step.by, ...(step.exact ? { exact: true } : {}) } : { outEdge: step.by, ...(step.exact ? { exact: true } : {}) }); } catch { break; }
              if (!a.adjusted || !a.id) break;
              plan.push(step.exact ? "quiet" : "gate");
              if (a.id !== c.id) swapped.set(c.id, a.id);
              cutsNow = cutsAt();
              c = cutsNow.find((y) => y.id === a.id) ?? c;
              Object.assign(x, { source: a.source, left: a.left ?? x.left });
              let again;
              try { again = (await hear([c.time])).find((y) => Math.abs(y.at - c.time) < 0.02); } catch { break; }
              v = again?.listen?.verdict ?? v;
              fixed = !v.startsWith("clipped:");
              if (fixed) how = plan[plan.length - 1];
            }
            const movedBy = Number(Math.abs(sideOf(c.source) - startAt).toFixed(3));
            return { c, v, tries, fixed, inSide, movedBy, how, back: startAt - sideOf(c.source) };
          };
          // A restart's next candidate, cut where the gate places it now (the
          // one in force put back first): its cut and join, or held.
          const recut = (cutId, p, k) => {
            if (cutId) video({ operation: "restore_cut", cutId });
            const host = strips().find((y) => y.assetId === s.assetId && y.type === s.type && typeof y.sourceIn === "number" && y.sourceIn <= k.a + 1e-6
              && (y.sourceOut ?? y.sourceIn + y.duration * (y.speed ?? 1)) >= k.b - 1e-6);
            if (!host) return { held: { note: "no clip plays that part of the media now" } };
            const sp = host.speed ?? 1, comp = (t) => host.from + (t - host.sourceIn) / sp;
            const toSrc = (t) => Number((host.sourceIn + (t - host.from) * sp).toFixed(3));
            const rr = cutAgain({ layerId: host.id, ranges: [[comp(k.a), comp(k.b)]], words: words.map((w) => [w.text, comp(w.start), comp(w.end)]), notes: [candNote(p, k, comp, sp)] });
            if (!(rr.cut ?? []).length) return { held: (rr.held ?? [])[0] ?? { note: "the gate held it" } };
            return { id: (rr.cutIds ?? [])[0] ?? null, source: [toSrc(rr.cut[0][0]), toSrc(rr.cut[0][1])], sameWord: (rr.sameWord ?? [])[0] ?? null };
          };
          for (const x of [...ranges].sort((a, b) => b.start - a.start)) {
            const t = joinNow(x.start);
            const j = heardJoins.find((y) => Math.abs(y.at - t) < 0.02);
            let v = j?.listen?.verdict ?? null;
            x.heard = v;
            if (v) listening.heard[v.split(":")[0]] = (listening.heard[v.split(":")[0]] ?? 0) + 1;
            if (x.sameWord) x.sameWord.heard = v;
            const rp = restartOf.get(x);
            const row = rp && x.restart.tried.find((y) => y.alt === rp.wonAlt);
            if (row && v) row.verdict = `cut; heard ${v}`;
            // A restart fails by ear when a word is clipped, doubled or
            // garbled, or when a word it names still sounds (keptWords); a
            // breath or a click at its join doesn't send it back.
            const keptLoud = rp && x.keptWords?.sounding?.length ? x.keptWords : null;
            if (rp && keptLoud) {
              v = `kept:${words.find((w) => w.i === keptLoud.sounding[0])?.text ?? "word"}`;
              row.verdict = `cut; "${textOf(words.filter((w) => keptLoud.sounding.includes(w.i)))}" still sounds`;
            }
            if (rp && !/^(clipped|doubled|garbled|kept)/.test(v ?? "clean")) continue;
            if (!v || v === "clean") continue;
            let c = cutsNow.find((y) => Math.abs(y.time - t) < 0.02);
            if (!c) continue;
            const putBack = (why) => {
              video({ operation: "restore_cut", cutId: c.id });
              restoredIds.push(c.id);
              ranges.splice(ranges.indexOf(x), 1);
              listening.restored.push({ text: x.text || x.kind, heard: v });
              review.push({ kind: x.kind, reason: x.reason, words: x.words, text: x.text, why, ...(x.sameWord ? { sameWord: { ...x.sameWord } } : {}), heard: v, edges: [] });
              cutsNow = cutsAt();
            };
            if (rp) {
              // A restart (w229): a clipped join is widened first; then the
              // next candidate the gate placed is cut and heard, in order;
              // the first heard clean stays. None: the restart is held, with
              // every candidate's verdict.
              const first = v;
              if (!x.sameWord && v.startsWith("clipped:")) {
                const w = await widen(x, c, v, j);
                ({ c, v } = w);
                x.heard = v;
                if (w.fixed) {
                  listening.widened.push({ text: x.text || x.kind, side: w.inSide ? "in" : "out", by: w.movedBy, onto: w.how, heard: v });
                  x.widened = { side: w.inSide ? "in" : "out", by: w.movedBy, onto: w.how, was: first };
                  row.verdict = `cut; heard ${first}, clean after moving the ${w.inSide ? "in" : "out"} edge ${w.movedBy} s`;
                  continue;
                }
                if (w.movedBy) row.verdict = `cut; heard ${first}, still ${v} after moving the edge ${w.movedBy} s`;
              }
              let cutId = c.id, won = null;
              const next = rp.rows.slice(rp.rows.indexOf(rp.rows.find((y) => y.alt === rp.wonAlt)) + 1).filter((y) => y.placed && y.alt !== "a");
              for (const y of next) {
                const row2 = x.restart.tried.find((z) => z.alt === y.alt);
                const got = recut(cutId, rp, y.cand);
                cutsNow = cutsAt();
                if (!got.id) {
                  if (cutId) swapped.set(cutId, null);
                  cutId = null;
                  row2.verdict = `held when cut again: ${String(got.held?.note ?? "").replace(/\.+$/, "")}`;
                  continue;
                }
                if (cutId) swapped.set(cutId, got.id);
                cutId = got.id;
                const cNow = cutsNow.find((z) => z.id === got.id);
                let heardK = null;
                try { heardK = cNow ? (await hear([cNow.time])).find((z) => Math.abs(z.at - cNow.time) < 0.02) : null; } catch { /* unheard */ }
                const vk = heardK?.listen?.verdict ?? null;
                row2.verdict = vk ? `cut; heard ${vk}` : "cut; not heard";
                if (!/^(clipped|doubled|garbled)/.test(vk ?? "clean")) {
                  won = { y, got, vk };
                  break;
                }
              }
              if (won) {
                if (keptLoud) review.splice(0, review.length, ...review.filter((y) => y.keptWords !== keptLoud));
                adopt(rp, won.y.cand);
                rp.wonAlt = won.y.alt;
                Object.assign(x, { text: rp.text, words: rp.words, reason: rp.reason, source: won.got.source, heard: won.vk });
                x.restart.won = won.y.alt;
                x.restart.does = RESTART_DOES[won.y.alt];
                if (won.got.sameWord) x.sameWord = { word: won.got.sameWord.word, r: won.got.sameWord.r, offset: won.got.sameWord.offset, heard: won.vk };
                else delete x.sameWord;
                delete x.keptWords;
                listening.switched = [...(listening.switched ?? []), { text: x.text, to: won.y.alt, was: first }];
                continue;
              }
              if (cutId) {
                video({ operation: "restore_cut", cutId });
                restoredIds.push(cutId);
              }
              cutsNow = cutsAt();
              ranges.splice(ranges.indexOf(x), 1);
              const primary = rp.cands.find((k) => k.alt === "b");
              if (primary && primary !== rp.won) adopt(rp, primary);
              if (keptLoud) review.splice(0, review.length, ...review.filter((y) => y.keptWords !== keptLoud));
              listening.restored.push({ text: rp.text || x.kind, heard: first });
              review.push({ kind: x.kind, reason: rp.reason, words: rp.words, text: rp.text, heard: first, edges: [], alternatives: x.restart.tried,
                why: `No way to cut this restart sounded clean, so it was put back: ${x.restart.tried.map((y) => `(${y.alt}) ${y.does}: ${y.verdict}`).join("; ")} (alternatives). Pick one (each has its source range), or cut by hand where you hear the restart.` });
              continue;
            }
            if (x.sameWord) {
              putBack(`The same-word join on "${x.sameWord.word}" (r ${x.sameWord.r}, offset ${x.sameWord.offset} s) didn't sound clean by ear (${v}${j.listen.heard ? `, heard "${j.listen.heard}"` : ""}), so the cut was put back. Leave it, or cut by hand where you hear the restart.`);
              continue;
            }
            if (!v.startsWith("clipped:")) continue;
            const first = v;
            const w = await widen(x, c, v, j);
            ({ c, v } = w);
            const { fixed, inSide, movedBy, how } = w;
            x.heard = v;
            if (fixed) {
              listening.widened.push({ text: x.text || x.kind, side: inSide ? "in" : "out", by: movedBy, onto: how, heard: v });
              x.widened = { side: inSide ? "in" : "out", by: movedBy, onto: how, was: first };
            } else if (x.kind === "pause" && (x.source[1] - x.source[0]) + (x.left ?? 0) < 1) {
              // A pause comes back only when that leaves no dead air.
              putBack(`Listening heard ${first.replace("clipped:", "\"")}" clipped at this join${movedBy ? `, still after moving the ${inSide ? "in" : "out"} edge ${movedBy} s toward quiet` : ""}, so the pause trim was put back (under 1 s of air).`);
            } else {
              // A word cut stays (the filler or restart is a sure fault; the
              // clip is the ear's call), on its first edges, for review.
              if (movedBy) {
                try {
                  const back = await adjustCut(c.id, inSide ? { inEdge: w.back, exact: true } : { outEdge: w.back, exact: true });
                  if (back.adjusted && back.id) { if (back.id !== c.id) swapped.set(c.id, back.id); Object.assign(x, { source: back.source, left: back.left ?? x.left }); }
                } catch { /* stays widened */ }
              }
              x.heard = first;
              review.push({ kind: x.kind, reason: x.reason, words: x.words, text: x.text, heard: first, edges: [], stillClipped: true,
                why: `Listening heard ${first.replace("clipped:", "\"")}" clipped at this join${movedBy ? ` (moving the ${inSide ? "in" : "out"} edge up to ${movedBy} s toward quiet didn't change that, so it is back where the gate put it)` : " and found no quiet to move the edge onto"}. Still clipped: listen, and nudge it with pm.cuts.adjust (exact) or restore it.` });
              listening.flagged = (listening.flagged ?? 0) + 1;
            }
          }
        }
      }
      // Dead air beside a held word cut still goes (w233: 0.72 s before a held
      // "uh" stayed with deadAir 0.3), and a pause trim the fold dropped
      // beside a cut that was held comes back: each trimmed through the gate
      // on the piece that plays it now, as a pause of its own.
      const air = [];
      for (const p of heldPlans) {
        if (!p.gone?.length || !Number.isFinite(deadAir)) continue;
        const first = p.gone[0], last = p.gone[p.gone.length - 1];
        const gapLeave = (L, R) => leaveFor(L, R, !L || ends.has(L.end) ? between : within, true).leave;
        if (p.L && first.start - p.L.end >= deadAir) air.push({ L: p.L, R: first, lo: p.L.end, hi: first.start, leave: gapLeave(p.L, first), why: `beside the held ${p.kind} "${p.text}"` });
        if (p.R && p.R.start - last.end >= deadAir) air.push({ L: last, R: p.R, lo: last.end, hi: p.R.start, leave: gapLeave(last, p.R), why: `beside the held ${p.kind} "${p.text}"` });
      }
      for (const { drop, beside } of droppedBeside) {
        if (heldPlans.includes(beside) && !air.some((g) => Math.abs(g.lo - drop.L.end) < 1e-3)) air.push({ L: drop.L, R: drop.R, lo: drop.L.end, hi: drop.R.start, leave: drop.leave, why: `put back: the cut beside it ("${beside.text || beside.kind}") was held` });
      }
      for (const g of air) {
        if (protIn(g.lo, g.hi).length) continue;
        const [a, b] = [g.lo + g.leave / 2, g.hi - g.leave / 2];
        if (b - a < Math.max(0.1, 2 / fps)) continue;
        const host = strips().find((y) => y.assetId === s.assetId && y.type === s.type && typeof y.sourceIn === "number" && y.sourceIn <= a + 1e-6 && (y.sourceOut ?? y.sourceIn + y.duration * (y.speed ?? 1)) >= b - 1e-6);
        if (!host) continue;
        const sp = host.speed ?? 1, comp = (t) => host.from + (t - host.sourceIn) / sp, toSrc = (t) => host.sourceIn + (t - host.from) * sp;
        const plan = { kind: "pause", reason: `${sec(g.hi - g.lo)} s of dead air ${g.why}`, words: null, text: "", L: g.L, R: g.R, leave: g.leave, parts: null, exact: false, asked: false };
        let rr;
        try { rr = video({ operation: "cut", layerId: host.id, ranges: [[comp(a), comp(b)]], words: words.map((w) => [w.text, comp(w.start), comp(w.end)]), notes: [noteOf(plan, comp, sp)] }); } catch { continue; }
        const c = (rr.cut ?? [])[0];
        if (!c) continue;
        const src = [toSrc(c[0]), toSrc(c[1])];
        ranges.push({ kind: "pause", reason: plan.reason, words: null, text: "", start: fmt(c[0]), end: fmt(c[1]), seconds: fmt(c[1] - c[0]), source: [fmt(src[0]), fmt(src[1])], before: g.L.text, after: g.R.text,
          left: fmt(Math.max(0, src[0] - g.L.end) + Math.max(0, g.R.start - src[1])), besideHeld: true });
      }
      const now = strips();
      const pieces = (air.length ? now.filter((x) => x.assetId === s.assetId && x.type === s.type && x.from >= s.from - 1e-3 && x.from < s.from + s.duration - 1e-3) : (r.pieceIds ?? []).map((id) => now.find((x) => x.id === id)).filter(Boolean)).sort((a, b) => a.from - b.from);
      // Every join where the face jumps is hidden the way an editor would
      // (w236: cleanups left talking heads jumping at every join): a gentle
      // punch-in framed on the face, alternating, where the jump shows; a
      // short dissolve where the framing is static and the head barely
      // moves; nothing where the cut lands on a cutaway or the jump is
      // invisible. Measured per join (faces and the picture either side).
      // `punchIn: false`: no punch-ins (dissolves only); `jumpCuts: false`:
      // cuts only.
      const hidden = s.type === "video" && o.jumpCuts !== false
        ? await hideJoins(s, pieces, { shots: o.shots ?? prog.shotChanges, whole: prog.spans, punchIn: o.punchIn, fps, speed, words, q })
        : { joins: [], jumps: [], punchedIn: [], dissolved: [], skipped: 0, scale: null };
      const { jumps, punchedIn, skipped } = hidden;
      // The sound at each join (w236): a level step between pieces is
      // evened with clip gain; a room-tone or tone step is bridged with a
      // short crossfade (the clip's own air either side).
      const sound = gated && o.sound !== false && pieces.length > 1 ? await smoothJoins(s, pieces, hidden, { whole: prog.spans, fps, speed, words, q }) : null;
      const shortest = pieces.reduce((m, x) => Math.min(m, x.duration), Infinity);
      // What each range takes now (an edge widened or moved since the cut),
      // and the total from the committed timeline: what this clip's pieces
      // play now against what the clip played (w233: 53.04 s was reported,
      // 39.83 s removed).
      for (const x of ranges) x.seconds = fmt(Math.max(0, x.source[1] - x.source[0]) / speed);
      const nowPieces = strips().filter((x) => x.assetId === s.assetId && x.type === s.type && x.from >= s.from - 1e-3 && x.from < s.from + s.duration - 1e-3
        && (x.sourceIn ?? 0) >= sourceIn - 1e-3 && (x.sourceIn ?? 0) < sourceOut - 1e-3);
      const committed = fmt(Math.max(0, s.duration - nowPieces.reduce((n, x) => n + x.duration, 0)));
      const atNow = (x) => {
        const piece = nowPieces.find((y) => Math.abs((y.sourceOut ?? (y.sourceIn ?? 0) + y.duration * speed) - x.source[0]) < 1.5 / fps);
        return piece ? fmt(piece.from + piece.duration) : null;
      };
      if (o.hold !== false) holdReview(s, review, words);
      const total = (list) => list.reduce((m, x) => m + x.seconds, 0);
      const pauses = ranges.filter((x) => x.kind === "pause"), others = ranges.filter((x) => x.kind !== "pause");
      const little = total(pauses) < 0.05 * s.duration;
      const count = (kind) => others.flatMap((x) => x.parts ?? [x]).filter((x) => x.kind === kind).length;
      const kinds = WORD_KINDS.filter(count).map((kind) => `${count(kind)} ${kind}${count(kind) === 1 ? "" : "s"}`).join(", ");
      const what = `${pauses.length ? `trimmed ${pauses.length} pause${pauses.length === 1 ? "" : "s"} of dead air (${sec(total(pauses))} s of ${sec(s.duration)} s)` : "trimmed no pauses"}` +
        (others.length ? ` and cut ${kinds} (${sec(total(others))} s)` : "");
      const near = ranges.filter((x) => x.nearSpeech !== undefined).length;
      const airShort = ranges.filter((x) => x.airShort !== undefined).length;
      const sameCount = ranges.filter((x) => x.sameWord).length;
      const otherWay = ranges.filter((x) => x.restart && x.restart.won !== "a" && x.restart.won !== "b");
      return {
        removed: committed, ...(Math.abs(committed - total(ranges)) > 0.05 ? { rangesTotal: fmt(total(ranges)) } : {}), cuts: ranges.length, clips: pieces.map((x) => x.id), duration: restoredIds.length || swapped.size ? call("get_timeline", { limit: 1 }).duration ?? 0 : r.compositionDuration ?? 0, cutIds: (r.cutIds ?? []).map((id) => { let k = id; for (let n = 0; swapped.has(k) && swapped.get(k) !== k && n < 64; n++) k = swapped.get(k); return k; }).filter((id) => id && !restoredIds.includes(id)),
        ...(listening.joins ? { listened: listening } : {}), ...(shortKept.length ? { shortKept } : {}),
        // Source seconds, plus where each was in the composition when cut
        // (compStart/compEnd) and where its join sits now (at).
        ranges: ranges.map((x) => ({ ...x, compStart: x.start, compEnd: x.end, at: atNow(x) })), review, shortest: fmt(Number.isFinite(shortest) ? shortest : 0), jumps, punchedIn, littleDeadSpace: little, folded, joinedTaken, ...(joinedKept.length ? { joinedKept } : {}),
        joins: hidden.joins, dissolved: hidden.dissolved, ...(hidden.insetKept ? { insetKept: hidden.insetKept } : {}), ...(sound ? { sound: sound.joins } : {}), rhythm: natural ? "natural" : "even",
        ...(keptWhole.size ? { protected: [...keptWhole.values()] } : {}),
        summary: `${little ? "There was little dead space: " : ""}${little ? what : what[0].toUpperCase() + what.slice(1)}.${keptNote}` +
          (keptWhole.size ? ` ${keptWhole.size} programme section${keptWhole.size === 1 ? "" : "s"} (${[...keptWhole.values()].map((x) => `${x.kind} ${x.seconds} s`).join(", ")}) kept whole, only the dead air beside ${keptWhole.size === 1 ? "it" : "them"} trimmed (protected; protect: false cuts through).` : "") +
          (folded.filter((f) => !f.cut && !f.trimmedLess).length ? ` ${folded.filter((f) => !f.cut && !f.trimmedLess).length} pause${folded.filter((f) => !f.cut && !f.trimmedLess).length === 1 ? " was" : "s were"} left in so no piece under ${minPiece} s plays alone (folded).` : "") +
          (folded.filter((f) => f.trimmedLess).length ? ` ${folded.filter((f) => f.trimmedLess).length} pause${folded.filter((f) => f.trimmedLess).length === 1 ? " keeps" : "s keep"} a little more air so no piece under ${minPiece} s plays alone (folded, trimmedLess).` : "") +
          (folded.filter((f) => f.cut).length ? ` ${folded.filter((f) => f.cut).map((f) => (f.text ? `"${f.text}"` : "a piece with no words")).join(", ")} (under ${minPiece} s, nothing worth keeping) went with the cut${folded.filter((f) => f.cut).length === 1 ? "" : "s"} beside ${folded.filter((f) => f.cut).length === 1 ? "it" : "them"} (folded).` : "") +
          (keptAll.length ? ` Still playing by the transcript's times: ${keptAll.map((k) => `"${k.text}" (${k.sounding ? "audible" : "no sound at speaking level"})`).join(", ")} (keptWords).` : "") +
          (hidden.joins.length ? ` Joins (joins): ${hidden.summary}.` : "") +
          (sound?.summary ? ` Sound at the joins: ${sound.summary}.` : "") +
          (skipped ? ` ${skipped} piece${skipped === 1 ? " has" : "s have"} animated scale or position, so no punch-in was set there.` : "") +
          (sameCount ? ` ${sameCount} restart${sameCount === 1 ? " said" : "s said"} on the same word with no quiet between ${sameCount === 1 ? "was" : "were"} joined on that word (sameWord).` : "") +
          (otherWay.length ? ` ${otherWay.length} restart${otherWay.length === 1 ? " was" : "s were"} cut another way: ${otherWay.map((x) => `"${x.text}" (${x.restart.won}: ${x.restart.does})`).join(", ")} (restart).` : "") +
          (near ? ` ${near} edge${near === 1 ? " sits" : "s sit"} within 0.06 s of speech (nearSpeech).` : "") +
          (listening.joins ? ` ${listening.quiet ? `Heard the ${listening.joins} join${listening.joins === 1 ? "" : "s"} near speech (${listening.quiet} with quiet either side were not heard)` : "Heard every join"}: ${Object.entries(listening.heard).map(([k, n]) => `${n} ${k}`).join(", ")}${listening.widened.length ? `; ${listening.widened.length} widened after a clipped word (${listening.widened.map((w) => `"${w.text}"`).join(", ")})` : ""}${listening.restored.length ? `; ${listening.restored.length} put back (${listening.restored.map((w) => `"${w.text}"`).join(", ")})` : ""} (listened).` : "") +
          (airShort ? ` ${airShort} join${airShort === 1 ? " has" : "s have"} less air than asked: the words beside ${airShort === 1 ? "it" : "them"} leave no room (airShort).` : "") +
          (air.length ? ` Dead air beside ${heldPlans.length === 1 ? "the held cut" : "held cuts"} was still trimmed (besideHeld).` : "") +
          (ranges.some((x) => x.overlap) ? ` ${ranges.filter((x) => x.overlap).length} edge${ranges.filter((x) => x.overlap).length === 1 ? " sits" : "s sit"} in speech said over another voice (overlap): listen there.` : "") +
          (shortKept.length ? ` ${shortKept.length} short piece${shortKept.length === 1 ? " holds a word" : "s hold words"} you kept, left short rather than after a long pause (shortKept).` : "") +
          (joinedKept.length ? ` ${joinedKept.map((x) => `"${x.text}"`).join(", ")} said in one breath with a filler ${joinedKept.length === 1 ? "was" : "were"} kept: a conjunction carries the sentence (joinedKept; name it in a cut to take it).` : "") +
          (review.some((x) => x.held) ? ` Held cuts stay in the project until settled or dismissed (pm.cuts.held()).` : "") + reviewNote() + audioNote,
      };
    };

    // What a script gets of a long clean-up, unless it asks for `full`: every
    // cut, what still needs a decision, and only the joins something was
    // done to or heard at. The measures behind them filled 20 KB of an
    // agent's read.
    const leanTighten = (r, o) => {
      if (o?.full || !r.ranges || JSON.stringify(r).length <= LEAN_BYTES) return r;
      const { jumps, joins, sound, folded, joinedTaken, ...rest } = r;
      const bad = (x) => x.heard && x.heard !== "clean";
      return {
        ...rest,
        ranges: r.ranges.map(({ start, end, compStart, compEnd, edges, leave, paced, restart, ...x }) => ({
          ...Object.fromEntries(Object.entries(x).filter(([k, v]) => v !== null && v !== "" && !(k === "reason" && x.kind === "pause"))),
          ...(restart ? { restart: { won: restart.won, does: restart.does, ...(bad(x) ? { tried: restart.tried } : {}) } } : {}),
        })),
        joins: (joins ?? []).filter((j) => j.did !== "none").map(({ at, did, pieces }) => ({ at, did, pieces })),
        ...(sound?.some((j) => j.did.length) ? { sound: sound.filter((j) => j.did.length).map(({ at, did }) => ({ at, did })) } : {}),
        ...(folded?.length ? { folded: folded.map(({ at, ...x }) => x) } : {}), ...(joinedTaken?.length ? { joinedTaken } : {}),
        compact: "{ full: true } returns every join's measures and each cut's edges",
      };
    };

    const grade = async (clips, o) => {
      // Several looks layer (w260: "cinematic" and "warm"): each one's moves
      // away from neutral add up.
      const names = Array.isArray(o.look) ? o.look : [o.look ?? "natural"];
      if (!names.length) fail(`pm.color.grade: look is a look or a list of looks. Looks: ${Object.keys(LOOKS).join(", ")}.`);
      const look = {};
      for (const name of names) {
        const one = LOOKS[name] ?? fail(`No look "${name}". Looks: ${Object.keys(LOOKS).join(", ")}.`);
        for (const [key, value] of Object.entries(one)) look[key] = (look[key] ?? NEUTRAL[key] ?? 0) + value - (NEUTRAL[key] ?? 0);
      }
      const k = Math.min(1, Math.max(0, o.strength ?? 1));
      const params = {};
      const steps = Object.fromEntries((effectInfo("colorWheels")?.params ?? []).map((p) => [p.key, p.step]));
      const snap = (key, v) => (steps[key] ? Number((Math.round(v / steps[key]) * steps[key]).toFixed(6)) : Number(v.toFixed(4)));
      for (const [key, value] of Object.entries(look)) {
        const base = NEUTRAL[key] ?? 0;
        params[key] = snap(key, base + (value - base) * k);
      }
      Object.assign(params, o.wheels ?? {});
      const all = strips();
      const encodings = new Map();
      const added = [];
      for (const id of clips) {
        const clip = all.find((x) => x.id === id) ?? fail(`No layer "${id}".`);
        if (o.fromLog !== false && clip.assetId) {
          if (!encodings.has(clip.assetId)) encodings.set(clip.assetId, encoding((call("probe_media", { assetId: clip.assetId }).video ?? [])[0]));
          const enc = encodings.get(clip.assetId);
          if (enc.log) {
            const [gamut, transfer] = LOG[enc.log];
            await pm.effects.add(id, "colorSpaceTransform", { inputGamut: GAMUT[enc.primaries] ?? gamut, inputTransfer: transfer, outputGamut: 0, outputTransfer: 0, toneMapping: enc.log === "appleLog" ? 7 : 6 });
          }
        }
        added.push(await pm.effects.add(id, "colorWheels", params));
      }
      return added;
    };

    const bed = async (music, o) => {
      const comp = call("get_timeline", { limit: 1 }).duration;
      const m = media().find((x) => x.id === music) ?? fail(`No media asset "${music}".`);
      const length = Math.min(m.duration ?? comp, comp);
      let layerId = needId(video({ operation: "insert", assetId: music, from: 0, sourceIn: 0, duration: length }).layerId, "pm.audio.bed");
      const placed = strips().find((x) => x.id === layerId);
      if (placed?.type === "video" && !placed.embeddedAudio) {
        await one({ type: "delete_layers", targets: [layerId] });
        fail(`${m.name} has no sound to use as a music bed.`);
      }
      if (placed?.type === "video") {
        const sound = needId(video({ operation: "separate_audio", layerId }).audioId, "pm.timeline.separateAudio");
        await one({ type: "delete_layers", targets: [layerId] });
        layerId = sound;
      }
      const voices = strips().filter((x) => x.id !== layerId && (x.type === "audio" || (x.type === "video" && x.embeddedAudio)));
      const [bedLevel, ...voiceLevels] = await Promise.all([
        parallel("media_waveform", { layerId, image: false }),
        ...voices.map((x) => parallel("media_waveform", { layerId: x.id, image: false })),
      ]);
      const lufs = (r) => r?.loudness?.integratedLufs;
      const voice = Math.max(...voiceLevels.map(lufs).filter((x) => typeof x === "number"), -70);
      const own = lufs(bedLevel) ?? -20;
      const gain = voices.length ? Math.min(1, Math.pow(10, (voice - (o.under ?? 18) - own) / 20)) : 1;
      const fit = (x) => Number(Math.min(x, length / 3).toFixed(3));
      call("edit_video", { operation: "audio", layerId, gain: Number(gain.toFixed(4)), fadeIn: fit(o.fadeIn ?? 1.5), fadeOut: fit(o.fadeOut ?? 2.5) });
      await one({ type: "reorder_layer", target: layerId, index: strips().length - 1 });
      const beds = Array.isArray(safeStateGet("__music_beds")) ? safeStateGet("__music_beds") : [];
      if (!beds.includes(layerId)) safeStateSet("__music_beds", [...beds, layerId]);
      return layerId;
    };

    // Titles, lower thirds, stat cards and end cards share one build: each
    // line measured as it is drawn, then rising to its place a beat after
    // the one before; the way out is a fade.
    const RISE = [0.16, 1, 0.3, 1];
    const FADE = 0.3;
    const addLine = async (words, o) => {
      const { style, ...rest } = o;
      const id = await pm.text.add(words, { align: "left", color: style.color, ...(style.font ? { font: style.font } : {}), ...rest });
      return { id, words, o, y: o.y, size: o.size };
    };
    // Where a line is drawn, or near it where nothing can measure.
    const lineBox = async (l) => {
      const { size, weight, align, x, boxWidth, start, duration } = l.o;
      const seen = await pm.layers.bounds(l.id, start + duration / 2).catch(() => null);
      if (seen) return seen;
      const width = Math.min(boxWidth || Infinity, textWidth(l.words, size, weight)), height = size * 0.86;
      const left = align === "center" ? x - width / 2 : x;
      return { left, right: left + width, width, top: l.y - height / 2, bottom: l.y + height / 2, height };
    };
    // Lines that would pass `most` pixels take a smaller size, all by the
    // same share.
    const fitLines = async (lines, most) => {
      const boxes = await Promise.all(lines.map(lineBox));
      const by = Math.min(1, most / Math.max(...boxes.map((b) => b.width)));
      return { by, width: Math.max(...boxes.map((b) => b.width)) * by };
    };
    const key = (target, path, keys) => ({ type: "replace_keyframes", target, path, keyframes: local(target, keys) });
    const inOut = (at, t, end, peak = 100) => {
      const out = Math.min(FADE, (end - at) / 4);
      return [{ time: t, value: 0, ease: "easeOut" }, { time: Math.min(t + 0.3, end - out), value: peak }, { time: end - out, value: peak, ease: "easeIn" }, { time: end, value: 0 }];
    };
    const riseLine = (l, i, at, end, wait = 0.1) => {
      const pace = Math.min(1, (end - at) / 2), t = at + (wait + i * 0.09) * pace;
      return [key(l.id, "position.y", [{ time: t, value: l.y + l.size * 0.45, ease: RISE }, { time: t + 0.7 * pace, value: l.y }]), key(l.id, "opacity", inOut(at, t, end))];
    };
    const softShadow = (l, size = l.size) => pm.effects.add(l.id, "shadow", { distance: 0, softness: Math.round(Math.max(12, size * 0.45)), opacity: 60 });
    const titleFade = (id, at, duration, peak) => {
      const edge = Math.min(0.4, duration / 3);
      return pm.keyframes.set(id, "opacity", [
        { time: at, value: 0, ease: "easeOut" }, { time: at + edge, value: peak },
        { time: at + duration - edge, value: peak, ease: "easeIn" }, { time: at + duration, value: 0 },
      ]);
    };
    // A title moved or made longer or shorter (w260: none could be): every
    // layer of it, its fades in and out at the new edges.
    const retimeTitle = async (t, o = {}) => {
      const ids = (typeof t === "string" ? [t] : [t?.text, t?.subtitle, t?.bar, t?.plate]).filter((x) => typeof x === "string");
      if (!ids.length) fail("pm.text.retime(title, { at, duration }): title is what pm.text.title returned, or a text layer.");
      const ds = await pm.layers.get(ids);
      const at = o.at ?? ds[0].start, duration = o.duration ?? ds[0].duration;
      if (!(duration > 0)) fail(`pm.text.retime: duration is seconds above 0, got ${duration}.`);
      for (const d of ds) {
        const peak = Math.max(...(d.properties.find((p) => p.path === "opacity")?.keyframes ?? []).map((k) => k.value), 0) || 100;
        await pm.layers.set(d.id, { start: at, duration });
        await titleFade(d.id, at, duration, peak);
      }
      return { at, duration, layers: ids };
    };
    const title = async (content, o) => {
      const c = openComp();
      const [W, H] = [c.width, c.height], short = Math.min(W, H);
      const kind = o.kind ?? "center";
      const at = o.at ?? 0, duration = o.duration ?? (kind === "lowerThird" ? 5 : 3.5), end = at + duration;
      const g = graphicsStyle(o);
      const label = kind === "lowerThird" ? "Lower third" : "Title";
      const base = { style: g, start: at, duration };
      // `from`: in from past that edge of the frame, easing to its place.
      const enter = (id, x, y, box) => {
        const side = o.from === "left" || o.from === "right";
        const off = { left: -box.right, right: W - box.left, top: -box.bottom, bottom: H - box.top }[o.from];
        const home = side ? x : y;
        return key(id, side ? "position.x" : "position.y", [{ time: at, value: home + off, ease: RISE }, { time: at + Math.min(0.8, duration / 3), value: home }]);
      };
      const come = (lines, box) => lines.flatMap((l, i) => (o.from ? [enter(l.id, l.o.x, l.y, box), key(l.id, "opacity", inOut(at, at, end))] : riseLine(l, i, at, end)));
      // `group`: one Agent Group, with the words and the bar as its controls.
      const finish = async (t) => {
        if (!o.group) return t;
        const group = await pm.layers.agentGroup([t.text, t.subtitle, t.bar, t.plate].filter(Boolean), typeof o.group === "string" ? o.group : `Title: ${content}`, [
          { layer: t.text, path: "c.text", label: kind === "lowerThird" ? "Name" : "Title" }, { layer: t.text, path: "c.color", label: "Colour" },
          ...(t.subtitle ? [{ layer: t.subtitle, path: "c.text", label: "Second line" }] : []),
          ...(t.bar ? [{ layer: t.bar, path: "c.color", label: "Bar colour" }] : []),
        ]);
        return { ...t, group };
      };
      if (kind === "lowerThird") {
        const margin = Math.round(short * 0.075);
        let size = Math.round(short * 0.06), small = Math.round(short * 0.032);
        const gap = Math.round(size * 0.45), pad = g.boxed ? Math.round(size * 0.5) : 0;
        const x = margin + pad + gap;
        // Its foot in the safe area; higher where captions run under it.
        const captioned = strips().some((l) => l.type === "captions" && l.visible !== false && l.from < end && l.end > at);
        const foot = Math.round(H * (W >= H ? (captioned ? 0.72 : 0.89) : captioned ? 0.56 : 0.76)) - pad;
        const plate = g.boxed ? await pm.layers.add("solid", { name: `Lower third plate: ${content}`, start: at, duration, content: { radius: Math.round(pad * 0.6) }, properties: { "c.color": g.plate } }) : null;
        const bar = await pm.layers.add("solid", { name: `Lower third bar: ${content}`, start: at, duration, content: { radius: 2 }, properties: { "c.w": Math.max(3, Math.round(short * 0.005)), "c.color": g.accent, "position.x": margin + pad } });
        const lines = [await addLine(content, { ...base, name: `Lower third: ${content}`, x, y: foot, size, weight: g.weight })];
        if (o.subtitle) lines.push(await addLine(o.subtitle, { ...base, name: `Lower third line 2: ${content}`, x, y: foot, size: small, weight: 500, color: g.muted }));
        const { by, width } = await fitLines(lines, W - margin * 2 - pad * 2 - gap);
        if (by < 1) {
          [size, small] = [Math.floor(size * by), Math.floor(small * by)];
          for (const [i, l] of lines.entries()) await pm.text.set(l.id, { size: (l.size = i ? small : size), tracking: trackingFor(l.size) });
        }
        const tall = Math.round(size + (lines[1] ? small * 1.35 : 0)), top = foot - tall;
        lines[0].y = top + size * 0.46;
        if (lines[1]) lines[1].y = foot - small * 0.46;
        if (!plate) for (const l of lines) await softShadow(l);
        const box = { left: margin, right: x + width + pad, top: top - pad, bottom: foot + pad };
        const grow = Math.min(0.5, duration / 4);
        await edit([
          ...lines.map((l) => ({ type: "set_property", target: l.id, path: "position.y", value: l.y })),
          { type: "set_property", target: bar, path: "c.h", value: tall }, { type: "set_property", target: bar, path: "position.y", value: top },
          ...(o.from ? [enter(bar, margin + pad, top, box)] : [
            key(bar, "c.h", [{ time: at, value: 0, ease: RISE }, { time: at + grow, value: tall }]),
            key(bar, "position.y", [{ time: at, value: foot, ease: RISE }, { time: at + grow, value: top }]),
          ]),
          key(bar, "opacity", inOut(at, at, end)),
          ...(plate ? [
            { type: "set_property", target: plate, path: "c.w", value: Math.round(box.right - box.left + gap * 0.5) }, { type: "set_property", target: plate, path: "c.h", value: tall + pad * 2 },
            { type: "set_property", target: plate, path: "position.x", value: box.left }, { type: "set_property", target: plate, path: "position.y", value: box.top },
            ...(o.from ? [enter(plate, box.left, box.top, box)] : []), key(plate, "opacity", inOut(at, at, end, 90)),
          ] : []),
          ...come(lines, box),
        ], "Lower third");
        return await finish({ text: lines[0].id, subtitle: lines[1]?.id ?? null, bar, ...(plate ? { plate } : {}) });
      }
      const top = kind === "top";
      const x = W / 2, boxWidth = Math.round(W * 0.86);
      const mid = top ? H * 0.16 : H * 0.5;
      const small = Math.round(short * (top ? 0.032 : 0.04));
      const head = await addLine(content, { ...base, name: `Title: ${content}`, align: "center", x, y: mid, size: Math.round(short * (top ? 0.08 : 0.135)), weight: g.weight, leading: 1.05, boxWidth });
      // Two lines at most: a longer title is set smaller.
      let box = await lineBox(head);
      for (let k = 0; k < 6 && box.height > head.size * 2.6; k++) {
        head.size = head.o.size = Math.floor(head.size * 0.85);
        await pm.text.set(head.id, { size: head.size, tracking: trackingFor(head.size) });
        box = await lineBox(head);
      }
      const lines = [head];
      if (o.subtitle) lines.push(await addLine(o.subtitle, { ...base, name: `Title line 2: ${content}`, align: "center", x, y: box.bottom + small * 1.2, size: small, weight: 500, color: g.muted, boxWidth }));
      // The two together sit on the middle.
      const shift = lines[1] ? (small * 1.7) / 2 : 0;
      for (const l of lines) { l.y -= shift; await softShadow(l, head.size * 0.6); }
      await edit([...lines.map((l) => ({ type: "set_property", target: l.id, path: "position.y", value: l.y })), ...come(lines, { left: 0, right: W, top: box.top - shift, bottom: box.bottom + small * 2 })], label);
      return await finish({ text: head.id, subtitle: lines[1]?.id ?? null, bar: null });
    };

    // The graphics house style (w263): titles, lower thirds, stat cards and
    // end cards take the saved one (pm.presets.save("graphics", …)), then
    // what the call gives.
    const GRAPHICS_KEYS = ["font", "color", "muted", "accent", "plate", "weight"];
    const checkGraphicsStyle = (style, where) => {
      if (!isObj(style)) fail(`${where}: a graphics style is an object of ${GRAPHICS_KEYS.join(", ")}.`);
      const bad = Object.keys(style).filter((k) => !GRAPHICS_KEYS.includes(k));
      if (bad.length) fail(`${where}: no graphics style key ${bad.map((k) => `"${k}"`).join(", ")}; the keys are ${GRAPHICS_KEYS.join(", ")}.`);
      return style;
    };
    const graphicsStyle = (o = {}) => {
      let saved = null;
      try { const h = skillsCall({ op: "house", kind: "graphics" }); saved = h.project ?? h.user ?? null; } catch { saved = null; }
      const pick = (x) => Object.fromEntries(Object.entries(isObj(x) ? x : {}).filter(([k, v]) => GRAPHICS_KEYS.includes(k) && v !== undefined && v !== null));
      const own = { ...pick(saved), ...pick(o) };
      // boxed: a plate was asked for, by the call or the saved style.
      return { color: "#FFFFFF", muted: "#FFFFFFD0", accent: "#FF7A3D", plate: "#0E0E10", weight: 700, ...own, boxed: own.plate !== undefined };
    };
    // An ease preset as the editor plays it: its cubic-bezier, solved for
    // the progress at a share of the time.
    const easeCurve = (ease) => {
      const preset = Array.isArray(ease) ? ease : (() => {
        const d = REG.presets.find((p) => p.kind === "ease" && p.id === (ease ?? "easeOut"))?.description ?? "";
        const m = d.match(/-?[0-9.]+/g);
        return m && m.length >= 4 ? m.slice(0, 4).map(Number) : [0.25, 0.1, 0.25, 1];
      })();
      const [x1, y1, x2, y2] = preset;
      const at = (a, b, t) => 3 * a * t * (1 - t) ** 2 + 3 * b * t * t * (1 - t) + t ** 3;
      return (x) => {
        if (x <= 0) return 0;
        if (x >= 1) return 1;
        let lo = 0, hi = 1;
        for (let i = 0; i < 40; i++) { const m = (lo + hi) / 2; if (at(x1, x2, m) < x) lo = m; else hi = m; }
        return at(y1, y2, (lo + hi) / 2);
      };
    };
    // A number that counts to `to` (w263, r08: text couldn't be keyed): the
    // layer's text is keyed once per frame where it changes, held.
    const countUp = async (layer, o = {}) => {
      const s = strips().find((x) => x.id === layer) ?? fail(`No layer "${layer}".`);
      if (s.type !== "text") fail(`pm.text.count: ${s.name} is a ${s.type} layer; numbers count on text layers (pm.text.add).`);
      if (!(typeof o.to === "number" && Number.isFinite(o.to))) fail("pm.text.count(layer, { to, from?, start?, end?, decimals?, prefix?, suffix?, separator?, ease? }): `to` is the number it lands on.");
      const from = o.from ?? 0;
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
      const onFrame = (x) => Math.round(x * fps) / fps;
      const t0 = onFrame(o.start ?? s.from), t1 = onFrame(o.end ?? Math.min(s.end - 1 / fps, t0 + 1.5));
      if (!(t1 > t0)) fail(`pm.text.count: it counts from ${t0} s to ${t1} s; the end must come after the start, inside the layer (${Number(s.from.toFixed(3))}–${Number(s.end.toFixed(3))} s).`);
      const places = (v) => (String(v).split(".")[1] ?? "").length;
      const decimals = o.decimals ?? Math.min(3, Math.max(places(from), places(o.to)));
      const sep = o.separator ?? ",";
      const fmt = (v) => {
        const r = Number(v.toFixed(decimals));
        const [i, f] = Math.abs(r).toFixed(decimals).split(".");
        return `${r < 0 ? "-" : ""}${o.prefix ?? ""}${sep ? i.replace(/\B(?=(\d{3})+(?!\d))/g, sep) : i}${f ? `.${f}` : ""}${o.suffix ?? ""}`;
      };
      const curve = easeCurve(o.ease ?? "easeOut");
      const keys = [];
      const frames = Math.round((t1 - t0) * fps);
      for (let i = 0; i <= frames; i++) {
        const text = fmt(from + (o.to - from) * curve(i / frames));
        if (keys.at(-1)?.value !== text) keys.push({ time: Number((t0 + i / fps).toFixed(6)), value: text, hold: true });
      }
      await one({ type: "replace_keyframes", target: layer, path: "c.text", keyframes: local(layer, keys) });
      return { layer, from: fmt(from), to: fmt(o.to), start: t0, end: t1, keys: keys.length };
    };
    // San Francisco, on every Mac: "SF Pro Display" is only there once
    // someone installs it, and draws as another font until then.
    const SYSTEM_FONT = "system-ui";
    // Letter spacing for a size: large type a little tighter, small as it is.
    const trackingFor = (size) => (size < 40 ? 0 : -Number((size * 0.022).toFixed(1)));
    // A text's width in pixels, a little wide (the caption fit's per-letter
    // advances, plus tracking in px).
    const textWidth = (text, size, weight, tracking = 0) => wordEm(text, { weight }) * size + tracking * Math.max(0, [...String(text)].length - 1);
    // A stat card (w263): a plate in a corner of the safe area holding a
    // small kicker, the value (counting up when it is a number and `count`
    // isn't false) and a label.
    const statCard = async (value, o = {}) => {
      const c = openComp();
      const [W, H] = [c.width, c.height], short = Math.min(W, H);
      const g = graphicsStyle(o);
      const at = o.at ?? fail("pm.text.stat(value, { at, … }): `at` is when it comes in (composition seconds), on the line that states it."), duration = o.duration ?? 5;
      const end = at + duration;
      const text = String(value), name = `Stat · ${text}`;
      const pad = Math.round(short * 0.038), margin = Math.round(short * 0.06);
      const plate = await pm.layers.add("solid", { name: `${name} · plate`, start: at, duration, content: { radius: Math.round(pad * 0.7) }, properties: { "c.color": g.plate } });
      const base = { style: g, start: at, duration, x: 0, y: 0 };
      const kicker = o.kicker ? await addLine(o.kicker, { ...base, name: `${name} · kicker`, size: Math.round(short * 0.026), weight: 600, color: g.accent }) : null;
      const val = await addLine(text, { ...base, name: `${name} · value`, size: Math.round(short * 0.13), weight: g.weight });
      const label = o.label ? await addLine(o.label, { ...base, name: `${name} · label`, size: Math.round(short * 0.03), weight: 500, color: g.muted }) : null;
      const lines = [kicker, val, label].filter(Boolean);
      const { by, width } = await fitLines(lines, Math.min(W - margin * 2, W >= H ? W * 0.6 : W) - pad * 2);
      if (by < 1) for (const l of lines) await pm.text.set(l.id, { size: (l.size = Math.floor(l.size * by)), tracking: trackingFor(l.size) });
      // Capitals and figures fill about 0.72 of their size.
      const cap = 0.72;
      let y = pad;
      for (const [i, l] of lines.entries()) {
        if (i) y += (l === label ? label.size : kicker.size) * 0.95;
        l.y = y + (l.size * cap) / 2;
        y += l.size * cap;
      }
      const plateW = Math.round(width + pad * 2), plateH = Math.round(y + pad);
      const place = o.place ?? "lowerLeft";
      const left = Math.round(place.endsWith("Right") ? W - margin - plateW : place === "center" ? (W - plateW) / 2 : margin);
      const [lo, hi] = W >= H ? [margin, H - margin] : safeZone(W, H);
      const top = Math.round(place.startsWith("upper") ? lo : place === "center" ? (H - plateH) / 2 : hi - plateH);
      const set = (target, path, v) => ({ type: "set_property", target, path, value: v });
      for (const l of lines) l.y += top;
      await edit([
        set(plate, "c.w", plateW), set(plate, "c.h", plateH), set(plate, "position.x", left), set(plate, "position.y", top),
        key(plate, "opacity", inOut(at, at, end, 90)),
        ...lines.flatMap((l, i) => [set(l.id, "position.x", left + pad), set(l.id, "position.y", l.y), ...riseLine(l, i, at, end)]),
      ], "Stat card");
      const m = text.match(/^([^0-9-]*)(-?[0-9][0-9,]*(?:\.[0-9]+)?)(.*)$/);
      const counted = o.count !== false && m ? await countUp(val.id, { to: Number(m[2].replace(/,/g, "")), from: o.countFrom ?? 0, start: at + 0.2, end: Math.min(end - 0.6, at + 1.6), prefix: m[1], suffix: m[3], decimals: (m[2].split(".")[1] ?? "").length, separator: m[2].includes(",") ? "," : "" }) : null;
      return { plate, kicker: kicker?.id ?? null, value: val.id, label: label?.id ?? null, layers: [plate, ...lines.map((l) => l.id)], start: at, end, ...(counted ? { counts: { from: counted.from, to: counted.to } } : {}) };
    };
    // Dark or light words, whichever reads on a colour.
    const wordsOn = (color) => {
      const m = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})/i.exec(color);
      const [r, gr, b] = m ? m.slice(1).map((x) => parseInt(x, 16)) : [255, 255, 255];
      return r * 0.299 + gr * 0.587 + b * 0.114 > 140 ? "#0E0E10" : "#FFFFFF";
    };
    // An end card (w263): a full-frame backdrop, a kicker, the headline and
    // a call to action on a button, built in and faded to black at the end.
    // A card over speech hides the speaker: review flags one.
    const endCard = async (headline, o = {}) => {
      const c = openComp();
      const [W, H] = [c.width, c.height], short = Math.min(W, H);
      const g = graphicsStyle(o);
      const tl = call("get_timeline", { limit: 1 });
      const duration = o.duration ?? 5;
      const at = o.at ?? Math.max(0, (tl.duration ?? c.duration) - duration);
      const end = at + duration;
      if (end > (tl.duration ?? 0) + 1e-6) await roomFor(end);
      // Over picture it fades in; after the picture ends (nothing under its
      // first moments) it cuts in, or the fade shows black (w263, r08).
      const under = strips().some((x) => ["video", "image", "solid", "shape", "composition"].includes(x.type) && x.visible !== false && x.from < at + 0.2 && x.end > at + 0.2);
      const backdrop = await pm.layers.add("solid", { name: "End card · backdrop", start: at, duration, properties: { "c.w": W, "c.h": H, "c.color": g.plate, "position.x": 0, "position.y": 0 } });
      const base = { style: g, start: at, duration, align: "center", x: W / 2, boxWidth: Math.round(W * 0.86) };
      const kSize = Math.round(short * 0.032), cSize = Math.round(short * 0.036), pillH = Math.round(cSize * 2.2);
      const head = await addLine(headline, { ...base, name: "End card · headline", y: H / 2, size: Math.round(short * 0.125), weight: g.weight, leading: 1.05 });
      let box = await lineBox(head);
      for (let k = 0; k < 6 && box.height > head.size * 2.6; k++) {
        head.size = head.o.size = Math.floor(head.size * 0.85);
        await pm.text.set(head.id, { size: head.size, tracking: trackingFor(head.size) });
        box = await lineBox(head);
      }
      const gap = Math.round(short * 0.055);
      const kicker = o.kicker ? await addLine(o.kicker, { ...base, name: "End card · kicker", y: box.top - kSize * 0.9, size: kSize, weight: 600, color: g.accent }) : null;
      let pill = null, cta = null;
      if (o.cta) {
        const y = box.bottom + gap + pillH / 2;
        const button = o.accent ?? g.color;
        pill = await pm.layers.add("shape", { name: "End card · button", start: at, duration, content: { shape: "rect", h: pillH, radius: pillH / 2, color: button }, properties: { "position.x": W / 2, "position.y": y } });
        cta = await addLine(o.cta, { ...base, boxWidth: 0, name: "End card · call to action", y, size: cSize, weight: 600, color: wordsOn(button) });
      }
      // All of it together sits on the middle.
      const shift = ((cta ? gap + pillH : 0) - (kicker ? kSize * 1.4 : 0)) / 2;
      const lines = [kicker, head, cta].filter(Boolean);
      for (const l of lines) l.y -= shift;
      const black = await pm.layers.add("solid", { name: "End card · fade to black", start: end - 0.6, duration: 0.6, properties: { "c.w": W, "c.h": H, "c.color": "#000000", "position.x": 0, "position.y": 0 } });
      const pillW = cta ? Math.round((await lineBox(cta)).width + pillH * 1.1) : 0;
      const rises = (l, i) => {
        const t = at + 0.25 + i * 0.1;
        return [key(l.id, "position.y", [{ time: t, value: l.y + l.size * 0.45, ease: RISE }, { time: t + 0.8, value: l.y }]), key(l.id, "opacity", [{ time: t, value: 0, ease: "easeOut" }, { time: t + 0.35, value: 100 }])];
      };
      const pressed = at + 0.25 + lines.length * 0.1;
      await edit([
        ...(under ? [key(backdrop, "opacity", [{ time: at, value: 0, ease: "easeOut" }, { time: at + 0.4, value: 100 }])] : []),
        ...lines.flatMap(rises),
        ...(pill ? [
          key(pill, "position.y", [{ time: pressed - 0.1, value: cta.y + cSize * 0.45, ease: RISE }, { time: pressed + 0.7, value: cta.y }]),
          key(pill, "opacity", [{ time: pressed - 0.1, value: 0, ease: "easeOut" }, { time: pressed + 0.25, value: 100 }]),
          key(pill, "c.w", [{ time: pressed - 0.1, value: pillH, ease: RISE }, { time: pressed + 0.6, value: pillW }]),
        ] : []),
        key(black, "opacity", [{ time: end - 0.6, value: 0 }, { time: end, value: 100 }]),
      ], "End card");
      return { backdrop, kicker: kicker?.id ?? null, headline: head.id, button: pill, cta: cta?.id ?? null, fade: black, layers: [backdrop, kicker?.id, head.id, pill, cta?.id, black].filter(Boolean), start: at, end };
    };

    const isMusicOnly = (c, detail, beds) => {
      if (beds.includes(c.id)) return true;
      if (c.type !== "audio") return false;
      if (MUSIC_NAME.test(c.name ?? "")) return true;
      const gainProp = detail?.properties?.find((p) => p.path === "c.gain");
      const gain = typeof gainProp?.value === "number" ? gainProp.value : 1;
      return gain <= 0.35;
    };

    // A join card (w232: every agent asked to hear a flagged join): the
    // levels a second either side of the join as the composition plays
    // them, the edge, the words on their times (a word the edge cuts into in
    // red, drawn to the edge) and what listening heard, as one image.
    const joinCard = async (j) => {
      const all = strips();
      const outC = all.find((x) => x.id === j.outLayer), inC = all.find((x) => x.id === j.inLayer);
      const at = j.at, t0 = at - 1, t1 = at + 1;
      const srcOf = (c) => (t) => c.sourceIn + (t - c.from) * (c.speed ?? 1);
      const levelsOf = async (c, a, b) => {
        if (!c?.assetId || typeof c.sourceIn !== "number" || !(b > a)) return null;
        const f = srcOf(c);
        const q = await measureQuiet(c.assetId, f(a) - 0.05, f(b) + 0.05);
        return q && typeof q === "object" ? { q, f } : null;
      };
      const [L, R] = await Promise.all([levelsOf(outC, Math.max(t0, outC?.from ?? t0), at), levelsOf(inC, at, Math.min(t1, inC?.end ?? t1))]);
      const db = [];
      for (let k = 0; k < 200; k++) {
        const t = t0 + k * 0.01 + 0.005;
        const [m, c] = t < at ? [L, outC] : [R, inC];
        const v = m && t >= c.from - 1e-6 && t < c.end + 1e-6 ? m.q.at(m.f(t)) : null;
        db.push(typeof v === "number" ? Math.round(v * 10) / 10 : null);
      }
      const words = [];
      for (const [c, before] of [[outC, true], [inC, false]]) {
        if (!c?.assetId || typeof c.sourceIn !== "number") continue;
        const sp = c.speed ?? 1, comp = (x) => c.from + (x - c.sourceIn) / sp;
        const edge = before ? (c.sourceOut ?? c.sourceIn + c.duration * sp) : c.sourceIn;
        for (const [k, w0] of (await dialogueWords(c.assetId).catch(() => [])).entries()) {
          const w = wordOf(w0, k);
          if (before ? !(w.start < edge - 1e-3) : !(w.end > edge + 1e-3)) continue;
          const [a, b] = before ? [comp(w.start), Math.min(comp(w.end), at)] : [Math.max(comp(w.start), at), comp(w.end)];
          if (b <= t0 || a >= t1) continue;
          words.push({ text: String(w.text).trim(), start: Number(a.toFixed(3)), end: Number(b.toFixed(3)), ...((before ? w.end > edge + 0.01 : w.start < edge - 0.01) ? { cut: true } : {}) });
        }
      }
      const v = j.listen?.verdict ?? null;
      const lines = [
        `${v ? `Verdict: ${v}${typeof j.listen.confidence === "number" ? ` (confidence ${j.listen.confidence})` : ""}` : "Not listened to"}. Air ${j.airAfter ?? "?"} s | ${j.airBefore ?? "?"} s.`,
        ...(j.listen ? [`Heard: "${j.listen.heard ?? ""}"`, `Should play: "${j.listen.expected ?? `${j.outWords ?? ""} | ${j.inWords ?? ""}`}"`] : [`Plays: "${j.outWords ?? ""} | ${j.inWords ?? ""}"`]),
        ...(j.problems?.length ? [`Problems: ${j.problems.join("; ")}`] : []),
      ];
      const q = L?.q ?? R?.q;
      // The breaths the join touches, drawn over the levels (w247).
      const breaths = (j.audio?.breaths ?? []).filter((x) => typeof x.start === "number" && typeof x.end === "number").map((x) => ({ start: at + x.start, end: at + x.end }));
      const br = v === "breath-cut" ? (j.breath ?? breathAt(j)) : null;
      if (br) lines.splice(1, 0, `Breath ${br.span[0]}-${br.span[1]} s ${br.side} the cut: ${br.side === "before" ? "out edge" : "in edge"} ${br.side === "before" ? "-" : "+"}${br.by ?? Math.abs(Object.values(br.edge)[0])} s${br.noisy ? " (noisy room)" : ""}.`);
      const r = JSON.parse(raw("script.card", JSON.stringify({ window: [t0, t1], at, title: `Join at ${at.toFixed(2)} s${v ? `: ${v}` : ""}`, levels: { start: t0, step: 0.01, db }, ...(q ? { quietDb: q.thr, speechDb: q.sound } : {}), words, breaths, lines })));
      return framesOf(r, () => ({ label: `join card at ${at.toFixed(2)} s (levels ±1 s, the cut in red, words on their times${v ? `, heard ${v}` : ""})`, time: at }))[0];
    };
    // A seam's picture change (sample_media_frames compare, 0–1) from which
    // a jump cut shows: the subject moved between the frames either side.
    const JUMP_MOVES = 0.02;
    // The edit's wording as it plays: a sentence whose first word or two
    // play and then the edit cuts away (or ends), and an edit that opens on
    // a back-reference ("like I said") to something it doesn't play.
    const wordingFindings = (tr, wordsByAsset) => {
      const out = [];
      const played = tr.words.filter((w) => !w.cut && String(w.text).trim());
      if (!played.length) return out;
      const sentence = new Map();
      for (const [asset, ws] of wordsByAsset) {
        const list = ws.map((w, k) => wordOf(w, k)).filter((w) => String(w.text).trim());
        for (const S of sentencesOf(list)) {
          const idx = list.filter((w) => w.start >= S.start - 1e-6 && w.end <= S.end + 1e-6).map((w) => w.i);
          for (const i of idx) sentence.set(`${asset}:${i}`, { idx, text: S.text });
        }
      }
      for (let p = 0; p < played.length; p++) {
        const w = played[p];
        const S = sentence.get(`${w.asset}:${w.index}`);
        if (!S || S.idx[0] !== w.index) continue;
        let m = 1;
        while (m < 2 && played[p + m]?.asset === w.asset && played[p + m].index === S.idx[m]) m++;
        if (m >= S.idx.length - 1) continue;
        const next = played[p + m];
        if (next && next.asset === w.asset && S.idx.includes(next.index)) continue;
        const said = played.slice(p, p + m).map((x) => x.text).join(" ");
        const end = played[p + m - 1];
        out.push({ kind: "sentence-start", time: end.end, layer: end.clip, words: played.slice(p, p + m), before: played[p - 1] ?? null, ends: !next, sentence: S.text,
          message: `"${said}" plays and then the edit ${next ? "cuts away" : "ends"} at ${end.end.toFixed(2)} s: ${m === 1 ? "it is" : "they are"} the first word${m === 1 ? "" : "s"} of "${S.text}", whose rest doesn't play. Cut ${m === 1 ? "it" : "them"} with the rest (a word cut from ${S.idx[0]}), or keep the sentence.` });
      }
      const first = played[0];
      const opening = played.slice(0, 12).map((x) => x.text).join(" ");
      const m = BACK_REFERENCE.exec(opening.toLowerCase().replace(/[^a-z' ]/g, " ").replace(/\s+/g, " ").trim());
      if (m && first.index > 0) out.push({ kind: "back-reference", time: first.start, layer: first.clip,
        message: `The edit opens on "${m[0].trim()}", which points back to something said before it that it doesn't play: start after it, cut it (a word cut), or open elsewhere.` });
      return out;
    };
    // Cards over a speaker on camera while their words play: a solid, image
    // or shape covering most of the frame (85%), near opaque (80%), above
    // the picture the words come from, for a second or more of speech. A
    // voice that runs on under a card from another recording is not one.
    const speechUnderCards = async (played) => {
      const c = openComp();
      const [W, H] = [c.width, c.height];
      const all = strips();
      const cards = all.filter((x) => ["solid", "image", "shape"].includes(x.type) && x.visible !== false && !x.parent);
      const speakers = new Map(all.filter((x) => x.type === "video" && x.assetId && !isFill(x.id)).map((x) => [x.id, x]));
      const words = played.filter((w) => speakers.has(w.clip));
      if (!cards.length || !words.length) return [];
      const details = await getLayers(cards.map((x) => x.id));
      const at = (d, path, t, dflt) => {
        const p = d.properties.find((q) => q.path === path);
        const ks = (p?.keyframes ?? []).slice().sort((a, b) => a.time - b.time);
        if (!ks.length) return typeof p?.value === "number" ? p.value : dflt;
        if (t <= ks[0].time) return ks[0].value;
        for (let i = 1; i < ks.length; i++) if (t <= ks[i].time) return ks[i - 1].value + ((t - ks[i - 1].time) / Math.max(1e-9, ks[i].time - ks[i - 1].time)) * (ks[i].value - ks[i - 1].value);
        return ks.at(-1).value;
      };
      const out = [];
      cards.forEach((x, k) => {
        const d = details[k];
        const share = (t) => {
          if (at(d, "opacity", t, 100) < 80) return 0;
          const sx = at(d, "scale.x", t, 100) / 100, sy = at(d, "scale.y", t, 100) / 100;
          const [w0, h0] = x.type === "image" ? pictureSize(d.content ?? {}, W, H) : [at(d, "c.w", t, W), at(d, "c.h", t, H)];
          const w = w0 * Math.abs(sx), h = h0 * Math.abs(sy);
          const px = at(d, "position.x", t, x.type === "solid" ? 0 : W / 2), py = at(d, "position.y", t, x.type === "solid" ? 0 : H / 2);
          const [x0, y0] = x.type === "solid" ? [px, py] : [px - w / 2, py - h / 2];
          const iw = Math.max(0, Math.min(W, x0 + w) - Math.max(0, x0)), ih = Math.max(0, Math.min(H, y0 + h) - Math.max(0, y0));
          return (iw * ih) / (W * H);
        };
        const hidden = words.filter((w) => {
          const s = speakers.get(w.clip);
          const mid = (w.start + w.end) / 2;
          return s.index > x.index && mid > x.from && mid < x.end && share(mid) >= 0.85;
        });
        const spoken = hidden.reduce((n, w) => n + (w.end - w.start), 0);
        if (hidden.length < 3 || spoken < 1) return;
        const [a, b] = [hidden[0].start, hidden.at(-1).end];
        const said = hidden.map((w) => w.text).join(" ");
        const lastWord = words.filter((w) => w.start < x.end).at(-1);
        out.push({
          time: Number(a.toFixed(3)), layers: [x.id, hidden[0].clip], measured: Number(spoken.toFixed(2)),
          message: `${x.name} covers the speaker on camera for ${Number((b - a).toFixed(2))} s of their speech (${a.toFixed(2)}–${b.toFixed(2)} s): "${said.length > 120 ? `${said.slice(0, 117)}…` : said}". Start it after the words it hides${lastWord && lastWord.end > x.from ? ` (the last ends at ${lastWord.end.toFixed(2)} s)` : ""}, or leave the speaker in view; a voice meant to run under the card is kept by saying so.`,
        });
      });
      return out;
    };
    const review = async (o) => {
      if (o.composition !== undefined && o.composition !== compId) {
        return pm.compositions.with(o.composition, (p) => p.review({ ...o, composition: undefined }));
      }
      // joins: hear only these joins again (w237: every fix took a full
      // listening pass of 51-96 s). Verdicts are kept by sound, so the
      // others cost nothing to keep; frames and the mix wait unless asked.
      let hearAt = null;
      if (o.joins !== undefined) {
        const usage = "pm.review({ joins }): cut ids from pm.cuts.list() (or join times, composition seconds) to hear again.";
        if (!Array.isArray(o.joins) || !o.joins.length || !o.joins.every((x) => typeof x === "string" || (typeof x === "number" && Number.isFinite(x)))) fail(usage);
        const inEffect = call("get_timeline", { limit: 1, cuts: true }).cuts ?? [];
        hearAt = o.joins.map((x) => (typeof x === "number" ? x : (inEffect.find((c) => isCut(c, x)) ?? fail(`No cut "${x}" in effect here. ${usage}`)).time));
        o = { frames: false, loudness: false, ...o, listen: true };
      }
      // The loudness target: the one asked for (rubric), else the one this
      // composition's mix was set to (pm.audio.mixLoudness), else the
      // default for its shape (LOUDNESS: -14 vertical, -16 landscape).
      const mixed = safeStateGet(`__loudness_target:${currentCompId()}`);
      const shape = (() => { try { const c = call("get_project_state", { indexOnly: true, layerLimit: 1 }).composition ?? {}; return [c.width ?? c.w ?? 1920, c.height ?? c.h ?? 1080]; } catch { return [1920, 1080]; } })();
      const byShape = loudnessFor(shape[0], shape[1]);
      const targetFrom = typeof o.rubric?.loudnessLufs === "number" ? "asked" : typeof mixed === "number" ? "mix" : "default";
      const rubric = { loudnessTolerance: 3, peakDb: -1, flashFrames: 3, ...(o.rubric ?? {}), loudnessLufs: o.rubric?.loudnessLufs ?? (typeof mixed === "number" ? mixed : byShape) };
      const targetSays = { asked: "the target asked for", mix: "the target the mix was set to", default: `the usual target for ${byShape === LOUDNESS.vertical ? "vertical online video" : "landscape video and podcasts"} (pass rubric.loudnessLufs for another)` }[targetFrom];
      // Where the time goes (ms per check), so a slow review says why.
      const took = {};
      const started = Date.now();
      let lap = started;
      const mark = (name) => { const now = Date.now(); took[name] = (took[name] ?? 0) + now - lap; lap = now; };
      const t = call("get_timeline", { limit: 500 });
      const fps = t.fps ?? 30;
      const compDur = t.duration ?? 0;
      // The mix renders while the other checks run (unless loudness: false).
      const audible = t.strips.some((x) => x.assetId && x.visible !== false && (x.type === "audio" || x.embeddedAudio));
      // What didn't change since the last review is not measured again
      // (w230: 18–26 s a review): the mix while the document's revision
      // stands, and each jump cut's picture change by its source times.
      const cached = [];
      const revision = (() => { try { return call("get_project_state", { indexOnly: true, layerLimit: 1 }).composition?.revision ?? null; } catch { return null; } })();
      const mixKey = `__review_mix:${currentCompId()}`;
      const lastMix = revision !== null ? safeStateGet(mixKey) : undefined;
      const mixRun = audible && o.loudness !== false
        ? (lastMix && lastMix.revision === revision && lastMix.mix
          ? (cached.push("loudness"), Promise.resolve(lastMix.mix))
          : measureMix({}).then((m) => { took.loudness = Date.now() - started; if (revision !== null) safeStateSet(mixKey, { revision, mix: m }); return m; }))
        : null;
      const findings = [];
      // Each finding is ranked (w241: review said ok with problems listed,
      // and flagged joins the ear called clean): "blocking" must be fixed,
      // "listen" is worth a listen. ok means nothing blocking.
      const add = (kind, message, time, layerId, measured, target, rank = "blocking") =>
        findings.push({ kind, rank, message, time: time ?? null, at: time ?? null, layers: Array.isArray(layerId) ? layerId : layerId ? [layerId] : [], measured: measured ?? null, target: target ?? null, frames: [] });
      const check = call("check_project", {});
      const KIND = {
        "no-visuals": "blank", "empty-frames": "blank",
        "media-offline": "offline-media", "media-failed": "offline-media", "media-in-cloud": "offline-media", "missing-media": "offline-media", "no-media": "offline-media", "missing-composition": "offline-media",
        "past-media-end": "past-media", "audio-clipping": "clipping",
        "never-visible": "hidden-layer", "outside-composition": "hidden-layer", "outside-work-area": "hidden-layer", "zero-duration": "hidden-layer",
      };
      // Black by design is no hole (w260: a title card's lead-in from black
      // and the beat after its fade out, then the title's own first frame at
      // opacity 0, were each blocking): a span that a layer fades out into
      // or in from, or a short lead-in at the very start, is listed apart.
      const designedBlack = [];
      const blackBy = (spans) => {
        const tol = 1.5 / fps + 1e-4;
        const near = t.strips.filter((x) => x.type !== "audio" && x.visible !== false && spans.some(([a, b]) => x.from <= b + tol && x.end >= a - tol));
        const details = near.length ? (() => { try { return call("get_project_state", { layerIds: near.map((x) => x.id), layerLimit: near.length, propertyLimit: 200, keyframeLimit: 200, cueLimit: 0 }).layers ?? []; } catch { return []; } })() : [];
        const opacity = details.map((d) => ((d.properties ?? []).find((p) => p.path === "opacity")?.keyframes ?? []).map((k) => ({ t: k.compositionTime ?? k.time, v: k.value })).sort((m, n) => m.t - n.t));
        return spans.map(([a, b]) => {
          if (b - a > 1.5 + 1e-6) return null;
          for (const ks of opacity) {
            for (let k = 0; k < ks.length; k++) {
              if (!(ks[k].v <= 0.1 && ks[k].t >= a - tol && ks[k].t <= b + tol)) continue;
              if (ks[k + 1]?.v > 0.1) return "a fade in from black";
              if (ks[k - 1]?.v > 0.1) return "a fade out to black";
            }
          }
          return a <= tol && b - a <= 0.5 ? "a lead-in from black" : null;
        });
      };
      for (const i of check.issues ?? []) {
        if (i.code === "empty-frames" && Array.isArray(i.ranges) && i.ranges.length) {
          const why = blackBy(i.ranges);
          const holes = i.ranges.filter((_, k) => !why[k]);
          i.ranges.forEach((r, k) => why[k] && designedBlack.push({ at: Number(r[0].toFixed(3)), seconds: Number((r[1] - r[0]).toFixed(3)), why: why[k] }));
          if (holes.length) add("blank", `Nothing is visible in ${holes.map((r) => `${r[0].toFixed(2)}–${r[1].toFixed(2)} s`).join(", ")}: those frames show only the background.`, holes[0][0], null, Number(holes.reduce((s, r) => s + r[1] - r[0], 0).toFixed(3)), 0);
          continue;
        }
        const r = (i.ranges ?? [])[0];
        add(KIND[i.code] ?? "other", i.message ?? i.code ?? "", r ? r[0] : null, i.layerId ?? null);
      }
      mark("check");
      const clips = t.strips.filter((x) => (x.type === "video" || x.type === "image") && x.visible !== false);
      for (const c of clips) {
        if (c.duration < rubric.flashFrames / fps) add("flash-frame", `${c.name} shows for ${Math.round(c.duration * fps)} frame(s) at ${c.from.toFixed(2)} s.`, c.from, c.id, Math.round(c.duration * fps), rubric.flashFrames);
      }
      // The programme whole (w258: a ripple left a 1.32 s gap and 1.36 s of
      // the speech twice, and review saw a 0.04 s blank): every hole in the
      // picture between the first clip and the last, and any two clips of
      // one recording playing at once past a blended join, are blocking.
      {
        const tol = 0.5 / fps + 1e-4;
        const prog = t.strips.filter((x) => (x.type === "video" || x.type === "audio") && x.assetId && !x.group && x.visible !== false && !isFill(x.id)).sort((a, b) => a.from - b.from);
        let reach = null, last = null;
        for (const c of prog.filter((x) => x.type === "video")) {
          if (reach !== null && c.from > reach + tol) add("gap", `Nothing plays for ${(c.from - reach).toFixed(2)} s between ${last.name} and ${c.name} (${reach.toFixed(2)}–${c.from.toFixed(2)} s). Close it up.`, Number(reach.toFixed(3)), [last.id, c.id], Number((c.from - reach).toFixed(3)), 0);
          if (reach === null || c.end > reach) { reach = c.end; last = c; }
        }
        const sounding = (x) => x.audible ?? (x.type === "audio" || x.embeddedAudio === true);
        for (let i = 0; i < prog.length; i++) {
          for (let j = i + 1; j < prog.length; j++) {
            const [a, b] = [prog[i], prog[j]];
            if (a.assetId !== b.assetId) continue;
            const o = Math.min(a.end, b.end) - Math.max(a.from, b.from);
            // A blended join overlaps its sides by up to 50 ms on purpose.
            if (!(o > 0.05 + tol)) continue;
            const at = Number(Math.max(a.from, b.from).toFixed(3));
            if (sounding(a) && sounding(b)) add("doubled-audio", `${a.name} and ${b.name} play the same recording at once for ${o.toFixed(2)} s from ${at} s: the speech is heard twice.`, at, [a.id, b.id], Number(o.toFixed(3)), 0);
            else if (a.type === b.type && a.type === "video") {
              // Two pictures of one media at once are a fault only when they
              // show the same moment of it (a ripple left a copy behind); a
              // cutaway to another moment of the same file, over the
              // speaker, is an edit (w261: review called b-roll cut from the
              // interview's own file duplicate footage).
              const srcAt = (x, t) => (typeof x.sourceIn === "number" ? x.sourceIn + (t - x.from) * (x.speed ?? 1) : null);
              const [sa, sb] = [srcAt(a, at), srcAt(b, at)];
              if (sa === null || sb === null || Math.abs(sa - sb) < 0.5) add("overlap", `${a.name} and ${b.name} show the same moment of the same footage at once for ${o.toFixed(2)} s from ${at} s.`, at, [a.id, b.id], Number(o.toFixed(3)), 0);
            }
          }
        }
      }
      // Jump cuts: back-to-back pieces of the same footage that skip source
      // time at the same framing. The frames on both sides show whether it
      // is one continuous shot.
      const seams = [];
      if (rubric.jumpCuts !== false) {
        const vids = clips.filter((x) => x.type === "video" && x.assetId && typeof x.sourceIn === "number" && typeof x.sourceOut === "number" && !isFill(x.id));
        for (const a of vids) {
          const b = vids.find((x) => x !== a && x.assetId === a.assetId && Math.abs(x.from - a.end) < 1.5 / fps);
          if (b && Math.abs(b.sourceIn - a.sourceOut) >= 1 / fps) seams.push([a, b]);
        }
      }
      if (seams.length) {
        const seamLayers = await getLayers([...new Set(seams.flat().map((x) => x.id))]);
        // A transition across the seam (tighten's dissolve) hides the jump
        // (w241: review flagged a jump a dissolve already covered).
        const eased = new Set(seamLayers.flatMap((d) => [...(isObj(d.transitions?.out) ? [`${d.id}:out`] : []), ...(isObj(d.transitions?.in) ? [`${d.id}:in`] : [])]));
        seams.splice(0, seams.length, ...seams.filter(([a, b]) => !eased.has(`${a.id}:out`) && !eased.has(`${b.id}:in`)));
        const framing = new Map(seamLayers.map((d) => [
          d.id,
          JSON.stringify(TRANSFORM.map((path) => {
            const p = d.properties.find((x) => x.path === path);
            return p ? [p.value, p.keyframes.length ? p.keyframes : null, p.expression] : null;
          })),
        ]));
        const same = seams.sort((x, y) => x[1].from - y[1].from).filter(([a, b]) => framing.get(a.id) === framing.get(b.id));
        // The picture either side of each seam: a jump cut shows only when a
        // face or subject moved between the two frames (a still shot, like a
        // ceiling or a slide, hides the cut).
        const change = new Map();
        const known = safeStateGet("__review_seams") ?? {};
        let seamHits = 0;
        const seamKey = (asset, a, b) => `${asset}:${Math.max(0, a.sourceOut - (a.speed ?? 1) / fps).toFixed(3)}:${b.sourceIn.toFixed(3)}`;
        for (const asset of new Set(same.map(([a]) => a.assetId))) {
          const mine = same.filter(([a, b]) => a.assetId === asset && !(seamKey(asset, a, b) in known));
          for (const [a, b] of same.filter(([x, y]) => x.assetId === asset && seamKey(asset, x, y) in known)) { change.set(b.id, known[seamKey(asset, a, b)]); seamHits++; }
          for (let k = 0; k < mine.length; k += 64) {
            const part = mine.slice(k, k + 64);
            try {
              const r = call("sample_media_frames", { assetId: asset, compare: part.map(([a, b]) => [Math.max(0, a.sourceOut - (a.speed ?? 1) / fps), b.sourceIn]) });
              part.forEach(([a, b], i) => { const v = r.compare?.[i]?.change ?? null; change.set(b.id, v); if (typeof v === "number") known[seamKey(asset, a, b)] = v; });
            } catch { /* no picture to compare: every seam counts */ }
          }
        }
        if (same.length && change.size) {
          if (seamHits) cached.push(`jumpCuts (${seamHits} of ${same.length})`);
          const keys = Object.keys(known);
          safeStateSet("__review_seams", keys.length > 400 ? Object.fromEntries(keys.slice(-400).map((x) => [x, known[x]])) : known);
        }
        for (const [a, b] of same) {
          const moved = change.get(b.id);
          if (typeof moved === "number" && moved < JUMP_MOVES) continue;
          const skip = Number((b.sourceIn - a.sourceOut).toFixed(2));
          add("jump-cut", `Jump cut at ${b.from.toFixed(2)} s: ${a.name} to ${b.name} ${skip >= 0 ? `skips ${skip}` : `goes back ${-skip}`} s of the same footage at the same framing${typeof moved === "number" ? `, and the picture moves across it (change ${moved})` : ""}. If it is one continuous shot, punch in on every other piece (pm.timeline.tighten does) or cover the cut.`, b.from, [a.id, b.id], typeof moved === "number" ? moved : skip, typeof moved === "number" ? JUMP_MOVES : null);
        }
      }
      mark("jumpCuts");
      // Captions in a vertical frame stay inside the platform safe zone
      // (clear of the top 12% and the bottom 20%, where the app's own text
      // and buttons sit).
      const W = t.width ?? compositions().find((c) => c.id === currentCompId())?.width ?? 0;
      const H = t.height ?? compositions().find((c) => c.id === currentCompId())?.height ?? 0;
      const captionLayers = t.strips.filter((x) => x.type === "captions" && x.visible !== false);
      if (rubric.captionSafeZone !== false && H > W && captionLayers.length) {
        for (const d of await getLayers(captionLayers.map((x) => x.id))) {
          const raw = d.content?.style ?? {};
          const v = (k, dflt) => raw[k]?.v ?? raw[k] ?? dflt;
          const leading = v("leading", 1.2), size = v("size", 54), lines = v("maxLines", 2);
          const h = lines * size * leading + (v("box", false) ? 2 * v("boxPadding", 14) : 0);
          const safe = (H * v("safeMargin", 8)) / 100;
          const placement = v("placement", "bottom");
          const top0 = placement === "top" ? safe : placement === "middle" ? H / 2 - h / 2 : H - safe - h;
          const shift = (d.properties.find((x) => x.path === "position.y")?.value ?? H / 2) - H / 2;
          const [y0, y1] = [top0 + v("offsetY", 0) + (typeof shift === "number" ? shift : 0), top0 + h + v("offsetY", 0) + (typeof shift === "number" ? shift : 0)];
          // Every cue's longest word, highlighted, inside the column (w232).
          {
            const st = captionStyleOf(d);
            const f = captionFit(st, await pm.captions.cues(d.id), W);
            if (!f.fits) add("caption-fit", `${d.name}: "${cased(f.worst, st)}" is wider than the ${f.column} px column at ${st.size} px${st.highlight ? ` with the ${st.highlightScale}% highlight` : ""}, so it runs off the frame. Set the size to ${f.size} (pm.captions.style(layer, { size: ${f.size} })) or shorten the cue.`, d.start, d.id, st.size, f.size);
          }
          if (y0 < 0.12 * H || y1 > 0.8 * H) {
            add("caption-safe-zone", `${d.name} sits ${y1 > 0.8 * H ? `down to ${Math.round((100 * y1) / H)}% of the frame height, under the bottom 20%` : `up at ${Math.round((100 * y0) / H)}% of the frame height, inside the top 12%`} where a vertical platform puts its own text and buttons. Use placement "middle" with offsetY about ${Math.round(H * 0.1)} (clear of any inset in the footage), or a larger safeMargin.`, d.start, d.id, Number((y1 > 0.8 * H ? y1 / H : y0 / H).toFixed(3)), y1 > 0.8 * H ? 0.8 : 0.12);
          }
        }
      }
      mark("captions");
      // The end: picture until the composition ends, never black or
      // captions alone after the last frame of footage (w227: reels'
      // captions ran 0.3–0.6 s on black).
      {
        const dur = t.duration ?? 0, fpsT = t.fps ?? 30;
        const pictures = t.strips.filter((x) => (x.type === "video" || x.type === "image" || x.type === "solid" || x.type === "text" || x.type === "shape") && x.visible !== false);
        const lastPicture = pictures.reduce((m, x) => Math.max(m, x.end), 0);
        const caps = t.strips.filter((x) => x.type === "captions" && x.visible !== false && x.end > lastPicture + 1e-6);
        if (pictures.length && dur - lastPicture >= 1 / fpsT - 1e-6) {
          add("tail", `${caps.length ? "Captions alone" : "Black"} for ${(dur - lastPicture).toFixed(2)} s after the last frame of footage (${lastPicture.toFixed(3)}–${dur.toFixed(3)} s). End the composition there (pm.compositions.set({ duration: ${Number(lastPicture.toFixed(6))} })) and trim what runs past it (pm.timeline.trim takes captions too).`, lastPicture, caps[0]?.id ?? null, Number((dur - lastPicture).toFixed(3)), 0);
        }
      }
      const sound = t.strips.filter((x) => x.assetId && x.visible !== false && (x.type === "audio" || x.embeddedAudio)).sort((a, b) => a.from - b.from);
      // Cuts inside words: transcribe in parallel, skip music-only clips, and
      // never silently swallow transcription failures into empty lists.
      let joins = [];
      let listened;
      // Transcription that fails (no speech model, the cloud refusing)
      // leaves the checks on words unchecked, said in the verdict and
      // `unchecked`, never fails the whole review (PMV-3: a day of failed
      // cloud transcription failed every review).
      // A stop or the script's time running out ends the review as it ends
      // any call. `unheard` keeps why the words went unread, `deaf` why
      // the joins went unheard.
      const unheard = [], deaf = [];
      const unread = (into) => (e) => {
        let why = String(e?.message ?? e).replace(/^.*?Error: /, "").replace(/^Call #\d+ \([^,]+, args [\s\S]*?\): /, "").replace(/[.\s]+$/, "");
        if (/time limit|time ran out|was stopped|paused or stopped|no longer active/.test(why)) throw e;
        try { const j = JSON.parse(why); if (j?.status === "model-required") why = "no speech model can transcribe it on this Mac yet (Settings › Transcription)"; } catch { /* plain words */ }
        if (!into.includes(why)) into.push(why);
      };
      if ((o.transcript !== false || o.listen === true) && sound.length) {
        const beds = Array.isArray(safeStateGet("__music_beds")) ? safeStateGet("__music_beds") : [];
        const audioOnlyIds = sound.filter((c) => c.type === "audio").map((c) => c.id);
        const audioDetails = audioOnlyIds.length ? new Map((await getLayers(audioOnlyIds)).map((d) => [d.id, d])) : new Map();
        const speechClips = sound.filter((c) => {
          const hasInteriorEdge = c.from >= 1 / fps || c.end < compDur - 1 / fps;
          if (!hasInteriorEdge) return false;
          return !isMusicOnly(c, audioDetails.get(c.id), beds);
        });
        const uniqueAssets = [...new Set(speechClips.map((c) => c.assetId))];
        // The dialogue read's words (aligned and brought to the measured
        // sound), the same edges tighten, cut and the gate use.
        const transcribed = await Promise.all(uniqueAssets.map(async (assetId) => { try { return [assetId, await dialogueWords(assetId)]; } catch (e) { unread(unheard)(e); return [assetId, []]; } }));
        const wordsByAsset = new Map(transcribed);
        // Every join as heard (pause, edge in a sounding word, voice entry,
        // doubled words): at a join its audit is the one verdict on a cut in
        // a word; edges with no join beside them are checked below on the
        // same dialogue words.
        let read = {};
        try { read = await settled("transcribe_media", { perceive: "joins", compositionId: currentCompId(), ...(o.listen === true ? { listen: true } : {}), ...(hearAt ? { at: hearAt } : {}) }); } catch (e) { unread(deaf)(e); }
        joins = (read.joins ?? []).filter((j) => !hearAt || hearAt.some((t) => Math.abs(j.at - t) < 0.02));
        if (read.listened) {
          listened = read.listened;
          // Kept for pm.timeline.transcript while these cuts stand.
          safeStateSet(`__listened:${currentCompId()}`, {
            sig: cutSig(),
            windows: (read.joins ?? []).filter((j) => Array.isArray(j.listen?.window)).map((j) => ({ w: j.listen.window, heard: String(j.listen.heard ?? ""), unplaced: j.listen.unplaced ?? [] })),
          });
          if (typeof listened.ms?.total === "number") took.listen = listened.ms.total;
          // A join that doesn't sound clean, by ear.
          for (const j of joins) {
            const v = j.listen?.verdict;
            if (!v || v === "clean") continue;
            const b = v === "breath-cut" ? breathAt(j) : null;
            if (b) j.breath = b;
            add("heard-join", b ? `The join at ${j.at.toFixed(2)} s, by ear: a breath plays cut off. ${b.says}` : `The join at ${j.at.toFixed(2)} s, by ear: ${(j.problems.find((x) => x.startsWith("heard: ")) ?? v).replace(/^heard: /, "")}. Move the edge onto the quiet beside the word (pm.cuts.adjust with the cut id), or restore the cut (pm.cuts.restore).`, j.at, j.inLayer, j.listen.confidence, null, HEARD_BLOCKS.has(String(v).split(":")[0]) ? "blocking" : "listen");
          }
          if (listened.error) add("other", `Couldn't listen to the joins: ${listened.error}`, null, null);
        }
        for (const j of joins) if (j.doubled) add("other", `The join at ${j.at.toFixed(2)} s plays "${j.doubled}" on both sides.`, j.at, j.inLayer);
        const atJoin = (c, edge) => joins.find((j) => (edge === "out" ? j.outLayer : j.inLayer) === c.id);
        for (const j of joins) {
          // The ear settles the static read: a join heard clean (a
          // deliberate same-word join, a dip) is no cut in a word.
          if (j.listen?.verdict === "clean") continue;
          for (const [edge, layer, t] of [["out", j.outLayer, j.at], ["in", j.inLayer, j.at]]) {
            const word = j.edgeInWord?.[edge];
            const c = speechClips.find((x) => x.id === layer);
            if (word && c) add("cut-in-word", `${c.name} ${edge === "out" ? "ends" : "starts"} inside "${word}".`, t, c.id);
          }
        }
        for (const j of joins) rankJoin(j);
        // Each join names its cut, so a fix needs no second read (w246).
        {
          const recorded = call("get_timeline", { limit: 1, cuts: true }).cuts ?? [];
          for (const j of joins) {
            const c = recorded.find((k) => typeof k.time === "number" && Math.abs(k.time - j.at) < 0.02);
            if (c) j.cutId = c.id;
          }
        }
        const suspects = [];
        for (const c of speechClips) {
          for (const [edge, at] of [["out", c.sourceOut], ["in", c.sourceIn]]) {
            if (typeof at !== "number") continue;
            if (atJoin(c, edge)) continue;
            // A through-edit (the same media carrying on, nothing removed,
            // as a restored cut leaves) is not a cut.
            if (speechClips.some((x) => x !== c && x.assetId === c.assetId && (edge === "out"
              ? Math.abs(x.from - c.end) < 1 / fps && Math.abs(x.sourceIn - c.sourceOut) < 1 / fps
              : Math.abs(x.end - c.from) < 1 / fps && Math.abs(x.sourceOut - c.sourceIn) < 1 / fps))) continue;
            if (edge === "in" && c.from < 1 / fps) continue;
            if (edge === "out" && c.end >= compDur - 1 / fps) continue;
            const w = (wordsByAsset.get(c.assetId) ?? []).find((w) => w.start + 0.03 < at && at < w.end - 0.03);
            if (w) suspects.push({ c, edge, at, w });
          }
        }
        // A word's time can run long; an edge the 10 ms levels show in quiet
        // is not inside it.
        const levelsFor = new Map(await Promise.all([...new Set(suspects.map((x) => x.c.assetId))].map(async (id) => {
          const ats = suspects.filter((x) => x.c.assetId === id).map((x) => x.at);
          return [id, await measureQuiet(id, Math.min(...ats) - 1, Math.max(...ats) + 1)];
        })));
        for (const { c, edge, at, w } of suspects) {
          const q = levelsFor.get(c.assetId);
          if (q && typeof q === "object" && q.quiet(at - 0.005) && q.quiet(at + 0.005)) continue;
          add("cut-in-word", `${c.name} ${edge === "out" ? "ends" : "starts"} inside "${w.text}".`, edge === "out" ? c.end : c.from, c.id);
        }
        // The wording as it plays (w234: a reel kept a sentence's "So" and
        // cut the rest of it, by an agent's own cut): a sentence's first
        // word or two playing alone before a cut or the end, and an
        // opening that points back to something the edit leaves out.
        let played = null;
        try {
          played = await editTranscript(wordsByAsset);
          for (const f of wordingFindings(played, wordsByAsset)) add(f.kind, f.message, f.time, f.layer);
        } catch { /* no transcript to read: the joins above stand */ }
        // A card over the speaker while they speak (w263, r08: an end card
        // hid the speaker's last 4.7 s of speech).
        const heard = (played?.words ?? []).filter((w) => !w.cut && String(w.text).trim());
        if (heard.length) {
          try {
            for (const f of await speechUnderCards(heard)) add("graphic-over-speech", f.message, f.time, f.layers, f.measured, 0);
          } catch { /* the layers could not be read: no finding */ }
        }

      }
      // Real rendered mix loudness (BS.1770 LUFS, true peak, LRA): never max-of-clips, never swallowed.
      mark("transcript");
      const mix = mixRun ? await mixRun : { integratedLufs: null, truePeakDb: null, loudnessRangeLu: null, peakDb: null, clipping: false, note: null };
      lap = Date.now();
      // When nothing was measured, say why (w199): no clip plays sound, or
      // the rendered mix is silent.
      let unmeasured = null;
      if (mix.integratedLufs === null) {
        const visual = t.strips.filter((x) => x.type === "video" && x.assetId && x.visible !== false);
        unmeasured = o.loudness === false && sound.length
          ? "Not measured: loudness: false skipped the mix."
          : !sound.length
          ? (visual.length
            ? `Nothing to measure: no audio layer, and no video clip plays its own sound (embedded audio is off on ${visual.length === 1 ? visual[0].name : `all ${visual.length} clips`}).`
            : "Nothing to measure: the composition has no clip with sound.")
          : `The rendered mix is silent: ${mix.note ?? "every 400 ms block is under the −70 LUFS gate."}`;
      }
      const deliveryLufs = mix.integratedLufs;
      const peakDb = mix.truePeakDb ?? mix.peakDb;
      const target = rubric.loudnessLufs;
      if (deliveryLufs !== null && Math.abs(deliveryLufs - target) > rubric.loudnessTolerance) {
        // What mixLoudness can reach: the peaks' headroom to the ceiling plus
        // the limiting it may add (none is needed to turn a mix down).
        const lean = mix.peakP95Db !== null && mix.peakP95Db !== undefined ? Math.min(LIMIT_MAX_DB, peakDb - mix.peakP95Db + LIMIT_BODY_DB) : 9;
        const reach = peakDb !== null && deliveryLufs < target
          ? Math.round((deliveryLufs + (rubric.peakDb - peakDb) + Math.max(0, lean)) * 10) / 10
          : target;
        add("loudness", reach >= target - rubric.loudnessTolerance
          ? `Mix plays at ${deliveryLufs} LUFS; ${target} LUFS is ${targetSays}. Run pm.audio.mixLoudness({ target: ${target} })${peakDb !== null && deliveryLufs < target && target - deliveryLufs > rubric.peakDb - peakDb ? " (its master limiter holds the peaks)" : ""}.`
          : `Mix plays at ${deliveryLufs} LUFS; ${target} LUFS is ${targetSays}, but its peaks allow about ${reach} LUFS even with the master limiter. Lower the loudest moments (clip gain), then run pm.audio.mixLoudness({ target: ${target} }).`,
          null, null, deliveryLufs, target);
      }
      if (peakDb !== null && peakDb > rubric.peakDb) {
        add("clipping", `True peak reaches ${peakDb} dBTP (limit ${rubric.peakDb} dBTP).`, null, null, peakDb, rubric.peakDb);
      }
      // What plays between the words: speech wants the room at least
      // NOISE_LU under it.
      if (deliveryLufs !== null && mix.noiseFloorLufs !== null && deliveryLufs - mix.noiseFloorLufs < NOISE_LU) {
        const under = Math.round((deliveryLufs - mix.noiseFloorLufs) * 10) / 10;
        add("noise", `Between the words the mix sits only ${under} LU under its loudness (${mix.noiseFloorLufs} LUFS): hiss, room or a bed is heard in the pauses. If it is noise on a voice, pm.audio.enhance(voiceClips) (the sound-cleanup skill).`,
          null, null, mix.noiseFloorLufs, Math.round((deliveryLufs - NOISE_LU) * 10) / 10, "listen");
      }
      // Esses whose band peaks reach the body of the voice (0 dB) are harsh.
      if (mix.sibilanceDb !== null && mix.sibilanceDb > SIBILANCE_DB) {
        add("sibilance", `Esses peak ${mix.sibilanceDb > 0 ? "+" : ""}${mix.sibilanceDb} dB against the body of the voice: harsh. Add audio.deesser to the voice clips (the sound-cleanup skill).`,
          null, null, mix.sibilanceDb, SIBILANCE_DB, "listen");
      }
      if (o.frames !== false) {
        lap = Date.now();
        const timed = findings.filter((f) => f.time !== null).slice(0, 4);
        if (timed.length) {
          const times = timed.flatMap((f) => [Math.max(0, f.time - 1 / fps), Math.max(0, f.time)]);
          const shot = await pm.look.frames(times, { width: 640 });
          timed.forEach((f, n) => { f.frames = [shot[2 * n], shot[2 * n + 1]].filter(Boolean); });
        }
        mark("frames");
      }
      // A card for each join heard not clean (up to six), first among its
      // finding's frames: what the listener heard, drawn.
      if (listened && o.cards !== false) {
        lap = Date.now();
        for (const f of findings.filter((x) => x.kind === "heard-join").slice(0, 6)) {
          const j = joins.find((x) => Math.abs(x.at - f.time) < 1e-3);
          if (!j) continue;
          try { const card = await joinCard(j); if (card) f.frames = [card, ...(f.frames ?? [])]; } catch { /* no card: the finding stands */ }
        }
        mark("cards");
      }
      took.total = Date.now() - started;
      // The compact form (asked, or when the whole would pass what a script
      // returns, w232): joins with a problem or a verdict that isn't clean
      // in full, the rest counted.
      // One count (w244: blocking 3 beside joinRanks.blocking 1 with 2
      // findings listed): a join with a blocking finding at it is a
      // blocking join, and `blocking` counts blocking joins plus blocking
      // findings at no join.
      const joinOf = (f) => (typeof f.time === "number" ? joins.find((j) => Math.abs(j.at - f.time) < 1e-3) ?? null : null);
      for (const f of findings) if (f.rank === "blocking") { const j = joinOf(f); if (j) j.rank = "blocking"; }
      const flaggedJoin = (j) => (j.problems?.length ?? 0) > 0 || (j.listen && j.listen.verdict !== "clean") || !!j.doubled;
      const compact = o.compact ?? (JSON.stringify({ findings, joins, listened }).length > LEAN_BYTES);
      // Compact joins carry what to act on (where, the words, the problems,
      // the verdict), not the measures behind them (w242: 20 flagged joins
      // passed 16 KB even compact). Their problems already say what the
      // sound measures found.
      const slimJoin = (j) => ({
        ...(j.cutId ? { cutId: j.cutId } : {}), at: j.at, outLayer: j.outLayer, inLayer: j.inLayer, outSource: j.outSource, inSource: j.inSource,
        pause: j.pause, airAfter: j.airAfter, airBefore: j.airBefore, outWords: j.outWords, inWords: j.inWords,
        edgeInWord: j.edgeInWord, voiceIn: j.voiceIn, doubled: j.doubled, problems: j.problems, audio: null,
        ...(j.rank ? { rank: j.rank } : {}), ...(j.settled ? { settled: j.settled } : {}),
        ...(j.tight ? { tight: { crossfade: j.tight.crossfade, note: j.tight.note } } : {}),
        ...(j.sameWord ? { sameWord: j.sameWord } : {}),
        ...(j.breath ? { breath: { span: j.breath.span, side: j.breath.side, edge: j.breath.edge, ...(j.breath.noisy ? { noisy: j.breath.noisy } : {}) } } : {}),
        ...(j.listen ? { listen: { verdict: j.listen.verdict, confidence: j.listen.confidence, ...(j.listen.heard !== undefined ? { heard: j.listen.heard } : {}), ...(j.listen.expected !== undefined ? { expected: j.listen.expected } : {}) } } : {}),
      });
      const shown = compact ? joins.filter(flaggedJoin).map(slimJoin) : joins;
      // Compact: a heard-join or cut-in-word finding at a listed join is
      // that join's problem, said once there (counted in findingsInJoins).
      // One with frames (a join card) stays, to show.
      const atListedJoin = (f) => compact && (f.kind === "heard-join" || f.kind === "cut-in-word") && !(f.frames?.length) && typeof f.time === "number" && shown.some((j) => Math.abs(j.at - f.time) < 1e-3);
      const byRank = (r) => joins.filter((j) => j.rank === r).length;
      // A review of some joins (joins: [...]) counts only those joins (w251:
      // a scoped review's totals counted blockers elsewhere in the edit):
      // what it found elsewhere is listed apart (outside), never totalled.
      // In scope: at a join heard, or at a time asked (a join that went
      // unheard keeps what was found at it).
      const asked = (f) => !!joinOf(f) || (typeof f.time === "number" && hearAt.some((t) => Math.abs(f.time - t) < 0.02));
      const scopedOut = hearAt ? findings.filter((f) => !asked(f)) : [];
      const counted = hearAt ? findings.filter(asked) : findings;
      const blocking = byRank("blocking") + counted.filter((f) => f.rank === "blocking" && !joinOf(f)).length;
      // Words and joins unread for the same reasons read as one line.
      const sameWhy = unheard.length > 0 && deaf.length > 0 && deaf.every((w) => unheard.includes(w));
      return {
        ...(cached.length ? { cached } : {}),
        ok: blocking === 0,
        verdict: (blocking ? `${blocking} blocking problem${blocking === 1 ? "" : "s"} to fix (${byRank("blocking")} at joins)` : counted.length || byRank("listen") ? `nothing blocking; ${counted.length + byRank("listen")} worth a listen` : "nothing to fix") + (hearAt ? ` in the ${hearAt.length} join${hearAt.length === 1 ? "" : "s"} asked` : "") + (unheard.length ? "; cuts inside words not checked (transcription failed)" : "") + (deaf.length && !sameWhy ? `; ${hearAt ? "the joins asked" : "the joins"} not heard` : ""),
        blocking,
        ...(unheard.length || deaf.length ? { unchecked: sameWhy
          ? [`Cuts inside words and the joins: transcription failed (${unheard.join("; ")}). Watch the joins instead (pm.watch), or fix transcription and review again.`]
          : [
            ...(unheard.length ? [`Cuts inside words: transcription failed (${unheard.join("; ")}). Fix transcription and review again, or watch the cuts (pm.watch).`] : []),
            ...(deaf.length ? [`The joins${hearAt ? " asked" : ""}: they couldn't be heard (${deaf.join("; ")}). Watch them instead (pm.watch), or review again.`] : []),
          ] } : {}),
        ...(hearAt ? { scope: { joins: hearAt.length, heard: joins.length, outside: scopedOut.length, ...(scopedOut.length ? { outsideBlocking: scopedOut.filter((f) => f.rank === "blocking").length, note: "Findings away from the joins asked (outside) are not counted in this review's totals: review without joins for the whole edit." } : {}) } } : {}),
        ...(joins.length ? { joinRanks: { blocking: byRank("blocking"), listen: byRank("listen"), info: byRank("info"), clean: byRank("clean") } } : {}),
        composition: currentCompId(),
        duration: compDur,
        ...(designedBlack.length ? { designedBlack } : {}),
        // Compact: a finding at a listed join says what and where; how to
        // fix it is said once in the note.
        findings: (compact ? counted.filter((f) => !atListedJoin(f)) : counted),
        ...(scopedOut.length ? { outside: scopedOut.slice(0, 12).map((f) => ({ kind: f.kind, rank: f.rank, time: f.time ?? null, message: String(f.message).slice(0, 200) })) } : {}),
        joins: shown,
        ...(compact && findings.some(atListedJoin) ? { findingsInJoins: findings.filter(atListedJoin).length } : {}),
        ...(compact ? { compact: true, joinsClean: joins.length - shown.length, note: `${joins.length - shown.length} of ${joins.length} joins are clean and counted, not listed (compact); every join with a problem is in joins, without its sound measures (audio, the listen details). Heard-join and cut-in-word findings at a listed join are its problems there (findingsInJoins counts them). A join heard not clean: move its edge onto the quiet beside the word (pm.cuts.adjust with the cut id), or restore the cut (pm.cuts.restore). review({ compact: false }) lists them all whole.` } : {}),
        ...(listened ? { listened } : {}),
        took,
        loudness: {
          integratedLufs: mix.integratedLufs,
          deliveryLufs,
          truePeakDb: mix.truePeakDb,
          loudnessRangeLu: mix.loudnessRangeLu,
          peakDb,
          unmeasured,
          target,
          targetFrom,
        },
      };
    };

    // Heard verdicts that block (the words come out wrong); a breath cut or
    // a click is worth a listen.
    const HEARD_BLOCKS = new Set(["clipped", "missing", "doubled", "garbled", "left"]);
    // Speech this few dB over the recording's room floor is a noisy room
    // (a street): a breath call there may be the room itself.
    const NOISY_ROOM_DB = 24;
    // Where a breath the cut splits is, and which edge to move by how much
    // (w247: breath-cut verdicts over street noise named no place, and an
    // in edge moved 0.15 s earlier, into the breath, changed nothing).
    const breathAt = (j) => {
      const all = (j.audio?.breaths ?? []).filter((x) => typeof x.start === "number" && typeof x.end === "number");
      const b = all.find((x) => x.touchesCut) ?? all[0];
      if (!b) return null;
      const r2 = (x) => Number(x.toFixed(2));
      const [s0, s1] = [r2(j.at + b.start), r2(j.at + b.end)];
      const before = b.side === "out" || (b.start + b.end) / 2 < 0;
      const by = r2(before ? Math.max(0.02, -b.start + 0.02) : Math.max(0.02, b.end + 0.02));
      const room = j.audio?.room;
      const noisy = room && typeof room.db === "number" && typeof room.speechDb === "number" && room.speechDb - room.db < NOISY_ROOM_DB;
      // Where the edge goes, in the media (w261: a move by seconds was
      // pulled back by the gate onto the word's transcript time, the breath
      // stayed, and each review asked a new amount): a source time placed
      // exactly, which is where the measured breath begins (or ends).
      const r3 = (x) => Number(x.toFixed(3));
      const src = before ? (typeof j.outSource === "number" ? r3(j.outSource - by) : null) : (typeof j.inSource === "number" ? r3(j.inSource + by) : null);
      const edge = src === null ? (before ? { outEdge: -by } : { inEdge: by }) : before ? { outAt: src } : { inAt: src };
      const call_ = `pm.cuts.adjust(${j.cutId ? `"${j.cutId}"` : "cutId"}, ${JSON.stringify(edge).replace(/"(\w+)":/g, "$1: ")})`;
      return { span: [s0, s1], side: before ? "before" : "after", edge, by, ...(noisy ? { noisy: `speech stands only ${r2(room.speechDb - room.db)} dB over the room (${room.db} dBFS)` } : {}),
        says: `The breath runs ${s0}–${s1} s (composition), ${before ? "before the cut, cut off at its end" : "after the cut, starting at it"}: put the ${before ? "out edge" : "in edge"} ${by} s ${before ? "earlier" : "later"}, ${src === null ? "" : `at ${src} s in the media, `}placed exactly (${call_}) so the cut takes the whole breath.${noisy ? ` The room is noisy (${`speech stands only ${r2(room.speechDb - room.db)} dB over it`}): this may be the room, not a breath; worth a listen, not a fix.` : ""}` };
    };
    // One join's problems ranked (w241): "blocking" (a word cut while it
    // sounds, an edge at speech level, words doubled or heard wrong),
    // "listen" (a breath split, a click, a level or room step of ROOM_LISTEN_DB or more,
    // a breath cut or click by ear) or "info" (the rest). The ear settles
    // the static ones: a join heard clean has no blocking static problem.
    const ROOM_LISTEN_DB = 6;
    const rankJoin = (j) => {
      const heard = j.listen?.verdict;
      const clean = heard === "clean";
      const db = (x) => Number((String(x).match(/([\d.]+) dB/) ?? [])[1] ?? 0);
      const rankOf = (x) => {
        if (/^heard: /.test(x)) return /clipped|both sides|come out as|still plays|is gone at the cut/.test(x) ? "blocking" : "listen";
        if (/cuts into|plays “|on both sides/.test(x)) return clean ? "info" : "blocking";
        // An edge at speech level is cut mid-sound whatever the ear's words
        // say (w258: the transcript heard "million views" fine across a cut
        // that stopped the voice dead): blocking, as the cut gate holds it.
        if (/stops abruptly/.test(x)) return "blocking";
        if (/splits a breath|a click/.test(x)) return clean ? "info" : "listen";
        if (/louder|quieter|room tone steps/.test(x)) return db(x) >= ROOM_LISTEN_DB ? "listen" : "info";
        return "info";
      };
      j.ranked = (j.problems ?? []).map((x) => ({ problem: x, rank: rankOf(x) }));
      j.rank = j.ranked.some((x) => x.rank === "blocking") ? "blocking" : j.ranked.some((x) => x.rank === "listen") ? "listen" : j.ranked.length ? "info" : "clean";
      if (clean && j.ranked.some((x) => /cuts into/.test(x.problem))) j.settled = "the ear hears the join clean: the edge in the word is by design (a same-word or dip join) or the word's time runs long";
      return j;
    };
    // Text and shapes with depth, in a finish that looks like what it names.
    // Metal shows what surrounds it, so it comes with its surroundings: a dim
    // studio nobody sees and strip softboxes beside the camera, whose
    // reflections run across the faces as the piece turns. Faces are a little
    // rough, so a word shades smoothly instead of letter by letter.
    const FINISHES = {
      gold: [["#FBB858", 0.3], ["#FFDC94", 0.13], ["#CC8232", 0.3], ["#8A5A1C", 0.3]],
      roseGold: [["#EDB09A", 0.3], ["#FFDACB", 0.13], ["#B9715C", 0.24], ["#7C4638", 0.3]],
      silver: [["#DDE1E6", 0.3], ["#FFFFFF", 0.13], ["#9EA4AD", 0.24], ["#6B7078", 0.3]],
      steel: [["#8E959F", 0.32], ["#D5DAE0", 0.16], ["#565C66", 0.32], ["#3C4149", 0.35]],
      copper: [["#E08A5B", 0.3], ["#FFC09A", 0.13], ["#A0522F", 0.26], ["#6A3018", 0.32]],
    };
    const SURFACES = ["front", "bevel", "side", "back"];
    const tint = (hex, k) => `#${[1, 3, 5].map((i) => Math.min(255, Math.round(parseInt(hex.slice(i, i + 2), 16) * k)).toString(16).padStart(2, "0")).join("")}`;
    const extrude = async (layer, o) => {
      const known = ["finish", "color", "depth", "bevel", "bevelStyle", "lights"];
      const unknown = Object.keys(o).filter((k) => !known.includes(k));
      if (unknown.length) fail(`pm.scene3d.extrude: no option ${unknown.join(", ")}; options are ${known.join(", ")}.`);
      const finish = o.finish ?? "satin";
      if (finish !== "satin" && !FINISHES[finish]) fail(`pm.scene3d.extrude: finish is satin, ${Object.keys(FINISHES).join(", ")}; got ${JSON.stringify(finish)}.`);
      const d = await getLayers(layer);
      if (d.type !== "text" && d.type !== "shape") fail(`pm.scene3d.extrude takes a text or shape layer; "${d.name}" is a ${d.type} layer.`);
      const at = (path, dflt) => { const v = d.properties.find((q) => q.path === path)?.value; return typeof v === "number" ? v : dflt; };
      const plain = (v) => (isObj(v) && "v" in v ? v.v : v);
      const size = d.type === "text" ? Number(plain(d.content?.size)) || 100 : Math.min(at("c.w", 200), at("c.h", 200));
      const own = String(o.color ?? plain(d.content?.color) ?? "#E8E2CF").slice(0, 7);
      const looks = finish === "satin" || o.color !== undefined
        ? [[own, finish === "satin" ? 0.32 : 0.3], [tint(own, 1.25), finish === "satin" ? 0.16 : 0.12], [tint(own, 0.6), 0.4], [tint(own, 0.5), 0.45]]
        : FINISHES[finish];
      const edit3d = (args) => run("edit_3d", args);
      await edit3d({ operation: "set_extrusion", target: layer, patch: {
        enabled: true, depth: o.depth ?? Math.max(4, Math.round(size * 0.2)), bevelStyle: o.bevelStyle ?? "convex",
        bevelDepth: o.bevel ?? Math.min(40, Math.max(1, Math.round(size * 0.025))), quality: "high" } });
      for (const [i, surface] of SURFACES.entries()) {
        const [color, roughness] = looks[i];
        await edit3d({ operation: "set_surface_material_properties", target: layer, surface, patch: { color, roughness, metallic: finish !== "satin" ? 1 : surface === "bevel" ? 0.6 : 0 } });
      }
      const lit = async () => ((await run("get_3d_scene", {})).layers ?? []).some((l) => l.role === "light");
      const lights = [];
      if (o.lights !== false && (o.lights === true || !(await lit()))) {
        const comp = openComp();
        // The scene is six units tall, its origin the frame's centre.
        const u = 6 / comp.height;
        const x = (at("position.x", comp.width / 2) - comp.width / 2) * u, y = (comp.height / 2 - at("position.y", comp.height / 2)) * u;
        const add = async (args) => { lights.push(needId((await edit3d(args)).result?.id, "pm.scene3d.extrude")); };
        const strip = (name, turn, p) => add({ operation: "add_light", name, light: { type: "area", p: {
          x: x + 8 * Math.sin((turn * Math.PI) / 180), y, z: 8 * Math.cos((turn * Math.PI) / 180), targetX: x, targetY: y, targetZ: 0, color: "#FFFDF6", ...p } } });
        const sky = await edit3d({ operation: "set_world", world: { mode: "sky", preset: finish === "satin" ? "overcast" : "studio", p: { visible: false, sunIntensity: 0, ...(finish === "satin" ? { intensity: 0.8 } : { intensity: 0.45, rotation: 90 }) } } });
        await strip("Sweep", 12, { width: 0.6, height: 6, intensity: 6 });
        await strip("Wide sweep", -30, { width: 1.8, height: 6, intensity: 3.5 });
        await strip("Top light", 0, { y: y + 6, z: 3, width: 10, height: 2, intensity: 9 });
        await edit([sky.result?.id, ...lights].filter(Boolean).map((target) => ({ type: "set_layer", target, patch: { from: d.start, duration: d.duration } })));
      }
      return { layer, lights };
    };
    const variant = async (o) => {
      const from = o.from ?? compositions().find((c) => c.open)?.id ?? fail("No composition is open.");
      const srcComp = compositions().find((c) => c.id === from) ?? fail(`No composition "${from}".`);
      const copy = needId((await one({ type: "duplicate_composition", target: from })).id, "pm.compositions.variant");
      const W = o.width ?? srcComp.width, H = o.height ?? srcComp.height;
      const portrait = H > W;
      const narrower = W < srcComp.width;
      const safeMarginPx = Math.round(Math.min(W, H) * 0.06);
      // The variant's own name (set_composition's name is the project's).
      if (o.name) await one({ type: "rename_composition", target: copy, name: o.name });
      await pm.compositions.with(copy, async (vp) => {
        if (W !== srcComp.width || H !== srcComp.height) await vp.compositions.set({ width: W, height: H });
        const all = await vp.layers.list();
        const visual = all.filter((l) => l.type === "video" || l.type === "image");
        for (const l of visual) await vp.layers.reframe(l.id);
        const overlays = all.filter((l) => l.type === "text" || l.type === "captions" || l.type === "solid" || l.type === "shape");
        if (!overlays.length) return;
        const details = await vp.layers.get(overlays.map((l) => l.id));
        for (const d of details) {
          const at = (path) => d.properties.find((q) => q.path === path);
          if (d.type === "captions") {
            if (portrait || narrower) {
              const cur = d.content?.style ?? {};
              const stylePatch = {
                maxWidth: Math.min(typeof cur.maxWidth === "number" ? cur.maxWidth : 80, 82),
                safeMargin: Math.max(typeof cur.safeMargin === "number" ? cur.safeMargin : 8, 10),
                maxLines: Math.max(typeof cur.maxLines === "number" ? cur.maxLines : 2, 2),
              };
              if (cur.preset !== "pop" && narrower && typeof cur.size === "number") {
                stylePatch.size = Math.max(32, Math.min(72, Math.round(cur.size * (W / srcComp.width))));
              }
              await vp.captions.style(d.id, stylePatch);
            }
            continue;
          }
          const x = at("position.x"), y = at("position.y"), w = at("c.w");
          if (d.type === "solid" && typeof w?.value === "number" && w.value >= srcComp.width - 1) continue;
          const moves = [];
          let nextX = typeof x?.value === "number" ? x.value : null;
          if (x && nextX !== null && x.keyframes.length === 0 && Math.abs(nextX - srcComp.width / 2) < 40) {
            nextX = W / 2;
            moves.push({ type: "set_property", target: d.id, path: "position.x", value: nextX, mode: "static" });
          } else if (d.type === "solid" && nextX !== null && x.keyframes.length === 0 && nextX > W - safeMarginPx * 2) {
            nextX = safeMarginPx;
            moves.push({ type: "set_property", target: d.id, path: "position.x", value: nextX, mode: "static" });
          }
          // Clamp lower-third bars (and non-full-frame solids) so they never overflow the new frame width.
          if (d.type === "solid" && typeof w?.value === "number" && w.keyframes.length === 0) {
            const left = nextX ?? safeMarginPx;
            const maxBarW = Math.max(40, W - left - safeMarginPx);
            if (w.value > maxBarW) {
              moves.push({ type: "set_property", target: d.id, path: "c.w", value: Math.round(maxBarW), mode: "static" });
            }
          }
          // Keep left-anchored text inside the narrower frame.
          if (d.type === "text" && narrower && nextX !== null && Math.abs(nextX - W / 2) >= 40) {
            const maxTextW = Math.max(120, W - nextX - safeMarginPx);
            const bw = d.content?.boxWidth;
            if (typeof bw !== "number" || bw > maxTextW) {
              await vp.text.set(d.id, { boxWidth: Math.round(maxTextW) });
            }
          }
          if (y && typeof y.value === "number" && y.keyframes.length === 0 && H !== srcComp.height && y.value >= srcComp.height / 2) {
            moves.push({ type: "set_property", target: d.id, path: "position.y", value: Number((y.value + H - srcComp.height).toFixed(1)), mode: "static" });
          }
          if (moves.length) await vp.edit(moves);
        }
      });
      return copy;
    };

    // Audio effects (w264): a chain of audio.* effects on a clip, on a
    // nested composition's layer (its whole submix), or on the master bus
    // ("master": the open composition's own chain). Layer chains are the
    // same entries as picture effects, so their values key and evaluate
    // like any property (`<effect id>.<key>`); the master chain's values
    // are static.
    const MASTER = "master";
    const audioInfo = (id) => REG.audioEffects.find((e) => e.id === id);
    const audioType = (id) => {
      const full = typeof id === "string" && id && !id.includes(".") ? `audio.${id}` : id;
      return audioInfo(full) ? full : fail(`No audio effect ${JSON.stringify(id)}. Did you mean ${near(String(id), REG.audioEffects.map((e) => e.id)).map((v) => JSON.stringify(v)).join(", ")}? pm.audio.effects.list() lists them.`);
    };
    const audioHandle = (target, id, effect) => Object.freeze({ id, layer: target, effect });
    const audioHandleOf = (fx) =>
      isObj(fx) && typeof fx.id === "string" && typeof fx.layer === "string" && typeof fx.effect === "string" && fx.effect.startsWith("audio.")
        ? fx
        : fail("Pass an audio effect from pm.audio.effects.add or pm.audio.effects.on.");
    const masterChain = () => [...(call("get_project_state", { indexOnly: true }).composition.audioEffects ?? [])];
    const setMaster = async (chain) => void (await one({ type: "set_composition", patch: { audioFx: chain } }));
    const masterAt = (chain, id) => {
      const i = chain.findIndex((e) => e.id === id);
      return i >= 0 ? i : fail(`No audio effect "${id}" on the master bus. pm.audio.effects.on("master") lists them.`);
    };
    const audioLayer = (target) => call("get_project_state", { layerId: target, propertyLimit: 200, keyframeLimit: 50 }).layers[0] ?? fail(`No layer "${target}".`);
    const audioFxAdd = async (target, effect, params, o = {}) => {
      const type = audioType(effect);
      const info = audioInfo(type);
      const { values, inputs } = split(info, params);
      if (target === MASTER) {
        if (Object.keys(inputs).length) fail(`The master bus takes no sidechain; key ${type} on a clip or track instead.`);
        const chain = masterChain();
        let n = chain.length + 1;
        while (chain.some((e) => e.id === `master${n}`)) n++;
        const p = {};
        for (const q of info.params) if (q.type !== "layer") p[q.key] = { v: q.key in values ? values[q.key] : q.default, kf: [], expr: null };
        const at = o.index === undefined ? chain.length : Math.max(0, Math.min(chain.length, o.index));
        chain.splice(at, 0, { id: `master${n}`, type, version: 1, on: true, p });
        await setMaster(chain);
        return audioHandle(MASTER, `master${n}`, type);
      }
      const r = await one({ type: "add_effect", target, effect: type, parameters: values, ...(Object.keys(inputs).length ? { inputs } : {}) });
      const h = audioHandle(target, needId(r.effectId, "pm.audio.effects.add"), type);
      if (o.index !== undefined) await one({ type: "set_effect", target, effect: h.id, patch: { index: o.index } });
      return h;
    };
    const audioFxOn = (target) => {
      const label = (type) => audioInfo(type)?.label ?? type;
      if (target === MASTER) return masterChain().map((e) => ({ ...audioHandle(MASTER, e.id, e.type), label: label(e.type), enabled: e.on !== false }));
      return (audioLayer(target).audioEffects ?? []).map((e) => ({ ...audioHandle(target, e.id, e.type), label: label(e.type), enabled: e.enabled !== false }));
    };
    // An effect's values: at the playhead for a layer's (and its keys where
    // a value changes over time), static on the master bus.
    const audioFxGet = (fx) => {
      const { layer: target, id, effect } = audioHandleOf(fx);
      const info = audioInfo(effect);
      const out = { id, layer: target, effect, label: info?.label ?? effect, enabled: true, params: {}, keyed: {} };
      if (target === MASTER) {
        const e = masterChain()[masterAt(masterChain(), id)];
        out.enabled = e.on !== false;
        for (const [k, ch] of Object.entries(e.p ?? {})) out.params[k] = isObj(ch) ? ch.v : ch;
        delete out.keyed;
        return out;
      }
      const item = audioLayer(target);
      const e = (item.audioEffects ?? []).find((x) => x.id === id) ?? fail(`No audio effect "${id}" on ${target}. pm.audio.effects.on("${target}") lists them.`);
      out.enabled = e.enabled !== false;
      for (const p of item.properties ?? []) {
        if (!p.path.startsWith(`${id}.`) || p.path.endsWith(".$enabled")) continue;
        const k = p.path.slice(id.length + 1);
        out.params[k] = p.value;
        if (p.keyframes?.length) out.keyed[k] = p.keyframes.map((f) => ({ time: f.compositionTime ?? f.time, value: f.value }));
      }
      for (const [k, input] of Object.entries(e.inputs ?? {})) if (isObj(input) && input.layerId) out.params[k] = input.layerId;
      if (!Object.keys(out.keyed).length) delete out.keyed;
      return out;
    };
    const audioFxSet = async (fx, params, o = {}) => {
      const { layer: target, id, effect } = audioHandleOf(fx);
      const { values, inputs } = split(audioInfo(effect), params);
      if (target === MASTER) {
        if (o.time !== undefined) fail("The master bus's values are static; key a value on a clip or a track (pm.audio.effects.set(fx, params, { time })).");
        if (Object.keys(inputs).length) fail("The master bus takes no sidechain.");
        const chain = masterChain();
        const e = chain[masterAt(chain, id)];
        e.p = { ...(e.p ?? {}) };
        for (const [k, v] of Object.entries(values)) e.p[k] = { v, kf: [], expr: null };
        return setMaster(chain);
      }
      if (Object.keys(inputs).length) await one({ type: "set_effect", target, effect: id, patch: { inputs } });
      if (Object.keys(values).length) {
        await edit(Object.entries(values).map(([k, value]) => ({ type: "set_property", target, path: `${id}.${k}`, value, ...(o.time !== undefined ? { time: o.time, mode: "keyframe" } : { mode: "static" }) })));
      }
    };
    const audioFxPatch = async (fx, patch) => {
      const { layer: target, id } = audioHandleOf(fx);
      if (target !== MASTER) return void (await one({ type: "set_effect", target, effect: id, patch }));
      const chain = masterChain();
      const i = masterAt(chain, id);
      if (patch.enabled !== undefined) chain[i] = { ...chain[i], on: patch.enabled };
      if (patch.index !== undefined) {
        const [e] = chain.splice(i, 1);
        chain.splice(Math.max(0, Math.min(chain.length, patch.index)), 0, e);
      }
      await setMaster(chain);
    };
    const audioFxRemove = async (fx) => {
      const { layer: target, id } = audioHandleOf(fx);
      if (target !== MASTER) return void (await one({ type: "remove_effect", target, effect: id }));
      const chain = masterChain();
      chain.splice(masterAt(chain, id), 1);
      await setMaster(chain);
    };
    const audioTargets = (targets) => list(targets).map((t) => (typeof t === "string" ? t : fail("pm.audio: pass clip ids (or \"master\").")));
    // Voice enhance: the clip's speech isolated by the on-device model
    // (rendered once per clip and cached), blended in by amount.
    const enhance = async (clips, o = {}) => {
      const amount = o.amount ?? 70;
      if (typeof amount !== "number" || amount < 0 || amount > 100) fail(`pm.audio.enhance amount is 0–100 (percent of the enhanced voice); got ${JSON.stringify(o.amount)}.`);
      const out = [];
      for (const target of audioTargets(clips)) {
        if (target === MASTER) fail("pm.audio.enhance works per clip (each clip's voice is rendered on its own); pass clip ids.");
        const params = { amount, ...(o.dereverb !== undefined ? { dereverb: o.dereverb } : {}) };
        const have = audioFxOn(target).find((e) => e.effect === "audio.voice");
        if (have) {
          await audioFxSet(have, params);
          if (!have.enabled) await audioFxPatch(have, { enabled: true });
          out.push(audioHandle(target, have.id, have.effect));
        } else out.push(await audioFxAdd(target, "audio.voice", params, { index: 0 }));
      }
      return out;
    };
    // Built-in chains. Values follow common speech practice (high pass under
    // the voice, gentle presence, ~3:1 levelling, de-ess, -1 dB ceiling);
    // nothing is fitted to a particular recording.
    const AUDIO_PRESETS = [
      { id: "voice-cleanup", label: "Voice Clean-up", description: "Noise taken down, rumble cut, sibilance tamed, peaks held.",
        chain: [["audio.voice", { amount: 70 }], ["audio.eq", { hpOn: true, hpFreq: 80, hpSlope: 1 }], ["audio.expander", {}], ["audio.deesser", {}], ["audio.limiter", { ceiling: -1 }]] },
      { id: "podcast-voice", label: "Podcast Voice", description: "Close, even, present: clean-up, mud cut, presence lift, 3:1 levelling, de-ess, limiter.",
        chain: [["audio.voice", { amount: 60 }], ["audio.eq", { hpOn: true, hpFreq: 80, hpSlope: 1, b1On: true, b1Freq: 300, b1Gain: -2.5, b1Q: 1, b3On: true, b3Freq: 3500, b3Gain: 2, b3Q: 0.8, hsOn: true, hsFreq: 10000, hsGain: 1.5 }],
          ["audio.compressor", { threshold: -20, ratio: 3, attack: 10, release: 120, makeup: 4 }], ["audio.deesser", { frequency: 6000, threshold: -30, reduction: 6 }], ["audio.limiter", { ceiling: -1 }]] },
      { id: "interview", label: "Interview (two lavs)", description: "Each lav clip: both mic channels summed to mono (so one lav per side plays in both ears), clean-up, pops and rumble cut, levelled, gated between lines.",
        chain: [["audio.channel", { mode: 1 }], ["audio.voice", { amount: 50 }], ["audio.eq", { hpOn: true, hpFreq: 100, hpSlope: 1 }], ["audio.deplosive", {}], ["audio.compressor", { threshold: -22, ratio: 2.5, attack: 8, release: 150, makeup: 3 }], ["audio.expander", { threshold: -48 }], ["audio.limiter", { ceiling: -1 }]] },
      { id: "room-match", label: "Room Match", description: "A dry close mic sat in the room: rumble cut, a touch of low-mid body, a short room.",
        chain: [["audio.eq", { hpOn: true, hpFreq: 90, hsOn: true, hsFreq: 9000, hsGain: -2 }], ["audio.reverb", { size: 25, damping: 60, predelay: 6, mix: 10 }]] },
      { id: "music-bed", label: "Music Bed", description: "Music under speech: lows tidied, the voice's presence band carved out, gently levelled; with duckUnder it ducks under that voice.",
        chain: [["audio.eq", { hpOn: true, hpFreq: 35, b2On: true, b2Freq: 1000, b2Gain: -2, b2Q: 0.7, b3On: true, b3Freq: 3000, b3Gain: -3, b3Q: 0.9 }], ["audio.compressor", { threshold: -24, ratio: 2, attack: 20, release: 250 }]] },
    ];
    const savedAudioPresets = () => {
      const h = skillsCall({ op: "house", kind: "audio" });
      const pick = (s, scope) => Object.entries(isObj(s?.presets) ? s.presets : {}).map(([id, p]) => ({ id, label: p.label ?? id, description: p.description ?? "", scope, chain: p.chain ?? [] }));
      return [...pick(h.project, "project"), ...pick(h.user, "user")];
    };
    const audioPresets = {
      list: () => [...AUDIO_PRESETS.map((p) => ({ id: p.id, label: p.label, description: p.description, scope: "built-in", chain: p.chain.map(([effect, params]) => ({ effect, params })) })), ...savedAudioPresets()],
      apply: async (targets, preset, o = {}) => {
        const found = AUDIO_PRESETS.find((p) => p.id === preset) ?? savedAudioPresets().find((p) => p.id === preset);
        if (!found) fail(`No audio preset "${preset}". pm.audio.presets.list() lists them: ${[...AUDIO_PRESETS.map((p) => p.id), ...savedAudioPresets().map((p) => p.id)].join(", ")}.`);
        const steps = found.chain.map((s) => (Array.isArray(s) ? { effect: s[0], params: s[1] } : s));
        const out = [];
        for (const target of audioTargets(targets)) {
          if (o.replace !== false) for (const e of audioFxOn(target)) await audioFxRemove(e);
          const added = [];
          for (const s of steps) {
            const type = audioType(s.effect);
            if (target === MASTER && type === "audio.voice") continue; // voice is per clip
            const params = { ...(s.params ?? {}) };
            if (type === "audio.compressor" && o.duckUnder && target !== MASTER && found.id === "music-bed") Object.assign(params, { sidechain: o.duckUnder, threshold: -30, ratio: 4, attack: 5, release: 300 });
            const h = await audioFxAdd(target, type, params);
            if (s.enabled === false) await audioFxPatch(h, { enabled: false });
            added.push(h);
          }
          out.push(...added);
        }
        return out;
      },
      save: (id, from, o = {}) => {
        if (typeof id !== "string" || !/^[a-z0-9][a-z0-9-]{0,40}$/.test(id)) fail("pm.audio.presets.save(id, from): id is lowercase letters, digits and dashes.");
        if (AUDIO_PRESETS.some((p) => p.id === id)) fail(`"${id}" is a built-in preset; save under another id.`);
        const scope = o.scope ?? "user";
        if (scope !== "user" && scope !== "project") fail(`pm.audio.presets.save: scope is "user" or "project", not ${JSON.stringify(scope)}.`);
        const chain = typeof from === "string"
          ? audioFxOn(from).map((e) => { const g = audioFxGet(e); return { effect: g.effect, params: Object.fromEntries(Object.entries(g.params).filter(([k]) => audioInfo(g.effect)?.params.some((q) => q.key === k && q.type !== "layer"))), ...(g.enabled ? {} : { enabled: false }) }; })
          : Array.isArray(from) ? from.map((s) => { const type = audioType(s.effect); split(audioInfo(type), s.params); return { effect: type, params: { ...(s.params ?? {}) }, ...(s.enabled === false ? { enabled: false } : {}) }; })
          : fail("pm.audio.presets.save(id, from): from is a clip id, \"master\", or [{ effect, params }].");
        if (!chain.length) fail(`${from} has no audio effects to save.`);
        const h = skillsCall({ op: "house", kind: "audio" });
        const current = (scope === "project" ? h.project : h.user) ?? {};
        const presets = { ...(isObj(current.presets) ? current.presets : {}), [id]: { label: o.label ?? id, description: o.description ?? "", chain } };
        skillsCall({ op: "saveHouse", kind: "audio", scope, style: { presets } });
        return { id, scope, chain };
      },
      remove: (id, o = {}) => {
        const scope = o.scope ?? "user";
        const h = skillsCall({ op: "house", kind: "audio" });
        const current = (scope === "project" ? h.project : h.user) ?? {};
        if (!isObj(current.presets) || !(id in current.presets)) fail(`No saved ${scope} audio preset "${id}".`);
        const presets = { ...current.presets };
        delete presets[id];
        skillsCall({ op: "saveHouse", kind: "audio", scope, style: Object.keys(presets).length ? { presets } : null });
      },
    };

    // Recipes are inert, versioned JSON. The kernel resolves all supports, checks
    // geometry and returns meshes before a single layer is touched.
    const model = {
      box: (width, height, depth) => ({ kind: "box", size: [width, height, depth] }),
      cylinder: (radius, height, segments) => ({ kind: "cylinder", radius, height, segments }),
      sphere: (radius, segments) => ({ kind: "sphere", radius, segments }),
      revolve: (profile, segments) => ({ kind: "revolve", profile, segments }),
      sweep: (profile, path) => ({ kind: "sweep", profile, path }),
      loft: (sections) => ({ kind: "loft", sections }),
      tube: (path, radius, segments) => ({ kind: "tube", path, radius, segments }),
    };
    // Document round-trips may reorder keys. Ignore key order and optional
    // undefined fields when deciding whether the baked source needs a write.
    const recipeKey = (value) => JSON.stringify(value, (_, v) =>
      v && typeof v === "object" && !Array.isArray(v)
        ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, v[k]])) : v);
    const recipeOf = ({ id, solid, at, on, floor }) => ({ id, solid, at, on, floor });
    const authored = (layers) => layers.flatMap((layer) => {
      const data = layer.content?.object?.modeling;
      return data?.version === 1 ? [recipeOf({ ...data, id: layer.id })] : [];
    });
    const evaluateModels = (parts, options, bake, preview) => {
      const { pairs, section, features, strict } = options ?? {};
      const args = { parts: parts.map(recipeOf), pairs, section, features, strict, bake, preview };
      return JSON.parse(raw("script.model", JSON.stringify(args)));
    };
    const readModels = () => run("get_3d_scene", { recipes: true });
    const scene = {
      measure: (time) => run("get_3d_scene", { measure: true, time }),
      pick: async (x, y) => (await run("get_3d_scene", { pick: [x, y] })).pick,
      parts: async () => authored((await readModels()).layers),
      inspect: async (parts, options) =>
        evaluateModels(parts ?? await scene.parts(), options, false).report,
      preview: async (parts, view = "quad") => {
        const r = evaluateModels(parts ?? await scene.parts(), {}, false, view);
        return framesOf(r, () => ({ label: "Model " + view, time: null }))[0];
      },
      build: async (parts, options) => {
        const { layers, channels } = await readModels();
        const existing = new Map(layers.map((l) => [l.id, l]));
        const recipes = new Map(authored(layers).map((p) => [p.id, p]));
        const edits = new Map();
        for (const p of parts) {
          if (edits.has(p.id)) fail("Duplicate part " + p.id);
          if (existing.has(p.id) && !recipes.has(p.id)) fail("Layer is not a procedural model: " + p.id);
          edits.set(p.id, p);
          recipes.set(p.id, recipeOf(p));
        }
        // Include dependants and their supports regardless of input order.
        // Unrelated assemblies are left alone, including any hand edits.
        const affected = new Set(edits.keys());
        for (const id of affected) {
          for (const part of recipes.values()) if (part.on === id) affected.add(part.id);
        }
        const selected = new Set(affected);
        for (const id of selected) {
          const parent = recipes.get(id)?.on;
          if (parent) selected.add(parent);
        }
        const batch = [...selected].map((id) => recipes.get(id) ?? fail("Missing support: " + id));
        const { report, sources } = evaluateModels(batch, options, true);
        const writes = [];
        const changed = [];
        for (const [i, { id, position: [x, y, z] }] of report.parts.entries()) {
          const layer = existing.get(id);
          const edit = edits.get(id);
          const { solid, at, on, floor } = recipes.get(id);
          const modeling = { version: 1, solid, at, on, floor };
          const p = { x, y, z };
          const source = sources[i];
          const name = edit?.name;
          if (layer) {
            const props = channels.filter((c) => c.layerId === id);
            const value = (path, fallback) => props.find((c) => c.path === path)?.value ?? fallback;
            if (layer.parent || props.some((c) => c.animated)
                || ["x","y","z"].some((a) => value("scale." + a, 100) !== 100 || value("orientation." + a, 0) !== 0 || value("anchor." + a, 0) !== 0)
                || ["rotation","rotation.x","rotation.y"].some((a) => value(a, 0) !== 0)) {
              fail("Build before parenting, rotating, scaling or animating " + id);
            }
            const moved = ["x","y","z"].some((a) => Math.abs(value("position." + a, 0) - p[a]) > 1e-7);
            if (!affected.has(id)) {
              if (moved) fail("Support " + id + " moved outside its recipe. Include its updated position in this build.");
              continue;
            }
            const patch = {};
            if (edit && recipeKey(layer.content.object.modeling) !== recipeKey(modeling)) {
              patch.source = source;
              patch.modeling = modeling;
            }
            if (moved) patch.p = p;
            if (name && name !== layer.name) patch.name = name;
            if (Object.keys(patch).length) writes.push({ operation: "update_object", target: id, patch });
            else if (!edit?.material) continue;
          } else {
            writes.push({ operation: "add_object", id, name: name ?? id, object: { source, modeling, p } });
          }
          if (edit?.material) writes.push({ operation: "apply_material", target: id, preset: edit.material.preset, p: edit.material.p });
          changed.push(id);
        }
        if (writes.length) await pm.change("Build 3D assembly", async () => {
          for (const command of writes) await pm.scene3d.edit(command);
        });
        return { ...report, changed };
      },
      studio: async (target) => pm.scene3d.edit({ operation: "auto_studio", target }),
    };

    // One call for a model written as code: check it, add or change its
    // layer, and give a new scene a camera and light so it can be seen.
    // Sky [height of the sun in degrees, haze, overcast, sun strength] and exposure.
    const SKIES = { noon: [38, 2, 0, 1, 0.45], sunset: [1.6, 2, 0, 0.6, 2.2], overcast: [45, 4, 1, 0.1, 1.5], dusk: [-2, 2, 0, 0, 12] };
    const LIGHTS = ["studio", "dark", "night", ...Object.keys(SKIES)];
    const r2 = (v) => Math.round(v * 100) / 100;
    const written = () => run("get_3d_scene", { written: true });
    const findWritten = (layers, name) => layers.find((l) => l.id === name) ?? layers.find((l) => l.name === name && l.code) ?? layers.find((l) => l.name === name && l.shape) ?? null;
    const read3d = async (name) => {
      const l = findWritten((await written()).layers, name);
      return l?.code ?? fail(`${name} is not a model made with pm.make3d.`);
    };
    const eyeFrom = ([az, el], to, distance) => {
      const [a, e] = [az, el].map((d) => d * Math.PI / 180);
      return [to[0] + Math.sin(a) * Math.cos(e) * distance, to[1] + Math.sin(e) * distance, to[2] + Math.cos(a) * Math.cos(e) * distance];
    };
    const cameraPatch = (cam, box, aspect, field) => {
      const size = box.max.map((v, i) => v - box.min[i]);
      const mid = box.max.map((v, i) => (v + box.min[i]) / 2);
      const place = (c, wide) => {
        const fov = wide ?? c.fov ?? 35;
        if (Array.isArray(c)) {
          // The whole model fits. On a sea or a meadow there is room around it.
          const down = Math.tan(fov * Math.PI / 360) * 0.9;
          const to = eyeFrom(c, [0, 0, 0], -1);
          const right = [Math.cos(c[0] * Math.PI / 180), 0, -Math.sin(c[0] * Math.PI / 180)];
          const up = [right[1] * to[2] - right[2] * to[1], right[2] * to[0] - right[0] * to[2], right[0] * to[1] - right[1] * to[0]];
          const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
          const corners = [0, 1, 2, 3, 4, 5, 6, 7].map((k) => size.map((v, i) => (k >> i & 1 ? v : -v) / 2)).map((p) => [dot(p, right), dot(p, up), dot(p, to)]);
          // Near corners look larger, so the middle of the picture is found
          // along with the distance.
          let [x, y, far] = [0, 0, 0];
          for (let n = 0; n < 6; n++) {
            far = Math.max(...corners.map(([a, b, z]) => Math.max(Math.abs(a - x) / (down * aspect), Math.abs(b - y) / down) - z));
            const middle = (axis) => { const seen = corners.map((q) => q[axis] / (far + q[2])); return (Math.max(...seen) + Math.min(...seen)) / 2 * far; };
            [x, y] = [middle(0), middle(1)];
          }
          const distance = (field ? Math.min(0.45 * field, 2.2 * far) : far) * (c[2] ?? 1);
          const at = mid.map((v, i) => v + right[i] * x + up[i] * y);
          return { from: eyeFrom(c, at, Math.max(distance, 0.05)), to: at, fov };
        }
        const to = c.to ?? mid;
        return { from: c.from ?? eyeFrom([25, 14], to, 3 * Math.hypot(...size)), to, fov };
      };
      const moves = Array.isArray(cam) && typeof cam[0] === "object";
      const placed = (moves ? cam : [cam]).map((c) => {
        const view = place(moves && c.angle ? c.angle : c, moves ? c.fov : undefined);
        const [x, y, z] = view.from.map((v, i) => v - view.to[i]);
        const r = Math.hypot(x, y, z);
        const angle = (moves && c.angle) || (Array.isArray(c) ? c : [Math.atan2(x, z) * 180 / Math.PI, Math.asin(y / (r || 1)) * 180 / Math.PI]);
        return { t: moves ? c.t ?? 0 : 0, ease: c.ease ?? "easeInOut", ...view, r, angle, turned: Boolean(moves && c.angle) };
      });
      // Around one point the camera swings, where a straight path would cut
      // the corner.
      const shots = placed.flatMap((c, i) => {
        const next = placed[i + 1];
        if (!next) return [c];
        let around = next.angle[0] - c.angle[0];
        if (!c.turned || !next.turned) around = ((around + 540) % 360 + 360) % 360 - 180;
        const up = next.angle[1] - c.angle[1];
        const steps = Math.min(Math.ceil(Math.hypot(around, up) / 6), 120);
        if (steps < 3 || !(c.turned && next.turned) && Math.hypot(...c.to.map((v, k) => v - next.to[k])) > 0.02 * c.r) return [c];
        const mix = (a, b, k) => a + (b - a) * k;
        return Array.from({ length: steps }, (_, n) => {
          const [at, k] = [n / steps, c.ease === "linear" ? n / steps : (n / steps) ** 2 * (3 - 2 * n / steps)];
          const to = c.to.map((v, j) => mix(v, next.to[j], k));
          return { t: mix(c.t, next.t, at), ease: "linear", to, fov: mix(c.fov, next.fov, k), from: eyeFrom([c.angle[0] + around * k, c.angle[1] + up * k], to, mix(c.r, next.r, k)) };
        });
      });
      const p = {};
      const put = (key, get) => {
        const values = shots.map(get);
        p[key] = shots.length > 1 && values.some((v) => v !== values[0])
          ? { v: values[0], kf: shots.map((s, i) => ({ t: s.t, v: values[i], ease: s.ease === "linear" ? "linear" : "ease-in-out" })), expr: null }
          : values[0];
      };
      ["x", "y", "z"].forEach((k, i) => put(k, (s) => s.from[i]));
      ["targetX", "targetY", "targetZ"].forEach((k, i) => put(k, (s) => s.to[i]));
      put("fov", (s) => s.fov);
      return { autoOrient: "target", p };
    };
    const make3d = async (name, code, o = {}) => {
      if (typeof name !== "string" || !name.trim()) fail("pm.make3d(name, code): the name comes first.");
      const now = await written();
      const old = findWritten(now.layers, name);
      if (Array.isArray(code)) {
        if (!old?.code) fail(`${name} has no code to change; give all of it.`);
        let next = old.code;
        for (const [from, to] of code.length && !Array.isArray(code[0]) ? [code] : code) {
          if (next.split(from).length !== 2) fail(`${JSON.stringify(from)} is in the code ${next.split(from).length - 1} times; give text that is there once. The code is now:\n${old.code}`);
          next = next.replace(from, () => to);
        }
        code = next;
      }
      if (code === undefined || code === null) code = old?.code ?? fail("pm.make3d(name, code): the code is missing.");
      const start = o.start ?? old?.from ?? 0;
      const duration = o.duration ?? old?.dur ?? Math.max(now.dur - start, 0.1);
      const models = now.layers.filter((l) => l.role === "object" && !l.world);
      const at = JSON.parse(raw("script.code3d", JSON.stringify({ code, duration, times: [0, 0.37, 0.8].map((k) => k * duration), layers: models.flatMap((l) => [l.id, l.name]) })));
      const slug = name.toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^[^a-z]+|_$/g, "").slice(0, 40) || "model";
      let id = old?.id ?? slug;
      for (let k = 2; !old && strips().some((l) => l.id === id); k++) id = `${slug}_${k}`;
      const place = Object.fromEntries((o.at ?? []).map((v, i) => [["x", "y", "z"][i], v]));
      await pm.change(old ? `Edit ${name}` : `Make ${name}`, async () => {
        await run("edit_3d", old
          ? { operation: "update_object", target: id, patch: { source: { code }, ...(old.imported ? { useSourceMaterials: false } : {}), ...(o.at ? { p: place } : {}) } }
          : { operation: "add_object", id, name, object: { source: { code }, material: { p: { color: "#D2D2D6", roughness: 0.5 } }, p: place } });
        if (o.start !== undefined || o.duration !== undefined || !old) await pm.layers.set(id, { start, duration });
        const box = at.min ? { min: at.min.map((v, i) => v + (o.at?.[i] ?? 0)), max: at.max.map((v, i) => v + (o.at?.[i] ?? 0)) } : { min: [-1, -1, -1], max: [1, 1, 1] };
        const camera = now.layers.find((l) => l.role === "camera" && l.on !== false);
        if (o.cam || !camera) {
          const patch = cameraPatch(o.cam ?? [25, 14], box, now.w / now.h, at.field);
          await run("edit_3d", camera ? { operation: "set_camera", target: camera.id, patch } : { operation: "add_camera", name: "Camera", camera: { camera: patch, environment: {} } });
        }
        const lit = now.layers.some((l) => l.role === "light" || l.world);
        const light = o.light ?? (lit || at.sky ? null : "studio");
        // A painted sky is the backdrop and the light.
        if (at.sky && !light) await run("edit_3d", { operation: "set_environment", patch: { shadowCatcher: false, background: o.bg ?? null, ...(lit ? {} : { p: { ambient: 0, exposure: 1 } }) } });
        else if (light) {
          if (!LIGHTS.includes(light)) fail(`light is ${LIGHTS.join(", ")}.`);
          const [sky, night] = [SKIES[light], light === "night"];
          for (const l of now.layers) if (l.studio || (l.world && night)) await run("edit_3d", { operation: "remove", target: l.id });
          await run("edit_3d", { operation: "set_environment", patch: { shadowCatcher: false, background: o.bg ?? ({ studio: "#E9E9EC", dark: "#050507", night: "#070B18" }[at.sky ? "" : light] ?? null),
            p: { ambient: night ? 0.3 : 0, ambientColor: night ? "#6D86D6" : "#FFFFFF", exposure: at.sky ? 1 : sky?.[4] ?? 1 } } });
          if (sky && at.sky) return;
          if (sky) await run("edit_3d", { operation: "set_world", world: { mode: "sky", p: { elevation: sky[0], haze: sky[1], overcast: sky[2], sunIntensity: sky[3], groundColor: light === "noon" ? "#8FA9BE" : "#7C7C7C" } } });
          else {
            // Soft boxes that stay out of the picture, turned with the camera.
            if (!night && !at.sky) await run("edit_3d", { operation: "set_world", world: { mode: "sky", preset: "studio", p: { visible: false, intensity: light === "dark" ? 0.14 : 1, rotation: Array.isArray(o.cam) && typeof o.cam[0] === "number" ? o.cam[0] : 25 } } });
            const c = box.max.map((v, i) => (v + box.min[i]) / 2);
            const r = Math.max(Math.hypot(...box.max.map((v, i) => v - box.min[i])) / 2, 0.1);
            for (const [slot, title, angle, power, w, h] of night ? [["key", "Moon", [-50, 42], 9, 2.4, 2.4], ["rim", "Rim light", [150, 30], 5, 1.8, 0.8]] : [["key", "Key light", [-40, 48], 6, 2.6, 1.7], ["fill", "Fill light", [62, 18], 1.8, 3.4, 2.2], ["rim", "Rim light", [152, 28], 7, 1.8, 0.5]]) {
              const [x, y, z] = eyeFrom(angle, c, r * 3.4);
              await run("edit_3d", { operation: "add_light", name: title, light: { type: "area", studioSlot: slot, p: { x, y, z, targetX: c[0], targetY: c[1], targetZ: c[2], width: r * w, height: r * h, intensity: light === "dark" ? power * 0.25 : power, ...(night ? { color: "#A9C1FF" } : {}) } } });
            }
          }
        } else if (o.bg) await run("edit_3d", { operation: "set_environment", patch: { background: o.bg } });
      });
      return {
        id, ...(at.min ? { box: [at.min.map(r2), at.max.map(r2)] } : {}), triangles: at.triangles, ms: at.ms,
        ...(at.sliders?.length ? { sliders: at.sliders.map((s) => `code.${s}`) } : {}),
        ...(at.notes?.length ? { notes: at.notes } : {}),
        ...(!at.min ? { warning: "Nothing is drawn." } : {}),
      };
    };

    const pm = {
      make3d,
      read3d,
      show: (...given) => {
        // Never throws (w242): what cannot be shown is a warning.
        const frames = given.flat();
        const ids = frames.map((f) => frameIds.get(f) ?? "");
        if (!ids.length) return { shown: 0 };
        let r;
        try { r = JSON.parse(raw("script.show", JSON.stringify({ ids, labels: frames.map((f) => String(f?.label ?? "")) }))); } catch (e) { r = { warning: `pm.show: ${String(e?.message ?? e).replace(/^.*?Error: /, "")}` }; }
        if (r?.warning) console.warn(r.warning);
        return r;
      },
      watch: async (of, options) => {
        const o = options ?? {};
        if (!isObj(o)) fail(`pm.watch(of, options): options is an object, got ${shape(o)}.`);
        const known = ["start", "end", "fps", "width", "sound"];
        const unknown = Object.keys(o).filter((k) => !known.includes(k));
        if (unknown.length) fail(`pm.watch(of, options): no option ${unknown.map((k) => JSON.stringify(k)).join(", ")}; options are ${known.join(", ")}.`);
        const target = of === "composition" ? { target: "composition" } : source(of);
        return JSON.parse(raw("script.watch", JSON.stringify({ ...target, ...o, ...(compId !== null ? { compositionId: compId } : {}) })));
      },
      review: (o) => review(o ?? {}),
      // Where agents look for it first (w242): the same as pm.layers.isClip.
      isClip: (l) => isObj(l) && typeof l.asset === "string" && (l.type === "video" || l.type === "audio") && typeof l.sourceIn === "number",
      progress: (message, done, total) => progress(message, done, total),
      change: async (label, whyOrFn, maybeFn) => {
        const fn = typeof whyOrFn === "function" ? whyOrFn : maybeFn;
        if (typeof fn !== "function") fail("pm.change(label, [why], fn): supply a function.");
        control("change.begin", { label, ...(typeof whyOrFn === "string" ? { why: whyOrFn } : {}) });
        try {
          const res = await fn();
          control("change.commit", { label });
          return res;
        } catch (err) {
          control("change.rollback", { label });
          throw err;
        }
      },
      context: async () => control("context.get", {}),
      help: (topic) => {
        const t = typeof topic === "string" ? topic.trim() : "";
        try {
          return control("script.help", { topic: t || "overview" }).text;
        } catch (err) {
          return err instanceof Error ? err.message : String(err);
        }
      },
      state: new Proxy(stateApi, {
        get: (api, key) => typeof key !== "string" || key in api ? api[key] : api.get(key),
        set: (api, key, value) => (key in api ? fail(`pm.state.${key} is a function: keep the value under another name.`) : api.set(key, value), true),
        deleteProperty: (api, key) => (api.remove(key), true),
        has: (api, key) => key in api || api.keys().includes(key),
      }),
      result: resultApi,
      skills: skillsApi,
      ids: {
        // Layer ids are the project's: a layer of another composition is a
        // real id (compositions.with works in it). This handle's
        // composition is read first, the others only for an id not in it.
        layer: (id) => {
          if (strips().some((s) => s.id === id)) return id;
          const all = compositions();
          const here = compId ?? all.find((c) => c.open)?.id;
          if (all.some((c) => c.id !== here && strips(c.id).some((s) => s.id === id))) return id;
          return fail(`No layer "${id}" in any composition. pm.layers.list() lists a composition's layers (pm.compositions.with(id, …) for another one).`);
        },
        composition: (id) => (compositions().some((c) => c.id === id) ? id : fail(`No composition "${id}". pm.compositions.list() lists them.`)),
        media: (id) => (media().some((m) => m.id === id) ? id : fail(`No media asset "${id}". pm.media.list() lists them.`)),
        // A cut of this composition, or of another one (w234: scripts cast
        // ids read from an earlier result).
        cut: (id) => {
          const has = (comp) => (call("get_timeline", { limit: 1, cuts: true, ...(comp ? { compositionId: comp } : {}) }).cuts ?? []).some((c) => isCut(c, id));
          if (typeof id === "string" && id && (has(null) || compositions().some((c) => c.id !== currentCompId() && has(c.id)))) return id;
          return fail(`No cut "${id}" in effect in any composition. pm.cuts.list() lists a composition's cuts (a restored cut leaves the list).`);
        },
      },
      project: {
        state: async () => {
          const s = call("get_project_state", { layerLimit: 1, propertyLimit: 1, keyframeLimit: 0, cueLimit: 0 });
          const c = s.composition;
          const comps = s.compositions ?? [];
          const own = (compId !== null ? comps.find((x) => x.id === compId) : comps.find((x) => x.open)) ?? comps[0];
          return {
            revision: c.revision, projectId: s.projectId ?? c.id, playhead: c.playhead, selection: s.selection?.layers ?? [], layerCount: s.layerCount,
            compositionChanged: s.compositionChanged?.message ?? null,
            composition: { id: own?.id ?? c.id, name: own?.name ?? c.name, width: c.width, height: c.height, fps: c.fps, duration: c.duration, background: fillText(c.background), workArea: c.workArea ?? null },
            comments: { open: s.comments?.open ?? 0, resolved: s.comments?.resolved ?? 0 },
          };
        },
        outline: async (filter) => {
          const st = await pm.project.state();
          const c = st.composition;
          const all = strips();
          const shown = all.map((x) => layer(x)).filter((l) => matches(l, filter));
          const detail = new Map();
          for (let i = 0; i < Math.min(shown.length, OUTLINE_DETAIL); i += 200) {
            const ids = shown.slice(i, Math.min(i + 200, OUTLINE_DETAIL)).map((l) => l.id);
            const r = call("get_project_state", { layerIds: ids, layerLimit: ids.length, propertyOffset: 0, propertyLimit: 200, keyframeLimit: 200 });
            for (const item of r.layers ?? []) detail.set(item.id, item);
          }
          const names = new Map(media().map((m) => [m.id, m.name]));
          const others = compositions().filter((x) => x.id !== c.id);
          const head = `"${c.name}" ${c.width}×${c.height} ${num3(c.fps)} fps, ${num3(c.duration)} s, background ${c.background || "none"}; playhead ${num3(st.playhead)}; selected ${st.selection.length ? st.selection.join(", ") : "none"}`
            + (others.length ? `; other compositions: ${others.slice(0, 12).map((x) => `${x.id} "${x.name}"`).join(", ")}${others.length > 12 ? ` and ${others.length - 12} more` : ""}` : "")
            + (st.comments.open ? `; ${st.comments.open} open comments` : "");
          const lines = [head, `${shown.length === all.length ? `${all.length} layers` : `${shown.length} of ${all.length} layers`}, topmost first (id "name" type start–end s | content | what differs from the defaults):`];
          for (const l of shown) lines.push(outlineLine(l, detail.get(l.id), names));
          if (shown.length > detail.size) lines.push(`Layers past the first ${OUTLINE_DETAIL} are listed without their content: narrow it with a filter, e.g. pm.project.outline({ at: ${num3(st.playhead)} }).`);
          return lines.join("\n");
        },
        check: async () => {
          const r = call("check_project", {});
          return { ok: r.ok, issues: (r.issues ?? []).map((i) => ({ kind: i.kind ?? i.code ?? "", message: i.message ?? "", ...(i.layerId ? { layerId: i.layerId } : {}), ...(i.ranges ? { ranges: i.ranges } : {}) })) };
        },
        // Settings ▸ Project in one place: the project's name and the open
        // composition's size, rate, duration, background, colour depth…
        // (document edits: each set is one Undo step).
        settings: {
          get: async () => {
            const st = await pm.project.state();
            const { projectName } = call("get_project_state", { layerLimit: 1, propertyLimit: 1, keyframeLimit: 0, cueLimit: 0 });
            return { projectId: st.projectId, name: projectName ?? null, composition: st.composition };
          },
          set: async (patch) => {
            const p = patch ?? {};
            const valid = ["name", "width", "height", "fps", "duration", "background", "workArea", "colorDepth", "audioGain", "audioLimit", "shutter"];
            const bad = Object.keys(p).filter((k) => !valid.includes(k));
            if (bad.length) fail(`pm.project.settings.set: unknown field ${bad.join(", ")}. Valid fields: ${valid.join(", ")}.`);
            const { name, ...comp } = p;
            // set_composition's name is the project's title.
            if (name !== undefined) await one({ type: "set_composition", patch: { name: String(name) } });
            if (Object.keys(comp).length) await one({ type: "set_composition", patch: comp });
            return pm.project.settings.get();
          },
        },
      },
      compositions: {
        list: async () => compositions(),
        add: async (options) => needId((await one({ type: "add_composition", ...(options ?? {}) })).id ?? options?.id, "pm.compositions.add"),
        duplicate: async (id, newId) => needId((await one({ type: "duplicate_composition", target: id, ...(newId ? { id: newId } : {}) })).id ?? newId, "pm.compositions.duplicate"),
        set: async (patch) => {
          // The name is this composition's (set_composition's is the project's).
          const { name, ...rest } = patch ?? {};
          if (name !== undefined) await one({ type: "rename_composition", target: currentCompId(), name: String(name) });
          if (Object.keys(rest).length) await one({ type: "set_composition", patch: rest });
        },
        with: async (id, fn) => {
          const checked = pm.ids.composition(id);
          return await fn(makePm(checked));
        },
        variant: async (o) => variant(o),
        open: async (id) => void (await one({ type: "open_composition", target: pm.ids.composition(id) })),
        remove: async (id) => {
          const target = pm.ids.composition(id);
          if (compositions().length <= 1) fail("The last composition can't be deleted.");
          await one({ type: "delete_composition", target });
        },
      },
      // The common request in one call: each range of `asset` becomes its own
      // vertical composition, filled, tightened, captioned and levelled,
      // with what was cut reported (w221). Built on the calls below.
      // Alternating punch-ins laid again over a composition's pieces (w230:
      // after re-cutting by hand, agents redid them piece by piece): every
      // run of pieces of one media that butt with no shot change between
      // alternates wide and punched in, from the widest framing among them.
      reframe: {
        [SYNC_FILLS]: async () => syncFills(currentCompId()),
        clips: async (clips, o = {}) => {
          if (o.composition !== undefined && pm.ids.composition(o.composition) !== currentCompId()) return await pm.compositions.with(o.composition, (p) => p.reframe.clips(clips, { ...o, composition: undefined }));
          return await reframeClips(clips === undefined || clips === null ? undefined : [...clips], o);
        },
        read: async (asset, range = {}) => {
          const m = media().find((x) => x.id === asset) ?? fail(`pm.reframe.read: no media asset "${asset}". pm.media.list() lists them.`);
          const a = Math.max(0, range.start ?? 0), b = Math.min(m.duration ?? range.end ?? 0, range.end ?? m.duration ?? 0);
          if (!(b > a)) fail(`pm.reframe.read: give a range with start < end (source seconds); the media is ${m.duration ?? "?"} s.`);
          const fps = call("probe_media", { assetId: asset }).video?.[0]?.fps ?? 25;
          const cuts = await shotsIn(asset, a, b, fps);
          const graphics = await mediaGraphics(asset);
          const bounds = [a, ...cuts, b];
          const shots = [];
          for (let i = 0; i + 1 < bounds.length; i++) {
            const read = await pictureRead(asset, bounds[i], bounds[i + 1], bounds[i + 1] - bounds[i] > 4 ? 8 : bounds[i + 1] - bounds[i] > 1.5 ? 6 : 3);
            const track = subjectTrack(read.frames);
            const faces = read.frames.flatMap((f) => f.faces);
            const r3 = (x) => Number(x.toFixed(3));
            const changes = await textBoundaries(asset, bounds[i], bounds[i + 1]);
            shots.push({ start: r3(bounds[i]), end: r3(bounds[i + 1]), ...(changes.length ? { textChanges: changes } : {}), faces: read.frames.map((f) => ({ t: r3(f.t), faces: f.faces })), subject: track.map((x) => ({ t: r3(x.t), face: x.r })),
              text: textPlaces(read.frames, faces).map((p) => ({ box: p.box.map(r3), share: Number(p.share.toFixed(2)) })), graphics: read.graphics });
          }
          flushReframe();
          return { asset, range: [a, b], cuts, graphics, shots };
        },
      },
      punchIn: {
        realternate: async (comp, o = {}) => {
          if (comp !== undefined && comp !== null && pm.ids.composition(comp) !== currentCompId()) return await pm.compositions.with(comp, (p) => p.punchIn.realternate(undefined, o));
          const pi = { scale: 110, focus: [0.5, 0.4], ...o };
          if (!(pi.scale > 100 && pi.scale <= 130)) fail(`pm.punchIn.realternate: scale is a percentage, 101–130 (about 110 is usual); got ${pi.scale}.`);
          const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
          const c = openComp() ?? fail("No composition is open.");
          const k = pi.scale / 100;
          let [fx, fy] = [pi.focus[0] * c.width, pi.focus[1] * c.height];
          // A baked-in inset stays whole (w242), as in tighten.
          let insets = [];
          try { insets = (await insetsOver(strips().filter((x) => x.type === "video" && x.assetId).map((x) => x.id), { whole: true })).insets ?? []; } catch { insets = []; }
          const safe = insetSafeFocus(fx, fy, k, insets, c.width, c.height);
          if (safe === null) return { punchedIn: [], wide: [], insetKept: `A ${pi.scale}% punch-in would crop the inset in the footage: no punch-ins were laid.` };
          [fx, fy] = safe;
          const shots = o.shots ?? [];
          const vids = strips().filter((x) => x.type === "video" && x.assetId && typeof x.sourceIn === "number").sort((a, b) => a.from - b.from);
          // Framed per shot (pm.reframe.clips, w252): the punch-ins go on each
          // piece's own shot framing, not one wide framing for the media.
          {
            const st = reframeState(), here = currentCompId();
            const planned = vids.filter((x) => st.plans.some((q) => q.comp === here && q.id === x.id));
            if (planned.length && planned.length * 2 >= vids.length) {
              const levels = new Map();
              const punched = [], wide = [];
              for (const asset of new Set(vids.map((x) => x.assetId))) {
                const mine = vids.filter((x) => x.assetId === asset);
                let level = 0;
                for (let i = 0; i < mine.length; i++) {
                  const [a, b] = [mine[i - 1], mine[i]];
                  const butts = a && Math.abs(b.from - a.end) < 1.5 / fps;
                  const shot = a && (shots.some((t) => t > a.sourceOut - 1 / fps && t < b.sourceIn + 1 / fps)
                    || JSON.stringify(st.plans.find((q) => q.comp === here && q.id === a.id)?.shot) !== JSON.stringify(st.plans.find((q) => q.comp === here && q.id === b.id)?.shot));
                  level = butts && !shot ? 1 - level : 0;
                  levels.set(b.id, level ? k : 1);
                  (level ? punched : wide).push(b.id);
                }
              }
              const r = await reframeClips(vids.map((x) => x.id), { levels });
              const made = new Set(r.pieces.filter((x) => x.punchIn).map((x) => x.id));
              return { punchedIn: punched.filter((id) => made.has(id)), wide: [...wide, ...punched.filter((id) => !made.has(id))], framing: r.summary };
            }
          }
          const details = new Map((await getLayers(vids.map((x) => x.id))).map((d) => [d.id, d]));
          const tf = (d) => TRANSFORM.map((path) => d.properties.find((x) => x.path === path));
          const plain = (d) => tf(d).every((x) => x && typeof x.value === "number" && !x.keyframes.length && !x.expression);
          const commands = [], punched = [], wide = [], skipped = [];
          for (const asset of new Set(vids.map((x) => x.assetId))) {
            const mine = vids.filter((x) => x.assetId === asset);
            const usable = mine.filter((x) => plain(details.get(x.id)));
            if (!usable.length) continue;
            // The wide framing: the smallest scale among this media's pieces.
            const base = tf(details.get(usable.reduce((m, x) => (tf(details.get(x.id))[0].value < tf(details.get(m.id))[0].value ? x : m)).id)).map((x) => x.value);
            let level = 0;
            for (let i = 0; i < mine.length; i++) {
              const [a, b] = [mine[i - 1], mine[i]];
              const butts = a && Math.abs(b.from - a.end) < 1.5 / fps;
              const shot = a && shots.some((t) => t > a.sourceOut - 1 / fps && t < b.sourceIn + 1 / fps);
              level = butts && !shot ? 1 - level : 0;
              if (!plain(details.get(b.id))) { skipped.push(b.id); continue; }
              const [sx, sy, px, py] = base;
              const want = level ? [sx * k, sy * k, fx + (px - fx) * k, fy + (py - fy) * k] : base;
              ["scale.x", "scale.y", "position.x", "position.y"].forEach((path, j) => commands.push({ type: "set_property", target: b.id, path, value: Number(want[j].toFixed(3)), mode: "static" }));
              (level ? punched : wide).push(b.id);
            }
          }
          if (commands.length) await edit(commands);
          return { punchedIn: punched, wide, ...(skipped.length ? { skipped, note: `${skipped.length} piece${skipped.length === 1 ? " has" : "s have"} animated or expression framing and ${skipped.length === 1 ? "was" : "were"} left as ${skipped.length === 1 ? "it is" : "they are"}.` } : {}) };
        },
      },
      reels: {
        make: async (asset, ranges, o = {}) => {
          const width = o.width ?? 1080, height = o.height ?? 1920;
          const out = [];
          // The dialogue read's words with their indices (the ones cuts name).
          const allWords = (await dialogueWords(asset).catch(() => [])).map((w, k) => wordOf(w, k)).filter((w) => String(w.text).trim());
          // A range may start or end at a word (w247: the sentence snap moved
          // reel 2's start back to "My brother, now tell me"): { word } is a
          // word index of the dialogue read; the reel starts just before that
          // word (or ends just after it), and the snap keeps that edge.
          const atWord = (x, i, side) => {
            if (!isObj(x)) return { t: x, locked: false };
            const usage = `pm.reels.make: range ${i}'s ${side} takes source seconds or { word } (a word index of pm.media.dialogue's words)`;
            if (!Number.isInteger(x.word) || x.word < 0) fail(`${usage}; got ${JSON.stringify(x)}.`);
            const k = allWords.findIndex((w) => w.i === x.word);
            const w = allWords[k] ?? fail(`${usage}: no word ${x.word} in the read (it has ${allWords.length} spoken words).`);
            const nb = side === "start" ? allWords[k - 1] : allWords[k + 1];
            const t = side === "start"
              ? Math.max(0, nb ? Math.max(w.start - 0.12, (nb.end + w.start) / 2) : w.start - 0.12)
              : (nb ? Math.min(w.end + 0.12, (w.end + nb.start) / 2) : w.end + 0.12);
            return { t: Number(t.toFixed(3)), locked: true, word: x.word, text: String(w.text).trim() };
          };
          ranges = ranges.map((r, i) => {
            const [a, b] = [atWord(r.start, i, "start"), atWord(r.end, i, "end")];
            return { ...r, start: a.t, end: b.t, ...(a.locked ? { startWord: a } : {}), ...(b.locked ? { endWord: b } : {}) };
          });
          for (const [i, r] of ranges.entries()) if (!(Number.isFinite(r.start) && Number.isFinite(r.end) && r.end > r.start)) fail(`pm.reels.make: range ${i} needs start < end (source seconds, or { word } for either).`);
          // The read's restarts, cut in each reel unless a cut names them (w245).
          const readRetakes = o.restarts === false ? [] : ((await dialogueRaw(asset).catch(() => ({}))).retakes ?? []);
          // Each reel stands on its own (w230: one reel's failure rolled back
          // the whole batch): a reel that fails is taken out again and
          // reported (`failed`, with the error); the others stay.
          for (const [i, r] of ranges.entries()) {
            const name = r.name ?? `Reel ${i + 1}`;
            let comp = null;
            progress(`Reel ${i + 1} of ${ranges.length}: ${name}`, i, ranges.length);
            try {
              out.push(await makeOne(i, r, name, (c) => { comp = c; }));
            } catch (error) {
              let removed = false;
              if (comp) { try { await pm.compositions.remove(comp); removed = true; } catch { /* left for the person */ } }
              out.push({ composition: removed ? null : comp, name, source: [r.start, r.end], duration: 0, clips: [], cut: null, captions: null, voices: null, loudness: null, failed: true, error: String(error?.message ?? error).replace(/^.*?Error: /, "") });
            }
          }
          const shown = [];
          progress(`Captions: one band across ${out.filter((x) => !x.failed && x.captions?.layer).length} reels`);
          await oneCaptionStyle(out.filter((x) => !x.failed && x.captions?.layer));
          if (shown.length) pm.show(...shown);
          if (o.quick) for (const x of out) if (!x.failed) x.quick = "Made without listening to the joins: run pm.review({ listen: true }) on each reel (pm.compositions.with) before export.";
          // Compact unless asked in full (w245: three reels returned 45 KB,
          // past the 16 KB a script returns): each range, join and review
          // item keeps what an agent acts on; `full: true` keeps everything.
          return o.full ? out : out.map(compactReel);
          // One caption style, size and band across the set (w234: sizes came
          // out 90/65/81 px and placements differed; w238: one reel's went
          // above the guest): the smallest size any reel fits at, and one
          // shared lower band, the one under the fewest seconds of faces and
          // insets across every reel's cues (nearest the style's own place
          // among equals). A cue that plays while a face or inset is in that
          // band moves alone (per cue, not per reel), to the nearest clear
          // band; `captions.moved` lists them and each reel's frame shows
          // the placement with the overlay.
          async function oneCaptionStyle(made) {
            if (!made.length) return;
            const avoid = o.captions?.avoidInsets !== false;
            const facts = [];
            for (const r of made) {
              facts.push(await pm.compositions.with(r.composition, async (p) => {
                const comp = (await p.project.state()).composition;
                return { r, st: captionStyleOf(await p.layers.get(r.captions.layer)), cues: await p.captions.cues(r.captions.layer), W: comp.width, H: comp.height,
                  pf: avoid ? await p[INTERNAL].pieceFaces({ count: REEL_FACE_FRAMES }) : [] };
              }));
            }
            let size = Math.floor(Math.min(...facts.map((f) => f.st.size)) * 100) / 100;
            const KEYS = ["placement", "offsetY", "offsetX", "maxWidth", "maxLines"];
            const pick = (st) => Object.fromEntries(KEYS.map((k) => [k, st[k] ?? null]));
            // The style's own place (the most reels' own), at the shared size.
            const groups = new Map();
            for (const f of facts) groups.set(JSON.stringify(pick(f.st)), [...(groups.get(JSON.stringify(pick(f.st))) ?? []), f]);
            const own = pick([...groups.values()].sort((x, y) => y.length - x.length)[0][0].st);
            const { W, H } = facts[0];
            const [lo, hi] = safeZone(W, H);
            const styled = () => facts.map((f) => ({ ...f, st: { ...f.st, ...own, size } }));
            // One lower band (w238: the fewest-covered band was the top one,
            // 13–25% of the height), or the band asked for (captions.band).
            const total = facts.reduce((n, f) => n + f.cues.reduce((m, c) => m + c.end - c.start, 0), 0);
            // The clear band (w245: the least-covered band still sat on a face
            // for 13 s, and one cue moved onto a mouth): every face and inset
            // read across each reel's pieces (several frames a piece, in the
            // reel's own framing, punch-ins too) is kept off with a margin, and
            // the band goes in the largest stretch of the safe zone between
            // them. One band for the set where one stretch clears every reel,
            // else one per reel; each is locked there, so no cue moves. A band
            // asked for (captions.band { y }) stays as asked.
            // A band asked for ({ y }) is where the band goes when it is clear;
            // else the nearest clear place to it (never onto a face).
            const askedTop = isObj(o.captions?.band) && typeof o.captions.band.y === "number" ? (o.captions.band.y <= 1 ? o.captions.band.y * H : o.captions.band.y) : null;
            const lowerWanted = avoid && (o.captions?.band === undefined || o.captions?.band === "lower");
            // The lower band first (w247): a clear one, else the one clear for
            // most of the captions; an upper clear band only when neither is.
            let best, clear;
            const planned = () => {
              const fs = styled();
              best = chooseBand(fs, o.captions?.band ?? "lower");
              clear = lowerWanted || (avoid && askedTop !== null) ? clearBands(fs, W, H, lo, hi, askedTop) : null;
              if (askedTop !== null) return facts.map((_, k) => (clear ? { mode: "clear", dy: clear.dy[k] } : { mode: "fallback", dy: best.dy }));
              return bandPlan(fs, W, H, lo, hi, clear, lowerWanted ? mostlyClearLower(fs, W, H, lo, hi) : null, best.dy, o.captions?.band === "lower");
            };
            let plan = planned();
            // A reel with no room under its faces (a close-up): the set's
            // captions made to fit there, over the chin if they must be,
            // rather than on a mouth or above the head.
            if (lowerWanted) {
              const tight = (pl, f) => { const q = bandRect(f.st, W, H, pl.dy); return pl.mode === "fallback" || (pl.mode === "clear" && (q.y0 + q.y1) / 2 < (lo + hi) / 2); };
              const fits = styled().map((f, k) => (tight(plan[k], f) ? fitLower(f, W, H, lo, hi) : null));
              if (fits.some(Boolean)) {
                size = Math.min(size, ...fits.map((x) => x?.patch.size ?? size));
                if (fits.some((x) => x?.patch.maxLines === 1)) own.maxLines = 1;
                size = Math.min(size, ...styled().map((f) => captionFit(f.st, f.cues, W).size));
                plan = planned();
                styled().forEach((f, k) => {
                  if (fits[k]) plan[k] = { mode: "fit", dy: Math.round(fits[k].y0 - bandRect(f.st, W, H).y0), chin: fits[k].chin === true };
                });
              }
            }
            const basePatch = { size, ...Object.fromEntries(Object.entries(own).filter(([, v]) => v !== null)) };
            const sameBand = plan.every((x) => x.dy === plan[0].dy);
            const patchOf = (f) => ({ ...basePatch, offsetY: Math.round((own.offsetY ?? 0) + plan[facts.indexOf(f)].dy) });
            const bandOf = (f) => bandRect({ ...f.st, ...patchOf(f) }, W, H);
            const pct = (y) => Math.round((100 * y) / H);
            const whereOf = (f) => { const b = bandOf(f), pl = plan[facts.indexOf(f)]; return `${sameBand ? "one band for the set" : "this reel's own band"} at ${Math.round(b.y0)}–${Math.round(b.y1)} px (${pct(b.y0)}–${pct(b.y1)}% of the height)${pl.mode === "clear" ? ", clear of every face and inset read in it" : pl.mode === "lower" ? `, the lower band, clear of faces and insets for ${Math.round(100 * pl.clearFor)}% of the captions (a cue meeting a face moves within the safe zone's lower half)` : pl.mode === "fit" ? `, ${pl.chin ? "over the chin of a close-up, under the mouth" : "under the faces"}` : ""}`; };
            for (const f of facts) {
              const patch = patchOf(f), band = bandOf(f), where = whereOf(f);
              const res = await pm.compositions.with(f.r.composition, async (p) => {
                const stNow = captionStyleOf(await p.layers.get(f.r.captions.layer));
                if (Object.entries(patch).some(([k, v]) => stNow[k] !== v)) await p.captions.style(f.r.captions.layer, patch);
                // From the middle of the frame (w242: a base left elsewhere
                // put the drawn band away from the one placed names).
                const pl = plan[facts.indexOf(f)];
                const set = { baseY: H / 2, lock: o.captions?.lock === true || !avoid || pl.mode === "clear" || pl.mode === "fit", band: o.captions?.band ?? "lower", ...(pl.mode === "lower" && o.captions?.lock !== true ? { lowerOnly: true } : {}) };
                const placed = await p[INTERNAL].placeCuesByFace(f.r.captions.layer, set);
                p[INTERNAL].keepPlacement(set, f.r.captions.layer);
                // The placement on a frame (w238): where a cue moved, else
                // the first cue, with the safe zone, bands and faces tinted.
                let frame = null;
                if (o.frames !== false && f.cues.length) {
                  const c = placed.moved[0] ?? f.cues[Math.min(1, f.cues.length - 1)];
                  const at = Number(((placed.moved[0] ? c.at : c.start) + 0.05).toFixed(3));
                  try { frame = (await p.look.frames([at], { overlay: "captions", width: 360 }))[0] ?? null; } catch { frame = null; }
                }
                return { ...placed, frame };
              });
              const facesIn = f.pf.reduce((n, q) => n + q.faces.length, 0), insetsIn = f.pf.reduce((n, q) => n + q.insets.length, 0);
              // What the band overlaps as the reel plays (each cue against the
              // faces and insets read in its own piece, framed as it plays).
              const overSeconds = f.cues.reduce((m, c) => {
                const mid = (c.start + c.end) / 2;
                const piece = f.pf.find((q) => q.from <= mid + 1e-3 && q.end > mid - 1e-3);
                return m + (piece && bandHits(band, [...(plan[facts.indexOf(f)].chin ? piece.faces.map(faceCore) : piece.faces), ...piece.insets], H, 0) ? c.end - c.start : 0);
              }, 0);
              f.r.captions = { ...f.r.captions, placed: where, band: [Math.round(band.y0), Math.round(band.y1)], overlap: { seconds: Number(overSeconds.toFixed(2)), of: Number(f.cues.reduce((m, c) => m + c.end - c.start, 0).toFixed(2)), ...(clear && plan[facts.indexOf(f)].mode === "clear" ? { clearance: clear.clearance[facts.indexOf(f)] } : {}) },
                fit: { ...(f.r.captions.fit ?? {}), size, ...(f.st.size > size + 1e-6 ? { shrunk: true, was: f.st.size } : {}) },
                ...(res.moved.length ? { movedCues: res.moved } : {}),
                ...(res.over.length ? { over: res.over, note: `${res.over.length} cue${res.over.length === 1 ? "" : "s"} play over a face or inset with no clear band in the safe zone (over): check the frame and move them by hand.` } : {}),
                ...(plan[facts.indexOf(f)].mode === "lower" ? { lowerBand: { clearFor: plan[facts.indexOf(f)].clearFor } } : {}),
                shared: { size, sameBand, from: null, covered: clear || plan[facts.indexOf(f)].mode === "fit" ? Number(overSeconds.toFixed(2)) : best.covered, of: Number(total.toFixed(2)), ...(facesIn || insetsIn ? {} : { note: "No face or inset found in this reel's pieces." }) },
                ...(res.frame ? { frame: res.frame.label } : {}) };
              if (res.frame) shown.push(res.frame);
            }
          }
          // A held cut's option reels.make may take on its own (w245): an
          // exact cut at a measured dip, a filler taken with the filler it
          // runs into, or a crossfade the listener already heard clean.
          function compactReel(x) {
            if (!x || x.failed) return x;
            const cut = (s, n) => (typeof s === "string" && s.length > n ? `${s.slice(0, n - 1)}…` : s);
            const pick = (obj, keys) => Object.fromEntries(keys.filter((k) => obj[k] !== undefined).map((k) => [k, obj[k]]));
            const c = x.cut;
            return {
              ...x,
              ...(c ? { cut: {
                ...pick(c, ["removed", "rangesTotal", "cuts", "clips", "duration", "cutIds", "shortest", "jumps", "punchedIn", "littleDeadSpace", "folded", "joinedTaken", "joinedKept", "dissolved", "insetKept", "rhythm", "listened", "summary", "shortKept"]),
                ranges: (c.ranges ?? []).map((g) => ({ ...pick(g, ["kind", "words", "source", "compStart", "compEnd", "start", "end", "at", "seconds", "left", "heard", "besideHeld", "airShort"]), reason: cut(g.reason, 100), text: cut(g.text, 60), before: cut(g.before, 30), after: cut(g.after, 30) })),
                review: (c.review ?? []).map((g) => ({ ...pick(g, ["kind", "words", "source", "held", "options", "alternatives", "sameWord", "keptWords"]), reason: cut(g.reason, 100), text: cut(g.text, 60), why: cut(g.why, 240) })),
                joins: (c.joins ?? []).map((j) => ({ ...pick(j, ["at", "source", "pieces", "did", "frames"]), why: cut(j.why, 80) })),
                ...(c.sound ? { sound: c.sound.filter((j) => (j.did ?? []).length) } : {}),
              } } : {}),
              ...(x.captions ? { captions: { ...x.captions, ...(x.captions.movedCues?.length > 6 ? { movedCues: x.captions.movedCues.slice(0, 6), movedCount: x.captions.movedCues.length } : {}) } } : {}),
              compact: "pass { full: true } for every range, join and measurement",
            };
          }
          function settleable(x) {
            if (!isObj(x)) return false;
            if (typeof x.fade === "number") return x.heard === "clean" || x.twoEars === true;
            if (Array.isArray(x.source) && x.exact) return typeof x.belowDb === "number" && x.belowDb >= HELD_DIP_DB;
            if (isObj(x.cut)) return !x.note && String(x.take ?? "").split(/\s+/).filter(Boolean).every((t) => FILLER_WORDS.test(sayKey(t)) || sayKey(t) === "like");
            return false;
          }
          // The named words cut from the quietest point before them to the
          // quietest point after them (w245: "never," 59.08 in snaptik is
          // timed 0.18 s after its /n/, so the gate found speech at its
          // edge; the dips at 58.88 and 59.46 sit 10 dB under the speech).
          // Out edges on the composition's frames; both under speaking level.
          async function widenedOption(p, h) {
            if (!Array.isArray(h.words) || h.kind === "pause") return null;
            const byI = new Map(allWords.map((w) => [w.i, w]));
            const first = byI.get(h.words[0]), last = byI.get(h.words[1]);
            if (!first || !last) return null;
            const L = allWords.filter((w) => w.i < first.i).pop(), R = allWords.find((w) => w.i > last.i);
            const outLo = L ? Math.max(L.start + 0.6 * (L.end - L.start), first.start - 0.3) : first.start - 0.3;
            const outHi = first.start + 0.3 * (first.end - first.start);
            const inLo = last.start + 0.7 * (last.end - last.start);
            const inHi = R ? Math.min(R.start + 0.02, last.end + 0.3) : last.end + 0.3;
            if (!(outHi > outLo && inHi > inLo)) return null;
            const q = await measureQuiet(asset, outLo - 0.6, inHi + 0.6);
            if (!q || typeof q !== "object") return null;
            const lv = (t) => Math.max(...[t - 0.01, t, t + 0.01].map((u) => q.at(u) ?? 0));
            const fps = (await p.project.state()).composition.fps ?? 30;
            let best = null;
            for (let s = outLo; s <= outHi + 1e-9; s += 0.005) {
              const t = p.timeline.toComposition(s);
              if (typeof t !== "number") continue;
              const sf = s + (Math.round(t * fps) / fps - t);
              if (sf < outLo - 0.02 || sf > outHi + 0.02) continue;
              const db = lv(sf);
              if (!best || db < best.db - 1e-9) best = { at: sf, db };
            }
            let bestIn = null;
            for (let s = inLo; s <= inHi + 1e-9; s += 0.005) {
              const db = lv(s);
              if (!bestIn || db < bestIn.db - 1e-9) bestIn = { at: s, db };
            }
            // Each dip well under the named words' own speech (8 dB; a room or
            // music bed keeps the clip's speaking level high, w245); listening
            // then hears the join before it stays.
            let speech = -Infinity;
            for (let t = first.start; t <= last.end + 1e-9; t += q.step) speech = Math.max(speech, q.at(t) ?? -Infinity);
            const under = Math.min(q.sound - 2, speech - 8);
            if (!best || !bestIn || best.db > under || bestIn.db > under || bestIn.at - best.at < 0.08) return null;
            const r3 = (x) => Number(x.toFixed(3));
            return { take: `"${h.text}" from the quietest point before it (${r3(best.at)} s, ${best.db.toFixed(1)} dBFS) to the one after it (${r3(bestIn.at)} s, ${bestIn.db.toFixed(1)} dBFS)`,
              source: [r3(best.at), r3(bestIn.at)], exact: true, asset, kind: h.kind ?? "retake", reason: h.reason ?? "held cut settled at the dips either side", ...(h.text ? { words: h.text } : {}), held: h.id, composition: h.composition };
          }
          async function makeOne(i, r, name, made) {
            // On whole sentences unless asked not to (w227, w232: reels
            // started mid-thought and ended on a dangling "So"): the start
            // goes back to its sentence's start when that is within 4 s (a
            // hook picked further into a long sentence stays, off any word it
            // splits, and `warnings` says so); the end ends a sentence.
            let [start, end] = [r.start, r.end];
            let snapped = null;
            const warnings = [];
            const ws = allWords;
            const ss = ws.length ? sentencesOf(ws) : [];
            const fmt3 = (x) => Number(x.toFixed(3));
            if ((r.snap ?? o.snap) !== false && ws.length && !(r.startWord && r.endWord)) {
              try {
                const t = snapSentences([start, end], ws);
                // An edge set at a word stays there (w247).
                if (r.endWord) t.end = end;
                let a = start;
                if (r.startWord) a = start;
                else if (Math.abs(t.start - start) <= 4) a = t.start;
                else {
                  const w = ws.find((x) => x.start < start && x.end > start);
                  if (w) a = fmt3(Math.max(0, w.start - 0.05));
                  const s0 = ss.find((x) => x.start < a - 1e-3 && x.end > a + 1e-3);
                  if (s0) warnings.push({ kind: "mid-sentence", at: fmt3(a), text: s0.text, why: `The reel starts ${(a - s0.start).toFixed(1)} s into "${s0.text}" (its start is more than 4 s back, so it stayed). Start it at ${fmt3(Math.max(0, s0.start - 0.12))} for the whole sentence, or keep it if the hook is the later part.` });
                }
                if (Math.abs(a - start) > 1e-3 || Math.abs(t.end - end) > 1e-3) snapped = { asked: [start, end], to: [a, t.end], moved: [fmt3(a - start), fmt3(t.end - end)], first: t.first, last: t.last };
                [start, end] = [a, t.end];
              } catch { /* no sentences: as asked */ }
            }
            // Never ending on a sentence's first word or two (w232: "So"
            // left dangling): with snap: false too, a sentence the range
            // only begins at its end is left out.
            {
              const inside = ws.filter((w) => w.start >= start - 1e-3 && w.end <= end + 1e-3);
              const tailS = ss.find((x) => x.start < end - 1e-3 && x.end > end + 1e-3);
              const tail = tailS ? inside.filter((w) => w.start >= tailS.start - 1e-3) : [];
              if (tail.length && tail.length <= 2 && inside.length > tail.length && !r.endWord) {
                const prev = inside[inside.length - tail.length - 1];
                const to = fmt3(Math.min(prev.end + 0.12, (prev.end + tail[0].start) / 2));
                warnings.push({ kind: "dangling-end", at: fmt3(tail[0].start), text: tail.map((w) => w.text).join(" "), why: `The range ended on the first word${tail.length === 1 ? "" : "s"} of "${tailS.text}": ${tail.length === 1 ? "it was" : "they were"} left out (end ${fmt3(end)} → ${to}).` });
                snapped = { ...(snapped ?? { asked: [r.start, r.end] }), to: [start, to], moved: [fmt3(start - r.start), fmt3(to - r.end)] };
                end = to;
              }
            }
            // A cut that leaves a sentence's first word playing alone before
            // it (the rest of that sentence cut) takes that word too.
            const cuts = (r.cuts ?? []).map((c) => ({ ...c }));
            const extended = [];
            if (cuts.length && ws.length) {
              const byI = new Map(ws.map((w) => [w.i, w]));
              const cutIdx = (k) => cuts.some((c) => k >= c.from && k <= c.to);
              for (const c of cuts) {
                const k = c.from - 1;
                const L = byI.get(k);
                if (!L || L.start < start - 1e-3 || cutIdx(k)) continue;
                const sL = ss.find((x) => L.start >= x.start - 1e-3 && L.end <= x.end + 1e-3);
                if (!sL || Math.abs(sL.start - L.start) > 1e-3) continue;
                const rest = ws.filter((w) => w.start > L.start + 1e-3 && w.end <= sL.end + 1e-3).map((w) => w.i);
                if (!rest.length || !rest.every(cutIdx)) continue;
                extended.push({ word: k, text: L.text, cut: [c.from, c.to] });
                c.from = k;
              }
            }
            // The read's restarts inside the reel that no cut names are cut
            // (w245: "that that" and "never, I never" played in every round-10
            // reel the agent didn't name them in): each delivery before the
            // last one said the same way, as a restart (its other ways to cut
            // are tried and listened to). Low-confidence repeats (a phrase
            // said again on purpose) and doubled intensifiers ("very, very")
            // stay; `restarts: false` (per reel or for the set) cuts none.
            const restarts = [];
            if ((r.restarts ?? o.restarts) !== false && readRetakes.length && ws.length) {
              const byI = new Map(ws.map((w) => [w.i, w]));
              const locked = new Set([...(o.tighten?.keep ?? []), ...(r.keep ?? []), ...cuts.flatMap((c) => c.keep ?? [])]);
              const named = (k) => cuts.some((c) => k >= c.from && k <= c.to);
              const norm = (t) => String(t ?? "").split(/\s+/).map(sayKey).filter(Boolean).join(" ");
              for (const rt of readRetakes) {
                const ds = (rt.deliveries ?? []).filter((d) => Number.isInteger(d.fromWord) && Number.isInteger(d.toWord) && d.toWord >= d.fromWord);
                if (rt.confidence === "low" || ds.length < 2 || !["restart", "repeat", "stumble"].includes(rt.kind)) continue;
                const phrase = norm(rt.phrase);
                if (!phrase || (rt.kind === "repeat" && EMPHASIS_WORDS.test(phrase))) continue;
                // The kept delivery: the last one that says the phrase.
                let keepAt = -1;
                ds.forEach((d, k) => { if (norm(d.text).startsWith(phrase.split(" ")[0])) keepAt = k; });
                if (keepAt < 1) continue;
                // Only a false start: the same word said twice, a stumble, or a
                // short first delivery the kept one says again from its start
                // (w245: "more than any college degree, more than any
                // knowledge" is a parallel, not a restart).
                const keptText = norm(ds[keepAt].text);
                const falseStart = (d, n) => rt.kind === "stumble" || (rt.sameWord ?? []).some((x) => x.capable) || (n <= 3 && keptText.startsWith(norm(d.text)));
                for (const d of ds.slice(0, keepAt)) {
                  const idx = [];
                  for (let k = d.fromWord; k <= d.toWord; k++) if (byI.has(k)) idx.push(k);
                  if (!idx.length || idx.some((k) => named(k) || locked.has(k)) || !falseStart(d, idx.length)) continue;
                  const [w0, w1] = [byI.get(idx[0]), byI.get(idx[idx.length - 1])];
                  if (w0.start < start - 1e-3 || w1.end > end + 1e-3) continue;
                  const text = idx.map((k) => byI.get(k).text).join(" ");
                  cuts.push({ from: idx[0], to: idx[idx.length - 1], kind: "restart", reason: `"${text}" said again right after (the read's ${rt.kind})` });
                  restarts.push({ words: [idx[0], idx[idx.length - 1]], text, source: [fmt3(w0.start), fmt3(w1.end)], kind: rt.kind });
                }
              }
            }
            // A reel that begins on a back-reference ("like I said") leans on
            // what the viewer never saw: said, so the opening can change.
            {
              const kept = ws.filter((w) => w.start >= start - 1e-3 && w.end <= end + 1e-3 && !cuts.some((c) => w.i >= c.from && w.i <= c.to));
              const opening = kept.slice(0, 12).map((w) => String(w.text).trim()).join(" ");
              const m = BACK_REFERENCE.exec(opening.toLowerCase().replace(/[^a-z' ]/g, " ").replace(/\s+/g, " "));
              if (m) warnings.push({ kind: "back-reference", at: fmt3(kept[0]?.start ?? start), text: opening, why: `The reel opens on "${m[0].trim()}", which points back to something said before the reel: start after it, cut it (a word cut), or pick another opening.` });
            }
            // Words the range's edges split or leave out at its ends are said
            // (w230: snap: false dropped the last word silently).
            const trimmed = allWords.filter((w) => (w.start < start - 1e-3 && w.end > start + 1e-3) || (w.start < end - 1e-3 && w.end > end + 1e-3))
              .map((w) => ({ text: String(w.text).trim(), source: [Number(w.start.toFixed(3)), Number(w.end.toFixed(3))], edge: w.start < start ? "start" : "end",
                played: Number(Math.max(0, Math.min(w.end, end) - Math.max(w.start, start)).toFixed(3)) }));
            const comp = await pm.compositions.add({ name, width, height, duration: end - start });
            made(comp);
            return await pm.compositions.with(comp, async (p) => {
              const [clip] = await p.timeline.assemble([{ media: asset, in: start, out: end }]);
              if (o.fill !== false) await p.layers.reframe(clip, { follow: "centre" });
              // The dialogue pass's pacing (w232: reels came out at 0.21–0.32 s
              // against 0.10 inside a sentence and 0.12–0.18 between): every
              // pause of 0.2 s or more comes down to it, and a piece down to
              // 0.6 s stands between two cuts (at 1 s, folding kept the pauses).
              // quick: no listening to the joins (the gate's measured quiet
              // still places every edge); review listens after.
              // A reel keeps a reel's pace (w245: Sol asked deadAir 0.36 and
              // minPiece 1.1, and its reels ran 0.22/0.36 s): a looser ask is
              // brought down to the reels' own and said (paceCapped).
              const asked = isObj(o.tighten) ? o.tighten : {};
              const paceCapped = [];
              const tt = { ...asked };
              if (typeof tt.deadAir === "number" && tt.deadAir > REEL_DEAD_AIR) { paceCapped.push(`deadAir ${tt.deadAir} → ${REEL_DEAD_AIR}`); tt.deadAir = REEL_DEAD_AIR; }
              if (typeof tt.minPiece === "number" && tt.minPiece > REEL_MIN_PIECE) { paceCapped.push(`minPiece ${tt.minPiece} → ${REEL_MIN_PIECE}`); tt.minPiece = REEL_MIN_PIECE; }
              const cut = o.tighten === false ? null : await p.timeline.tighten(clip, {
                deadAir: REEL_DEAD_AIR, minPiece: REEL_MIN_PIECE, voice: true,
                ...(o.quick ? { listen: false } : {}), ...tt, ...(cuts.length ? { cuts } : {}),
              });
              // The reel settles its own holds (w245: round 10 left 3–5 held
              // cuts per reel set for the agent to settle one by one): each
              // held cut tries its options that need no taste (an exact cut
              // at a measured dip, a filler taken with the filler it runs
              // into, a crossfade already heard clean), then a cut from the
              // quietest point before the named words to the quietest point
              // after them. Every one is listened to and put back unless
              // heard clean; what still holds is said with what was tried.
              const settledHolds = [], stillHeld = [];
              if (cut && o.settle !== false) {
                let items = [];
                try { items = await p.cuts.held(); } catch { items = []; }
                for (const h of items) {
                  const tried = [];
                  const opts = (h.options ?? []).filter(settleable);
                  try { const wide = await widenedOption(p, h); if (wide) opts.push(wide); } catch { /* no levels: options only */ }
                  let done = null;
                  for (const opt of opts) {
                    let res;
                    try { res = await p.cuts.apply({ ...opt, listen: true }); } catch (e) { tried.push({ take: opt.take, error: String(e?.message ?? e).replace(/^.*?Error: /, "") }); continue; }
                    tried.push({ take: opt.take, applied: !!res.applied, ...(res.heard ? { heard: res.heard } : {}) });
                    if (res.applied) { done = { text: h.text, source: h.source, take: opt.take, heard: res.heard ?? null }; break; }
                  }
                  if (done) settledHolds.push(done);
                  else stillHeld.push({ id: h.id, text: h.text, source: h.source, why: String(h.why ?? "").slice(0, 240), ...(tried.length ? { tried } : { tried: "no option cuts it without a choice of words: listen and keep it, or pick an option (pm.cuts.held())" }) });
                }
                if (settledHolds.length) progress(`Reel ${i + 1}: settled ${settledHolds.length} held cut${settledHolds.length === 1 ? "" : "s"}`);
              }
              progress(`Reel ${i + 1}: cut (${cut?.cuts ?? 0} cuts); captions and levels`);
              let clips = cut?.clips?.length ? cut.clips : [clip];
              if (settledHolds.length) {
                const left = (await p.layers.list({ type: "video" })).filter((x) => x.asset === asset && !isFill(x.id)).sort((x, y) => x.start - y.start).map((x) => x.id);
                if (left.length) clips = left;
              }
              // Framed per shot (w252): the face placed, text drawn into the
              // footage kept whole or out, a pan followed; pieces that cross
              // a camera change are split there and dissolves between
              // framings that differ become cuts.
              let framing = null;
              // Footage already the reel's shape crops nothing: its framing
              // (and the joins' punch-ins and dissolves) stays as tighten
              // laid it (w252: snaptik's dissolves were made cuts for nothing).
              let crops = true;
              try {
                const [d0] = await p.layers.get([clips[0]]);
                const [vw, vh] = pictureSize(d0?.content ?? {}, width, height);
                crops = Math.abs(vw / vh - width / height) > 0.01 * (width / height);
              } catch { crops = true; }
              if (o.fill !== false && o.reframe !== false && crops) {
                progress(`Reel ${i + 1}: framing each shot`);
                try { framing = await p.reframe.clips(clips, isObj(o.reframe) ? o.reframe : {}); } catch (e) { framing = { error: String(e?.message ?? e).replace(/^.*?Error: /, "") }; }
                const left = (await p.layers.list({ type: "video" })).filter((x) => x.asset === asset && !isFill(x.id)).sort((x, y) => x.start - y.start).map((x) => x.id);
                if (left.length) clips = left;
              }
              // The reel ends on its last frame of footage: nothing after it
              // on black, and the captions end there too (w227).
              {
                const lastPicture = (await p.layers.list({ type: "video" })).reduce((m, x) => Math.max(m, x.end), 0);
                const now = (await p.project.state()).composition.duration;
                if (lastPicture > 0 && now - lastPicture > 1e-6) await p.compositions.set({ duration: lastPicture });
              }
              // Review's wording check before the reel is finished (w237: a
              // reel ended on "So" for three rounds by paths the range check
              // above never saw: a cut's edge, custom ranges). The last piece
              // never ends on a sentence's first words: they go; a sentence
              // start the edit cuts away from mid-reel is a warning.
              if (cut && ws.length) {
                try {
                  const tr = await p.timeline.transcript();
                  for (const f of wordingFindings(tr, new Map([[asset, allWords]]))) {
                    if (f.kind !== "sentence-start") continue;
                    const tail = f.words, prev = f.before;
                    const total = (await p.project.state()).composition.duration;
                    const from = prev ? Math.min(prev.end + 0.12, (prev.end + tail[0].start) / 2) : null;
                    if (f.ends && prev && total - from >= 2 / 30) {
                      // The dangling words are the last that play: the reel ends before them.
                      const words = tail.map((w) => w.text).join(" ");
                      await p.timeline.rippleDelete({ start: from, end: total, kind: "aside", reason: `the first word${tail.length === 1 ? "" : "s"} of a sentence the reel doesn't play ("${words}")`, words });
                      const lastPicture = (await p.layers.list({ type: "video" })).reduce((m, x) => Math.max(m, x.end), 0);
                      if (lastPicture > 0 && (await p.project.state()).composition.duration - lastPicture > 1e-6) await p.compositions.set({ duration: lastPicture });
                      const left = new Set((await p.layers.list()).map((x) => x.id));
                      clips = clips.filter((id) => left.has(id));
                      warnings.push({ kind: "dangling-end", at: fmt3(tail[0].source?.[0] ?? tail[0].start), text: words, why: `The edit ended on the first word${tail.length === 1 ? "" : "s"} of "${f.sentence}": ${tail.length === 1 ? "it was" : "they were"} cut (from ${fmt3(from)} s).` });
                    } else warnings.push({ kind: "sentence-start", at: fmt3(f.time), text: "", why: f.message });
                  }
                } catch { /* reviewed again by pm.review */ }
              }
              // Placed for the whole set afterwards (one band, per-cue moves).
              const captions = o.captions === false ? null : await p.captions.generate(clips, { fromEdit: true, ...(houseCaption() ? {} : { style: "pop" }), maxWords: 3, ...(o.captions ?? {}), avoidInsets: false });
              // Two voices (an interview) at one level before the mix is set.
              let voices = null;
              if (o.evenSpeakers !== false) {
                try { voices = await p.audio.evenSpeakers(clips); } catch { voices = null; }
              }
              // The limiter on first: a reel at -14 LUFS needs it, and the
              // loudness is then measured as it plays (one measure fewer).
              if (o.loudness !== false) await p.compositions.set({ audioLimit: -1 });
              const loudness = o.loudness === false ? null : await p.audio.mixLoudness({ target: o.loudness ?? LOUDNESS.vertical, maxTruePeakDb: -1 });
              const duration = (await p.project.state()).composition.duration;
              // The pace as it plays, by the dialogue read's word times (w234:
              // every round's reels ran loose, and nothing said so): the
              // median gap inside a sentence and between sentences, against
              // the dialogue pass's 0.10 s and 0.12–0.18 s.
              let pacing = null;
              if (cut) {
                try {
                  const tw = (await p.timeline.transcript()).words.filter((w) => !w.cut);
                  const ins = [], betw = [];
                  for (let k = 0; k + 1 < tw.length; k++) {
                    const [a, b] = [tw[k], tw[k + 1]];
                    const gap = Math.max(0, b.start - a.end);
                    if (a.clip === b.clip && gap < 0.15) continue;
                    (/[.?!]["')\]]*$/.test(a.text) ? betw : ins).push(gap);
                  }
                  const med = (x) => { const y = [...x].sort((u, v) => u - v); return y.length ? Number(y[Math.floor(y.length / 2)].toFixed(3)) : null; };
                  pacing = { inside: med(ins), between: med(betw), gaps: [ins.length, betw.length] };
                  const t = tt;
                  const loose = (pacing.inside ?? 0) > 0.145 || (pacing.between ?? 0) > 0.185;
                  if (loose) pacing.note = `Looser than the reels pace (0.10 s inside a sentence, 0.12–0.18 s between)${t.deadAir !== undefined || t.leave || t.minPiece !== undefined ? `: tighten was asked for ${[t.deadAir !== undefined ? `deadAir ${t.deadAir}` : "", t.leave ? `leave ${t.leave.withinSentence ?? 0.1}/${t.leave.betweenSentences ?? 0.15}` : "", t.minPiece !== undefined ? `minPiece ${t.minPiece}` : ""].filter(Boolean).join(", ")} (the reels defaults are deadAir 0.2, the natural leave around 0.10/0.15, minPiece 0.6)` : ": the pauses left are held edges or folded pieces (cut.review, cut.folded)"}.`;
                } catch { pacing = null; }
              }
              // The truth before it returns (w247: reels.make said nothing,
              // and the first review found 12 cut-in-word findings and 2
              // jump cuts): the reel is reviewed with listening, what it can
              // fix itself is fixed (a jump cut gets the punch-ins laid again;
              // a join heard clipping a word or still playing a cut one gets
              // its edge moved, heard again, and kept only when clean), and
              // what is left comes back as findings.
              progress(`Reel ${i + 1}: reviewing it with listening`);
              const checked = cut && !o.quick && o.check !== false ? await checkReel(p, i) : null;
              // Pieces the review's own fixes made again (an edge moved and
              // heard again: w252 left one at the plain fill, its subtitles
              // cut) are framed like the rest (the reads are kept).
              if (framing && !framing.error && checked) {
                try {
                  const st = reframeState(), key = comp;
                  const loose = (await p.layers.list({ type: "video" })).filter((x) => x.asset === asset && !isFill(x.id) && !st.plans.some((q) => q.comp === key && q.id === x.id)).map((x) => x.id);
                  if (loose.length) {
                    const again = await p.reframe.clips(loose, isObj(o.reframe) ? o.reframe : {});
                    framing = { ...framing, reframedAfterReview: loose.length, summary: `${framing.summary} ${loose.length} piece${loose.length === 1 ? "" : "s"} the review re-made framed again.` };
                    void again;
                  }
                } catch { /* framed as the review left them */ }
              }
              // Blurred fills follow their pieces through the reel's last trims.
              if (framing && !framing.error) { try { await p.reframe[SYNC_FILLS](); } catch { /* left as framed */ } }
              return { composition: comp, name, source: [start, end], ...(snapped ? { snapped } : {}),
                ...(r.startWord || r.endWord ? { atWords: { ...(r.startWord ? { start: { word: r.startWord.word, text: r.startWord.text } } : {}), ...(r.endWord ? { end: { word: r.endWord.word, text: r.endWord.text } } : {}) } } : {}), ...(extended.length ? { extended } : {}), ...(warnings.length ? { warnings } : {}),
                ...(trimmed.length ? { trimmed, note: `The reel's ${[...new Set(trimmed.map((w) => w.edge))].join(" and ")} split ${trimmed.map((w) => `"${w.text}" (${w.played} s of ${(w.source[1] - w.source[0]).toFixed(2)} s plays)`).join(", ")}: move the range to take ${trimmed.length === 1 ? "it" : "them"} whole or leave ${trimmed.length === 1 ? "it" : "them"} out.` } : {}),
                duration, clips, cut, ...(framing ? { framing: o.full ? framing : framing.error ? framing : { summary: framing.summary, shots: framing.shots, ...(framing.split ? { split: framing.split.length } : {}), ...(framing.dissolvesToCuts ? { dissolvesToCuts: framing.dissolvesToCuts } : {}) } } : {}), captions, voices, loudness, ...(pacing ? { pacing } : {}),
                ...(restarts.length ? { restarts } : {}), ...(settledHolds.length ? { settled: settledHolds } : {}), ...(stillHeld.length ? { held: stillHeld } : {}),
                ...(cut?.listened?.restored?.length ? { putBack: cut.listened.restored.map((x) => ({ text: x.text, heard: x.heard })) } : {}),
                ...(paceCapped.length ? { paceCapped: `The reel's pace was kept: ${paceCapped.join(", ")} (reels leave about 0.10 s inside a sentence and 0.12–0.18 s between).` } : {}),
                ...(checked ? { review: checked.review, ...(checked.fixed.length ? { fixed: checked.fixed } : {}) } : {}) };
            });
          }
          // The reel reviewed with listening, its own fixes made, and what
          // is left said (w247).
          async function checkReel(p, i) {
            const fixed = [], unfixed = [];
            let touched = false;
            // Pieces that don't quite meet (w247: a piece ended 1 µs before
            // the next began, off a 29.97 fps frame, and that frame showed
            // black): each ends exactly where the next of its media begins.
            {
              const fps = (await p.project.state()).composition.fps ?? 30;
              const all = (await p.layers.list()).filter((x) => (x.type === "video" || x.type === "audio") && x.asset);
              const patches = [];
              for (const key of new Set(all.map((x) => `${x.type}:${x.asset}`))) {
                const mine = all.filter((x) => `${x.type}:${x.asset}` === key).sort((x, y) => x.start - y.start);
                for (let k = 0; k + 1 < mine.length; k++) {
                  const g = mine[k + 1].start - mine[k].end;
                  if (Math.abs(g) > 1e-9 && Math.abs(g) < 0.5 / fps) patches.push({ id: mine[k].id, duration: mine[k + 1].start - mine[k].start, at: mine[k + 1].start });
                }
              }
              for (const x of patches) await p.layers.set(x.id, { duration: x.duration });
              if (patches.length) fixed.push({ kind: "gap", at: patches.map((x) => Number(x.at.toFixed(2))), did: `${patches.length} piece${patches.length === 1 ? "" : "s"} made to end exactly where the next begins` });
            }
            const look = async () => {
              try { return await p.review({ listen: true, frames: false, cards: false, loudness: false, compact: false }); } catch (e) { return { error: String(e?.message ?? e).replace(/^.*?Error: /, "") }; }
            };
            let rev = await look();
            if (rev.error) return { review: { ok: null, verdict: `Not reviewed: ${rev.error}`, findings: [] }, fixed };
            // Jump cuts (w247: two joins came back "the pieces don't meet"
            // with no punch-in): the punch-ins are laid again over the pieces.
            const jumps = rev.findings.filter((f) => f.kind === "jump-cut");
            if (jumps.length && o.tighten?.punchIn !== false && o.tighten?.jumpCuts !== false) {
              try {
                const re = await p.punchIn.realternate();
                if ((re.punchedIn ?? []).length) fixed.push({ kind: "jump-cut", at: jumps.map((f) => Number(f.at.toFixed(2))), did: `punch-ins laid again over the pieces (pm.punchIn.realternate): ${re.punchedIn.length} punched in` });
              } catch { /* left for the findings */ }
            }
            // A join the ear hears clipping a word, or still playing one the
            // cut removes: its edge on that side moves (keeping more of the
            // clipped word, or taking more of the left one), heard each
            // time, and stays only when nothing blocking is heard there;
            // else it goes back as it was.
            const blockingJoins = (rev.joins ?? []).filter((j) => j.rank === "blocking" && /^(clipped|left):/.test(String(j.listen?.verdict ?? "")));
            if (blockingJoins.length) {
              let cuts = [];
              try { cuts = await p.cuts.list(); } catch { cuts = []; }
              for (const j of blockingJoins) {
                const c = cuts.find((x) => Math.abs(x.at - j.at) < 0.02);
                if (!c || !Array.isArray(c.source)) continue;
                const v = String(j.listen.verdict);
                const [kind, word] = [v.split(":")[0], v.slice(v.indexOf(":") + 1)];
                const key = (t) => sayKey(String(t ?? ""));
                const outW = key(j.listen.words?.out?.word), inW = key(j.listen.words?.in?.word);
                const side = kind === "clipped" ? (key(word) === inW && key(word) !== outW ? "in" : key(word) === outW ? "out" : null) : null;
                const tries = kind === "clipped"
                  ? (side === "out" ? [{ outEdge: 0.04 }, { outEdge: 0.08 }] : side === "in" ? [{ inEdge: -0.04 }, { inEdge: -0.08 }] : [])
                  : [{ outEdge: -0.05 }, { inEdge: 0.05 }, { outEdge: -0.1 }, { inEdge: 0.1 }];
                const was = [...c.source];
                const said = (t) => Object.entries(t).map(([k, x]) => `${k} ${x > 0 ? "+" : ""}${x}`).join(", ");
                let done = null;
                const heardAs = [];
                for (const t of tries) {
                  touched = true;
                  try {
                    await p.cuts.adjust(c.id, t);
                    const r2 = await p.review({ joins: [c.id], cards: false });
                    const h = r2.joins?.[0]?.listen?.verdict ?? null;
                    // Kept when nothing blocks there any more (a breath or
                    // click left is worth a listen, and said).
                    if (h && !HEARD_BLOCKS.has(h.split(":")[0])) { done = { ...t, heard: h }; break; }
                    heardAs.push(`${said(t)}: ${h ?? "not heard"}`);
                    await p.cuts.adjust(c.id, { outAt: was[0], inAt: was[1] });
                  } catch (e) { heardAs.push(`${said(t)}: ${String(e?.message ?? e).replace(/^.*?Error: /, "").slice(0, 80)}`); }
                }
                if (done) { const { heard: now, ...move } = done; fixed.push({ kind: "heard-join", at: Number(j.at.toFixed(2)), cut: c.id, was: v, did: `${said(move)} s, heard ${now}` }); }
                else if (heardAs.length) unfixed.push({ at: Number(j.at.toFixed(2)), cut: c.id, heard: v, tried: heardAs });
              }
            }
            // Heard again whenever it tried anything: what it reports is the
            // reel as it is now.
            if (fixed.length || touched) rev = await look();
            if (rev.error) return { review: { ok: null, verdict: `Not reviewed after its fixes: ${rev.error}`, findings: [] }, fixed };
            // Each finding once, short: a join's problems at that join.
            const said = (f) => ({ kind: f.kind, rank: f.rank, at: typeof f.at === "number" ? Number(f.at.toFixed(2)) : null, message: String(f.message).slice(0, 260) });
            const findings = rev.findings.filter((f) => f.kind !== "loudness").map(said);
            const listenJoins = (rev.joins ?? []).filter((j) => j.rank === "listen").length;
            return { fixed, review: { ok: rev.ok, verdict: rev.verdict, blocking: rev.blocking, ...(rev.joinRanks ? { joinRanks: rev.joinRanks } : {}), findings, ...(unfixed.length ? { tried: unfixed } : {}),
              ...(findings.length || listenJoins ? { note: `What reels.make couldn't fix itself, as pm.review({ listen: true }) finds it now: ${findings.filter((f) => f.rank === "blocking").length} blocking, ${findings.filter((f) => f.rank !== "blocking").length + listenJoins} worth a listen. Fix those, or say why they stay.` } : {}) } };
          }
        },
      },
      layers: {
        list: (filter) => layers(filter),
        where: async (test) => (await layers()).filter(test),
        find: async (name) => (await layers()).find((l) => l.name.toLowerCase() === name.toLowerCase()) ?? (await layers()).find((l) => l.name.toLowerCase().includes(name.toLowerCase())),
        get: (idOrIds) => getLayers(idOrIds),
        isClip: (l) => isObj(l) && typeof l.asset === "string" && (l.type === "video" || l.type === "audio") && typeof l.sourceIn === "number",
        add: async (type, given = {}) => {
          // The colour of a solid or a shape is its fill.
          const { color: fill, x, y, ...rest } = given;
          const o = fill !== undefined && (type === "solid" || type === "shape") ? { ...rest, content: { color: fill, ...rest.content } } : { ...rest, ...(fill !== undefined ? { color: fill } : {}) };
          const r = await one({
            type: "add_layer", layerType: type, ...(o.name ? { name: o.name } : {}), ...(o.start !== undefined ? { from: o.start } : {}), ...(o.duration !== undefined ? { duration: o.duration } : {}),
            ...(o.index !== undefined ? { index: o.index } : {}), ...(o.blend ? { blend: o.blend } : {}), ...(o.color ? { color: o.color } : {}),
            ...(o.content ? { content: o.content } : {}),
          });
          const id = needId(r.id, "pm.layers.add");
          // A null's own point is its anchor, so what it carries is placed
          // from it: a child at (0, 0) sits on it.
          const props = Object.entries({ ...(type === "null" ? { "anchor.x": 0, "anchor.y": 0 } : {}), ...(x !== undefined ? { "position.x": x } : {}), ...(y !== undefined ? { "position.y": y } : {}), ...o.properties });
          if (props.length) await edit(props.map(([path, value]) => ({ type: "set_property", target: id, path, value, mode: "static" })));
          // Parented the way pm.layers.set parents (w263: add placed in the
          // parent's space, set kept the pose): where it shows at its start.
          if (o.parent) await one({ type: "set_layer", target: id, patch: { parent: o.parent }, time: o.start ?? 0 });
          if (o.fit !== undefined && o.fit !== "none") await one({ type: "set_layer", target: id, patch: { fit: o.fit }, time: o.start ?? 0 });
          return id;
        },
        set: async (ids, patch, o) => {
          // fit: Layer ▸ Transform's Fit to Frame / Fill Frame / Centre in
          // Frame, one undo step with the rest of the patch.
          const { start, fit, index, ...rest } = patch;
          if (index !== undefined && list(ids).length !== 1) fail("pm.layers.set: index places one layer; give each its own.");
          if (fit !== undefined && !["frame", "fit", "fill", "centre", "center", "none"].includes(fit)) fail(`pm.layers.set: fit is "frame", "fill", "centre" or "none"; got ${JSON.stringify(fit)}.`);
          const framed = fit !== undefined && fit !== "none" ? list(ids).map((target) => ({ type: "set_layer", target, patch: { fit } })) : [];
          if (index !== undefined) framed.push({ type: "reorder_layer", target: list(ids)[0], index });
          if (framed.length && !Object.keys(rest).length && start === undefined) return void (await edit(framed));
          const p = start !== undefined ? { ...rest, from: start } : rest;
          const extra = o?.preserveHandEdits !== undefined ? { preserveHandEdits: o.preserveHandEdits } : {};
          // A new parent keeps each layer where it shows at its start (its
          // new start when that changes too), whatever the playhead.
          const from = p.parent !== undefined ? new Map(strips().map((x) => [x.id, x.from])) : null;
          const at = (target) => (from ? { time: typeof p.from === "number" ? p.from : from.get(target) ?? 0 } : {});
          await edit([...list(ids).map((target) => ({ type: "set_layer", target, patch: p, ...at(target), ...extra })), ...framed]);
        },
        bounds: async (ids, time) => {
          const boxes = control("layers.bounds", { ids: list(ids), ...(time !== undefined ? { time } : {}), ...(compId !== null ? { compositionId: compId } : {}) });
          return Array.isArray(ids) ? boxes : boxes[0];
        },
        remove: async (ids) => void (await one({ type: "delete_layers", targets: list(ids) })),
        group: async (ids, name) => {
          const r = await one({ type: "group_layers", targets: [...ids], ...(name ? { name } : {}) });
          return needId(r.id ?? r.group ?? r.ids?.[0], "pm.layers.group");
        },
        agentGroup: async (ids, name, controls = []) => {
          const r = await one({ type: "group_layers", targets: [...ids], name, smartControls: controls });
          return needId(r.id, "pm.layers.agentGroup");
        },
        setAgentControls: async (id, controls) => void (await one({ type: "set_smart_controls", target: id, controls })),
        stretchAgentGroup: async (id, factor) => void (await one({ type: "stretch_smart_group", target: id, factor })),
        ungroup: async (groups) => void (await one({ type: "ungroup_layers", targets: [...groups] })),
        moveToGroup: async (ids, group) => void (await one({ type: "move_to_group", targets: [...ids], group })),
        reorder: async (id, index) => void (await one({ type: "reorder_layer", target: id, index })),
        reframe: async (clip, o = {}) => {
          if (o.follow !== undefined && o.follow !== "centre" && o.follow !== "face") fail(`pm.layers.reframe: follow is "face" (default: per shot, the face placed, drawn-in text kept whole or out; pm.reframe.clips) or "centre"; got ${JSON.stringify(o.follow)}.`);
          await reframe(clip);
          if (o.follow === "centre") return;
          const l = strips().find((x) => x.id === clip);
          if (l?.type !== "video" || !l.assetId) return;
          // A picture the frame's own shape fills exactly: centred is all.
          const c = openComp();
          const [d] = await getLayers([clip]);
          const [vw, vh] = pictureSize(d.content ?? {}, c.width, c.height);
          if (Math.abs(vw / vh - c.width / c.height) <= 0.01 * (c.width / c.height)) return;
          return await reframeClips([clip], o);
        },
        select: async (ids, o) => void call("select_layers", { layerIds: [...ids], ...(o?.add ? { add: true } : {}) }),
      },
      cuts: {
        list: async () => (call("get_timeline", { limit: 1, cuts: true }).cuts ?? []).map((c) => ({
          id: c.id, kind: c.kind, reason: c.reason ?? "", words: c.words ?? "", check: c.check ?? null,
          time: c.time, at: c.time, length: c.length, source: c.source, media: c.mediaId ?? null, clip: c.layerId,
          joins: { out: c.joins?.out ?? null, in: c.joins?.in ?? null }, approved: c.state === "kept",
          ...(Array.isArray(c.parts) && c.parts.length ? { parts: c.parts } : {}),
          ...(Array.isArray(c.merged) && c.merged.length ? { merged: c.merged } : {}),
          ...(c.tight?.sameWord ? { sameWord: { word: c.tight.sameWord.word, r: c.tight.sameWord.r, offset: c.tight.sameWord.offset } } : {}),
          ...(c.tight?.blend ? { blend: c.tight.overlap ?? c.tight.crossfade } : {}),
        })),
        record: async (cut) => {
          if (!isObj(cut) || typeof cut.at !== "number") fail("pm.cuts.record({ at, kind, reason }): at is the join's composition time.");
          if (typeof cut.reason !== "string" || !cut.reason.trim()) fail("pm.cuts.record: say why in reason, one line the person reads.");
          const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
          const starts = strips().filter((x) => x.assetId && Math.abs(x.from - cut.at) <= 0.5 / fps);
          const clip = cut.clip ?? (starts.find((x) => x.type === "video") ?? starts[0])?.id
            ?? fail(`No clip begins at ${cut.at} s. pm.cuts.record describes the join a split, trim or ripple left: give the time where the later piece begins.`);
          const note = { kind: cut.kind ?? "other", reason: cut.reason, ...(cut.words !== undefined ? { words: cut.words } : {}), ...(cut.check !== undefined ? { check: cut.check } : {}) };
          return video({ operation: "record_cut", layerId: clip, notes: [note] }).cutId;
        },
        adjust: async (id, o) => withReflow(await adjustCut(id, o)),
        // A held option applies in the composition it is held in, whichever
        // is current (w241).
        apply: async (option) => {
          const home = isObj(option) ? (typeof option.composition === "string" && compositions().some((c) => c.id === option.composition) ? option.composition : typeof option.held === "string" ? heldHome(option.held) : null) : null;
          if (home && home !== currentCompId()) return { ...(await makePm(home).cuts.apply({ ...option, composition: home })), composition: home };
          return { ...(await withReflow(await applyOption(option))), composition: currentCompId() };
        },
        // Each item with no clean way to cut it gets the noisy room's
        // crossfade where the sound turns, when there is one (w247).
        held: async (composition) => {
          const items = await heldList(composition);
          for (const h of items) {
            if ((h.options ?? []).some((o) => !o.note && (o.exact || typeof o.fade === "number"))) continue;
            try { h.options = [...(h.options ?? []), ...(await turnOptions(h))]; } catch { /* no sound to read */ }
          }
          return items;
        },
        settle: async (composition) => settleAll(composition),
        // Each id is dismissed in the composition that holds it.
        dismiss: async (ids) => {
          const list = (Array.isArray(ids) ? ids : [ids]).map((x) => (isObj(x) && typeof x.id === "string" ? x.id : x)).filter((x) => typeof x === "string" && x);
          if (!list.length) fail("pm.cuts.dismiss(id | ids): give held ids from pm.cuts.held(); a dismissed one stays as it plays.");
          const by = new Map(), missing = [];
          for (const id of list) {
            const home = heldHome(id);
            if (home === null) { missing.push(id); continue; }
            by.set(home, [...(by.get(home) ?? []), id]);
          }
          if (!by.size) fail(`pm.cuts.dismiss: no composition holds ${missing.join(", ")} (settled or dismissed already). pm.cuts.held(composition) lists what is held.`);
          const dismissed = [];
          for (const [comp, heldIds] of by) dismissed.push(...(call("edit_video", { operation: "settle_held", heldIds, compositionId: comp }).clip?.settled ?? []));
          return { dismissed, ...(missing.length ? { already: missing } : {}) };
        },
        restore: async (id) => {
          if (typeof id !== "string" || !id) fail("pm.cuts.restore(id): give a cut id from pm.cuts.list().");
          const before = await framingsNow();
          const r = video({ operation: "restore_cut", cutId: id });
          const reframed = r.layerId ? await reframeRestored(r.layerId, before).catch(() => null) : null;
          return withReflow({ restored: r.restored, seconds: r.seconds, at: r.at, clip: r.layerId ?? null, joined: r.joined === true, duration: r.compositionDuration, ...(reframed ? { reframed } : {}) });
        },
      },
      timeline: {
        assemble: async (takes, o = {}) => {
          const gap = typeof o.gaps === "number" ? o.gaps : 0;
          const known = media();
          // Every take starts and runs whole frames (w237: a reel rebuilt
          // from source ranges ran 124.975 frames a piece, each join off
          // the frame): its out point moves under half a frame.
          const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
          const onFrame = (x) => Math.round(x * fps) / fps;
          let t = onFrame(o.at ?? 0);
          const plan = takes.map((take) => {
            const m = known.find((x) => x.id === take.media) ?? fail(`No media asset "${take.media}". pm.media.list() lists them.`);
            const from = take.in ?? 0;
            const to = take.out ?? m.duration ?? fail(`${m.name} has no duration; give its out point.`);
            if (!(to > from)) fail(`A take of ${m.name} ends (${to}) before it starts (${from}).`);
            const at = t;
            const length = Math.max(1 / fps, onFrame(to - from));
            const whole = take.out === undefined && length > to - from + 1e-6 ? length - 1 / fps : length;
            t = onFrame(t + whole + gap);
            return { media: take.media, at, from, length: whole };
          });
          const end = t - gap;
          const comp = call("get_timeline", { limit: 1 }).duration;
          if (end > comp) await one({ type: "set_composition", patch: { duration: end } });
          const clips = [];
          for (const p of plan) clips.push(needId(video({ operation: "insert", assetId: p.media, from: p.at, sourceIn: p.from, duration: p.length }).layerId, "pm.timeline.assemble"));
          return clips;
        },
        split: async (clip, at) => needId(video({ operation: "split", layerId: clip, at }).tailId, "pm.timeline.split"),
        cut: async (clip, ranges, o) => {
          if (Array.isArray(clip)) return cutEdit(clip, ranges);
          const { spans, edges, ...r } = await cutClip(clip, ranges, o);
          // The composition ends on its last frame of picture, as after any
          // cut (w263: a cut in the last clip left 0.4 s of black).
          await followFills();
          const tail = await tailGuard();
          const out = tail ? { ...r, blankTail: tail, duration: call("get_timeline", { limit: 1 }).duration ?? r.duration } : r;
          return edges.length ? { ...out, edges } : out;
        },
        tighten: async (clip, o) => withReflow(leanTighten(await tighten(clip, o ?? {}), o)),
        roughCut: async (clip, o) => withReflow(leanTighten(await roughCut(clip, o ?? {}), o)),
        toComposition: (sourceTime, clip) => {
          if (typeof sourceTime !== "number" || !Number.isFinite(sourceTime)) fail("pm.timeline.toComposition(sourceTime, clip?): source seconds of the clip's media.");
          let asset = null;
          if (clip !== undefined) {
            const c = strips().find((x) => x.id === clip) ?? fail(`No layer "${clip}".`);
            asset = c.assetId ?? fail(`${c.name} plays no media.`);
          }
          const list = playing(asset);
          if (!asset && new Set(list.map((x) => x.assetId)).size > 1) fail("Several media files play in this composition: name a clip of the one you mean (pm.timeline.toComposition(sourceTime, clip)).");
          for (const x of list) {
            const speed = x.speed ?? 1, out = x.sourceOut ?? x.sourceIn + x.duration * speed;
            if (sourceTime >= x.sourceIn - 1e-6 && sourceTime <= out + 1e-6) return Number((x.from + (sourceTime - x.sourceIn) / speed).toFixed(4));
          }
          return null;
        },
        toSource: (time) => {
          if (typeof time !== "number" || !Number.isFinite(time)) fail("pm.timeline.toSource(time): composition seconds.");
          const x = playing(null).filter((y) => time >= y.from - 1e-6 && time < y.end - 1e-6).sort((u, v) => (u.type === "video" ? 0 : 1) - (v.type === "video" ? 0 : 1) || v.index - u.index)[0];
          return x ? { source: Number((x.sourceIn + (time - x.from) * (x.speed ?? 1)).toFixed(4)), clip: x.id, media: x.assetId } : null;
        },
        transcript: async (o) => (o?.composition !== undefined && o.composition !== compId
          ? pm.compositions.with(o.composition, (p) => p.timeline.transcript())
          : editTranscript()),
        rippleDelete: async (d) => {
          if (!isObj(d) || typeof d.start !== "number" || typeof d.end !== "number" || !(d.end > d.start)) fail("pm.timeline.rippleDelete({ start, end, kind, reason }): composition seconds, start < end.");
          if (typeof d.reason !== "string" || !d.reason.trim()) fail("pm.timeline.rippleDelete: say why in reason, one line the person reads.");
          const r = await cutEdit([{ start: d.start, end: d.end, kind: d.kind ?? "other", reason: d.reason, ...(d.words !== undefined ? { words: d.words } : {}), ...(d.check !== undefined ? { check: d.check } : {}), exact: true }]);
          if (!r.cuts) fail(`No clip plays between ${d.start} and ${d.end} s, so nothing was deleted.`);
          const { snapped, held, ...rest } = r;
          // Captions made from the edit follow it (w252: they were made
          // again only after cuts.*), and no blank tail is left.
          return await withReflow(rest);
        },
        trim: async (clip, e, o = {}) => {
          const s = strips().find((x) => x.id === clip) ?? fail(`No layer "${clip}".`);
          // Ripple (w252: an agent had to move every later clip by hand):
          // what the trim takes out closes up, what it adds opens up, and
          // the clip keeps its start; recorded like any cut when it shortens.
          if ((o.ripple ?? e.ripple) === true && s.assetId && (s.type === "video" || s.type === "audio")) return await rippleTrim(s, e, o);
          // A layer without media (captions, text, a solid): its start and end
          // on the composition's frames; captions' cues stay inside it (w227).
          if (!s.assetId || (s.type !== "video" && s.type !== "audio")) {
            const fpsT = call("get_timeline", { limit: 1 }).fps ?? 30;
            const on = (t) => Math.round(t * fpsT) / fpsT;
            const a = on(e.start ?? s.from), b = on(e.end ?? s.end);
            if (!(b - a >= 1 / fpsT - 1e-6)) fail(`pm.timeline.trim: ${s.name} must keep at least one frame (asked ${a}–${b} s).`);
            const commands = [{ type: "set_layer", target: clip, patch: { from: a, duration: Number((b - a).toFixed(6)) } }];
            await edit(commands, "Trim layer");
            if (s.type === "captions") {
              const cues = await pm.captions.cues(clip);
              const fix = cues.filter((c) => c.end > b - 1e-6 || c.start < a - 1e-6).map((c) => ({ id: c.id, start: Math.max(c.start, a), end: Math.min(c.end, b) }));
              const gone = fix.filter((c) => !(c.end - c.start > 0.05)).map((c) => c.id);
              const keep = fix.filter((c) => c.end - c.start > 0.05).map((c) => ({ ...c }));
              if (gone.length) await pm.captions.edit(clip, { op: "delete", ids: gone });
              if (keep.length) await pm.captions.edit(clip, { op: "update", cues: keep });
            }
            return { start: a, end: b };
          }
          // Past the composition's end it grows with the clip (w251, w252:
          // an extension at the tail was refused and the script rolled back;
          // extend: false refuses), and a composition that ended on its
          // content ends on it again.
          const tlT = call("get_timeline", { limit: 1 });
          const fpsT = tlT.fps ?? 30, compEnd = tlT.duration ?? 0;
          const wantEnd = e.end ?? s.end;
          const contentEnd = strips().reduce((m, x) => Math.max(m, x.end ?? 0), 0);
          const onContent = Math.abs(compEnd - contentEnd) < 1.5 / fpsT;
          const extended = await roomFor(wantEnd, o);
          let r;
          try { r = video({ operation: "trim", layerId: clip, start: e.start ?? s.from, end: wantEnd }); } catch (err) {
            if (extended) await one({ type: "set_composition", patch: { duration: compEnd } });
            throw err;
          }
          if (extended && onContent) {
            const endNow = strips().reduce((m, x) => Math.max(m, x.end ?? 0), 0);
            await one({ type: "set_composition", patch: { duration: Number((Math.round(endNow * fpsT) / fpsT).toFixed(6)) } });
          }
          const now = strips().find((x) => x.id === clip);
          return await withReflow({ start: now?.from ?? e.start ?? s.from, end: now?.end ?? e.end ?? s.end, ...(r.clamped ? { clamped: true, note: r.note } : {}), ...(extended ? { extended } : {}) });
        },
        // Slip to a source In, or `{ by }` seconds later in the media (w263:
        // returns the source range it plays now).
        slip: async (clip, to) => {
          const s = strips().find((x) => x.id === clip) ?? fail(`No layer "${clip}".`);
          if (!s.assetId || typeof s.sourceIn !== "number") fail(`pm.timeline.slip: ${s.name} plays no media.`);
          const sourceIn = isObj(to) && typeof to.by === "number" ? s.sourceIn + to.by : to;
          if (typeof sourceIn !== "number" || !Number.isFinite(sourceIn)) fail("pm.timeline.slip(clip, sourceIn | { by }): source seconds.");
          if (sourceIn < -1e-6) fail(`pm.timeline.slip: the media starts at 0 s; ${Number(sourceIn.toFixed(3))} s is before it (${Number(s.sourceIn.toFixed(3))} s plays now).`);
          call("edit_video", { operation: "slip", layerId: clip, sourceIn: Math.max(0, sourceIn) });
          const now = strips().find((x) => x.id === clip);
          return { sourceIn: Number(now.sourceIn.toFixed(4)), sourceOut: Number((now.sourceOut ?? now.sourceIn + now.duration * (now.speed ?? 1)).toFixed(4)) };
        },
        // Roll the edit point at `at` to `to` (w263, the editor's Roll): the
        // clip ending there and the one starting there both move, so the
        // cut plays earlier or later and nothing else changes.
        roll: async (at, to, o = {}) => {
          if (![at, to].every((x) => typeof x === "number" && Number.isFinite(x))) fail("pm.timeline.roll(at, to, { clip? }): composition seconds of the cut and where it goes.");
          const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
          const onFrame = (x) => Math.round(x * fps) / fps;
          const all = strips().filter((x) => x.assetId && (x.type === "video" || x.type === "audio"));
          const outs = (o.clip ? all.filter((x) => x.id === o.clip) : all).filter((x) => Math.abs(x.end - at) < 0.5 / fps);
          if (!outs.length) fail(`No clip ${o.clip ? `"${o.clip}" ` : ""}ends at ${at} s: roll moves a cut between two clips (pm.cuts.list() or pm.layers.list() give where clips meet).`);
          // A picture's cut rolls with its sound's when they meet there too.
          const pairs = outs.filter((x) => all.some((y) => y.id !== x.id && y.type === x.type && Math.abs(y.from - x.end) < 0.5 / fps));
          if (!pairs.length) fail(`Nothing starts where ${outs[0].name} ends (${Number(at.toFixed(3))} s): roll needs two clips that meet. Use pm.timeline.trim for one edge.`);
          const want = onFrame(to);
          const rolled = [];
          for (const x of pairs) {
            await one({ type: "edit_timing", target: x.id, action: "roll", edge: "out", time: want });
            const now = strips().find((y) => y.id === x.id);
            rolled.push({ clip: x.id, at: Number(now.end.toFixed(4)) });
          }
          const landed = rolled[0].at;
          return await withReflow({ from: Number(onFrame(at).toFixed(4)), at: landed, clips: rolled.map((r) => r.clip), ...(Math.abs(landed - want) > 0.5 / fps ? { clamped: true, note: `The media either side holds the cut between its neighbours' limits: it landed at ${landed} s (asked ${Number(want.toFixed(4))} s).` } : {}) });
        },
        // Slide a clip between its neighbours (the editor's Slide): it keeps
        // its source range and moves; the clip before grows or shrinks, the
        // one after gives or takes its head.
        slide: async (clip, delta) => {
          if (typeof delta !== "number" || !Number.isFinite(delta)) fail("pm.timeline.slide(clip, delta): seconds, + later.");
          const s = strips().find((x) => x.id === clip) ?? fail(`No layer "${clip}".`);
          await one({ type: "edit_timing", target: clip, action: "slide", delta });
          const now = strips().find((x) => x.id === clip);
          return await withReflow({ start: Number(now.from.toFixed(4)), end: Number(now.end.toFixed(4)), moved: Number((now.from - s.from).toFixed(4)) });
        },
        remap: async (clip, keys) => {
          // Time › Remap's model: c.timeRemap on and a keyframed c.sourceTime
          // (source seconds at the clip's own times), on the one clip.
          const s = strips().find((x) => x.id === clip) ?? fail(`No layer "${clip}".`);
          if (s.type !== "video") fail(`Time remapping is for video clips (${s.name} is ${s.type}).`);
          if (keys === null) return void (await one({ type: "set_content", target: clip, patch: { timeRemap: false } }));
          if (keys.length < 2) fail("A time remap needs at least two keys: { time, source } pairs.");
          const t = call("get_timeline", { limit: 1 });
          const fps = t.fps ?? 30;
          const media = s.assetId ? (call("list_media", { assetId: s.assetId }).assets ?? [])[0] : null;
          const length = typeof media?.duration === "number" ? media.duration : null;
          keys.forEach((k, i) => {
            if (!(Number.isFinite(k.time) && Number.isFinite(k.source))) fail(`Key ${i}: time and source must be finite seconds.`);
            if (k.time < s.from - 1e-6) fail(`Key ${i} at ${k.time} s is before the clip starts (${s.from} s).`);
            if (i > 0 && k.time - keys[i - 1].time < 1 / fps - 1e-6) fail(`Keys must be at least a frame apart and in time order (key ${i} at ${k.time} s).`);
            if (k.source < 0 || (length !== null && k.source > length + 1e-6)) fail(`Key ${i}: source ${k.source} s is outside the media (0–${length} s).`);
          });
          // The last key is on the clip's last frame, as Time › Remap sets it.
          const end = Number((keys[keys.length - 1].time + 1 / fps).toFixed(6));
          const before = strips();
          const contentEnd = Math.max(...before.map((x) => x.end));
          const fitted = Math.abs((t.duration ?? 0) - contentEnd) < 1 / fps;
          const newEnd = Math.max(end, ...before.filter((x) => x.id !== clip).map((x) => x.end));
          const commands = [];
          if (end > (t.duration ?? 0) + 1e-6 || (fitted && Math.abs(newEnd - (t.duration ?? 0)) > 1e-6)) {
            commands.push({ type: "set_composition", patch: { duration: fitted ? newEnd : end } });
          }
          commands.push(
            // The channels exist once remapping is on (as Time › Remap makes them).
            { type: "set_content", target: clip, patch: { timeRemap: true, sourceTime: keys[0].source } },
            { type: "set_property", target: clip, path: "c.timeRemap", value: true, mode: "static" },
            { type: "set_layer", target: clip, patch: { duration: Number((end - s.from).toFixed(6)) } },
            { type: "replace_keyframes", target: clip, path: "c.sourceTime", keyframes: keys.map((k) => ({ time: Number((k.time - s.from).toFixed(6)), value: k.source, ...(k.ease ? { ease: k.ease } : {}) })) },
          );
          await edit(commands, "Time remap");
        },
        speed: async (clip, speed, o = {}) => {
          if (!(typeof speed === "number" && Number.isFinite(speed) && speed > 0)) {
            fail("Speed must be a positive finite number.");
          }
          const before = strips();
          const s = before.find((x) => x.id === clip) ?? fail(`No layer "${clip}".`);
          if (s.type !== "video" && s.type !== "audio") {
            fail(`Playback speed is for video and audio clips (${s.name} is ${s.type}).`);
          }
          // A clip with its own sound retimes it too, as Speed/Duration does
          // (w263): Maintain Audio Pitch unless keepPitch: false.
          const retime = async () => (s.embeddedAudio || s.type === "audio" || o.keepPitch !== undefined
            ? one({ type: "edit_timing", target: clip, action: "speed", speed, keepPitch: o.keepPitch !== false })
            : call("edit_video", { operation: "speed", layerId: clip, speed }));
          if (o.ripple === false) return void (await retime());
          const t = call("get_timeline", { limit: 1 });
          const fps = t.fps ?? 30;
          const contentEnd = Math.max(...before.map((x) => x.end));
          const fitted = Math.abs((t.duration ?? 0) - contentEnd) < 1 / fps;
          const rate = (await pm.layers.get(clip)).properties.find((p) => p.path === "c.speed")?.value;
          const length = (s.duration * (typeof rate === "number" ? rate : 1)) / speed;
          const delta = length - s.duration;
          const ratio = length / s.duration;
          const remap = (time) => (time >= s.end - 1e-6 ? time + delta : time > s.from ? s.from + (time - s.from) * ratio : time);
          const later = before.filter((x) => x.id !== clip && x.from >= s.end - 1e-6).map((x) => x.id);
          const spanningCaptions = before.filter((x) => x.id !== clip && x.type === "captions" && x.from < s.end - 1e-6 && x.end > s.from + 1e-6);
          const spanningAudio = before.filter((x) => x.id !== clip && x.type === "audio" && x.from < s.end - 1e-6 && x.end > s.end - 1e-6);
          if (delta > 0) {
            await one({ type: "set_composition", patch: { duration: Math.max(t.duration ?? 0, contentEnd + delta) } });
            if (later.length) call("edit_layer_strips", { operation: "move", layerIds: later, delta });
          }
          await retime();
          if (delta < 0 && later.length) call("edit_layer_strips", { operation: "move", layerIds: later, delta });
          // Ripple spanning captions (both cue times and layer duration).
          for (const cap of spanningCaptions) {
            const cues = await pm.captions.cues(cap.id);
            const updated = [];
            for (const q of cues) {
              const ns = Number(Math.max(cap.from, remap(q.start)).toFixed(3));
              const ne = Number(Math.max(ns + 0.01, remap(q.end)).toFixed(3));
              if (Math.abs(ns - q.start) > 1e-4 || Math.abs(ne - q.end) > 1e-4) {
                updated.push({ id: q.id, start: ns, end: ne });
              }
            }
            if (updated.length) await pm.captions.edit(cap.id, { op: "update", cues: updated });
            const newDur = Number(Math.max(0.1, cap.duration + delta).toFixed(6));
            await one({ type: "set_layer", target: cap.id, patch: { duration: newDur } });
          }
          // Ripple spanning music/audio layers (trim end within source duration + remap c.gain keyframes).
          if (spanningAudio.length) {
            const assetsById = new Map(media().map((m) => [m.id, m]));
            const audioDetails = await getLayers(spanningAudio.map((a) => a.id));
            for (let i = 0; i < spanningAudio.length; i++) {
              const aud = spanningAudio[i];
              const det = audioDetails[i];
              const assetDur = aud.assetId ? assetsById.get(aud.assetId)?.duration : null;
              const maxEnd = typeof assetDur === "number" ? aud.from + Math.max(0.05, assetDur - (aud.sourceIn ?? 0)) : Infinity;
              const nextEnd = Number(Math.max(aud.from + 0.05, Math.min(maxEnd, aud.end + delta)).toFixed(6));
              if (Math.abs(nextEnd - aud.end) > 1e-4) {
                call("edit_video", { operation: "trim", layerId: aud.id, start: aud.from, end: nextEnd });
              }
              const gainProp = det.properties.find((p) => p.path === "c.gain");
              if (gainProp && gainProp.keyframes.length) {
                const remapped = gainProp.keyframes.map((k) => ({
                  time: Number(Math.max(aud.from, Math.min(nextEnd, remap(k.time))).toFixed(3)),
                  value: k.value,
                }));
                await pm.keyframes.set(aud.id, "c.gain", remapped);
              }
            }
          }
          if (fitted) {
            const end = Math.max(...strips().map((x) => x.end));
            await one({ type: "set_composition", patch: { duration: Number(end.toFixed(6)) } });
          }
        },
        insert: async (asset, o = {}) => {
          const at = o.at ?? 0;
          const sourceIn = o.sourceIn ?? 0;
          const m = (call("list_media", { assetId: asset }).assets ?? [])[0] ?? fail(`No media asset "${asset}".`);
          const tl = call("get_timeline", { limit: 1 });
          const compEnd = tl.duration, fps = tl.fps ?? 30;
          if (o.edit !== undefined && o.edit !== "place" && o.edit !== "insert" && o.edit !== "overwrite") fail(`pm.timeline.insert: edit is "place" (default: on top, nothing moves), "insert" (later clips ripple) or "overwrite" (replaces what plays there); got ${JSON.stringify(o.edit)}.`);
          if (!o.edit || o.edit === "place") {
            // A clip placed at the end (or past it) makes the composition
            // longer: the next one of a montage.
            const whole = (m.duration ?? m.dur ?? 0) - sourceIn;
            const duration = o.duration ?? (at >= compEnd - 0.5 / fps ? whole : Math.min(whole, compEnd - at));
            if (!(duration > 0)) fail(`${m.name ?? asset} has nothing to play from ${sourceIn} s: it is ${m.duration ?? m.dur ?? 0} s long.`);
            if (at >= compEnd - 0.5 / fps) await one({ type: "set_composition", patch: { duration: Number((at + duration).toFixed(6)) } });
            return needId(video({ operation: "insert", assetId: asset, from: at, sourceIn, duration }).layerId, "pm.timeline.insert");
          }
          // Insert and overwrite edits (w263), on whole frames: the new
          // clip goes into the edit at `at` in the stack of the pictures (or
          // sounds) it joins, above their clip there.
          const onFrame = (x) => Math.round(x * fps) / fps;
          const t0 = onFrame(at);
          const length = onFrame(o.duration ?? ((m.duration ?? m.dur ?? 0) - sourceIn));
          if (!(length >= 1 / fps - 1e-6)) fail(`pm.timeline.insert: ${m.name ?? asset} has no media from ${sourceIn} s (it is ${m.duration ?? m.dur} s long).`);
          if (t0 > compEnd + 0.5 / fps) fail(`pm.timeline.insert: ${t0} s is past the composition's end (${compEnd} s).`);
          const kind = m.kind === "audio" ? "audio" : "video";
          const t1 = t0 + length;
          const inside = (x) => x.from < t0 - 0.5 / fps && x.end > t0 + 0.5 / fps;
          const same = (x) => x.assetId && x.type === kind;
          const before = strips();
          const anchorOf = (list) => list.filter(same).sort((a, b) => a.index - b.index)[0] ?? null;
          let anchor = null;
          const split = [], removed = [], trimmed = [];
          if (o.edit === "insert") {
            // Clips playing across `at` are split there (a picture with its
            // separated sound alike); everything from `at` on moves later by
            // the new clip's length.
            const across = before.filter((x) => x.assetId && (x.type === "video" || x.type === "audio") && inside(x));
            const tails = [];
            for (const x of across) { const tail = await pm.timeline.split(x.id, t0); split.push(x.id); tails.push(tail); }
            const now = strips();
            const later = now.filter((x) => x.from >= t0 - 0.5 / fps && !x.group).map((x) => x.id);
            const spanning = now.filter((x) => !x.assetId || (x.type !== "video" && x.type !== "audio")).filter(inside).map((x) => x.id);
            await roomFor(Math.max(compEnd, ...now.map((x) => x.end)) + length);
            if (later.length) call("edit_layer_strips", { operation: "move", layerIds: later, delta: length });
            anchor = anchorOf(now.filter((x) => later.includes(x.id) || split.includes(x.id)));
            const clip = needId(video({ operation: "insert", assetId: asset, from: t0, sourceIn, duration: length }).layerId, "pm.timeline.insert");
            if (anchor) call("edit_layer_strips", { operation: "reorder", layerIds: [clip], anchorId: anchor.id, placement: "before" });
            return await withReflow({ clip, edit: "insert", at: Number(t0.toFixed(4)), length: Number(length.toFixed(4)), moved: later.length, ...(split.length ? { split } : {}), ...(spanning.length ? { spanning, note: "Layers without media that play across the insert point (captions, titles, a music bed) stay where they are: trim or move them if they should follow." } : {}) });
          }
          // Overwrite: what the same kind of clip plays over [t0, t1] goes.
          const over = before.filter((x) => same(x) && x.from < t1 - 0.5 / fps && x.end > t0 + 0.5 / fps);
          anchor = anchorOf(over);
          await roomFor(t1);
          for (const x of over) {
            const head = x.from < t0 - 0.5 / fps, tail = x.end > t1 + 0.5 / fps;
            if (head && tail) {
              const mid = await pm.timeline.split(x.id, t0);
              const rest = await pm.timeline.split(mid, t1);
              call("edit_video", { operation: "remove", layerId: mid });
              split.push(x.id, rest); removed.push(mid);
            } else if (head) { video({ operation: "trim", layerId: x.id, start: x.from, end: t0 }); trimmed.push(x.id); }
            else if (tail) { video({ operation: "trim", layerId: x.id, start: t1, end: x.end }); trimmed.push(x.id); }
            else { call("edit_video", { operation: "remove", layerId: x.id }); removed.push(x.id); }
          }
          const clip = needId(video({ operation: "insert", assetId: asset, from: t0, sourceIn, duration: length }).layerId, "pm.timeline.insert");
          const keep = anchor && strips().some((x) => x.id === anchor.id) ? anchor.id : split.find((id) => strips().some((x) => x.id === id));
          if (keep) call("edit_layer_strips", { operation: "reorder", layerIds: [clip], anchorId: keep, placement: "before" });
          return await withReflow({ clip, edit: "overwrite", at: Number(t0.toFixed(4)), length: Number(length.toFixed(4)), ...(removed.length ? { removed } : {}), ...(trimmed.length ? { trimmed } : {}), ...(split.length ? { split } : {}) });
        },
        // The composition exactly `seconds` long, on whole frames (w263: an
        // assembled teaser ran 15.048 s for 15): the last picture (or
        // `clip`) is trimmed or extended at its end so the edit ends on that
        // frame, and anything still playing past it ends there too.
        toLength: async (seconds, o = {}) => {
          if (!(typeof seconds === "number" && seconds > 0)) fail("pm.timeline.toLength(seconds, { clip? }): the length, in seconds.");
          const tl = call("get_timeline", { limit: 1 });
          const fps = tl.fps ?? 30;
          const frames = Math.round(seconds * fps), target = frames / fps;
          const all = strips();
          const pictures = all.filter((x) => x.assetId && x.type === "video");
          const media = pictures.length ? pictures : all.filter((x) => x.assetId && x.type === "audio");
          const last = o.clip ? all.find((x) => x.id === o.clip) ?? fail(`No layer "${o.clip}".`) : media.sort((a, b) => b.end - a.end || a.index - b.index)[0];
          const editEnd = Math.max(0, ...media.map((x) => x.end));
          const trims = [];
          // Longer: the last picture runs on (or `clip` ripples). Shorter
          // without a clip: the edit ends at the target, everything past it
          // goes or stops there (below).
          if (last && Math.abs(editEnd - target) > 0.5 / fps && (o.clip || target > editEnd)) {
            const delta = target - editEnd;
            if (o.clip && last.end < editEnd - 0.5 / fps) {
              // A clip inside the edit: rippled, so everything after it moves.
              await rippleTrim(last, { end: last.end + delta }, { kind: "trim", reason: `to ${Number(target.toFixed(3))} s` });
            } else {
              await roomFor(last.end + delta, {});
              const r = video({ operation: "trim", layerId: last.id, start: last.from, end: last.end + delta });
              if (r.clamped) fail(`pm.timeline.toLength: ${last.name} holds no more media past ${Number(strips().find((x) => x.id === last.id).end.toFixed(3))} s, so the edit can't run ${Number(target.toFixed(3))} s; give a clip earlier in the edit to stretch (toLength(seconds, { clip })) or add another.`);
            }
            trims.push({ clip: last.id, from: Number(last.end.toFixed(4)), to: Number(strips().find((x) => x.id === last.id).end.toFixed(4)) });
          }
          // Everything past the end stops there; what ended with the edit
          // (an end card, a bed, captions) ends with it again.
          const aligned = [];
          for (const x of strips()) {
            if (trims.some((t) => t.clip === x.id)) continue;
            const withEdit = Math.abs(x.end - editEnd) < 1.5 / fps;
            if (x.end > target + 0.5 / fps || (withEdit && Math.abs(x.end - target) > 0.5 / fps)) {
              if (x.from >= target - 0.5 / fps) { call("edit_video", { operation: "remove", layerId: x.id }); aligned.push({ layer: x.id, removed: true }); continue; }
              await pm.timeline.trim(x.id, { end: target }, { extend: true });
              aligned.push({ layer: x.id, end: Number(target.toFixed(4)) });
            }
          }
          await one({ type: "set_composition", patch: { duration: Number(target.toFixed(6)) } });
          return await withReflow({ duration: Number(target.toFixed(6)), frames, fps, ...(trims.length ? { trimmed: trims } : {}), ...(aligned.length ? { aligned } : {}) });
        },
        // J and L cuts (w263): the sound's edit at a picture cut moves by
        // `offset` seconds (+: the outgoing sound runs on under the next
        // picture, an L cut; −: the incoming sound starts early, a J cut).
        // Each side's sound goes onto its own audio layer (as Separate
        // Audio does) and that audio edit is rolled; the pictures stay.
        ljCut: async (at, offset) => {
          if (!(typeof at === "number" && Number.isFinite(at)) || !(typeof offset === "number" && Number.isFinite(offset))) fail("pm.timeline.ljCut(at, offset): the picture cut's composition time and seconds to move its sound (+ L cut, − J cut).");
          const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
          const meets = (x, y) => Math.abs(x.end - y.from) < 0.5 / fps;
          const pics = strips().filter((x) => x.assetId && x.type === "video");
          const a = pics.find((x) => Math.abs(x.end - at) < 0.5 / fps && pics.some((y) => meets(x, y)));
          const b = a && pics.find((y) => y.id !== a.id && meets(a, y));
          if (!a || !b) fail(`No picture cut at ${at} s: ljCut moves the sound at a cut between two clips (pm.cuts.list() gives the joins).`);
          const soundOf = (x, edge) => {
            if (x.embeddedAudio && Math.abs((x.speed ?? 1) - 1) > 1e-6) fail(`pm.timeline.ljCut: ${x.name} plays at ${x.speed}× and a retimed clip's sound can't go onto its own layer yet; make the J or L cut first, then change its speed.`);
            if (x.embeddedAudio) return needId(video({ operation: "separate_audio", layerId: x.id }).audioId, "pm.timeline.ljCut");
            const s = strips().find((y) => y.type === "audio" && y.assetId === x.assetId && Math.abs((edge === "out" ? y.end : y.from) - at) < 0.5 / fps);
            return s?.id ?? fail(`${x.name} has no sound at the cut to move.`);
          };
          const outSound = soundOf(a, "out"), inSound = soundOf(b, "in");
          const want = Math.round((at + offset) * fps) / fps;
          await one({ type: "edit_timing", target: outSound, action: "roll", edge: "out", time: want });
          const landed = strips().find((x) => x.id === outSound).end;
          return await withReflow({ picture: Number(at.toFixed(4)), sound: Number(landed.toFixed(4)), kind: landed > at ? "L" : landed < at ? "J" : "cut", audio: [outSound, inSound], ...(Math.abs(landed - want) > 0.5 / fps ? { clamped: true, note: `The media either side holds the sound's cut at ${Number(landed.toFixed(3))} s (asked ${Number(want.toFixed(3))} s).` } : {}) });
        },
        move: async (clips, to) => {
          const ids = list(clips);
          const mine = strips().filter((x) => ids.includes(x.id));
          const { extend, ...place } = isObj(to) ? to : {};
          // Past the composition's end: it grows to hold them (w252: refused
          // "every affected strip must fit"), unless extend: false.
          let extended = null;
          if (mine.length) {
            const first = Math.min(...mine.map((x) => x.from)), last = Math.max(...mine.map((x) => x.end));
            const delta = typeof place.delta === "number" ? place.delta : typeof place.at === "number" ? place.at - first : 0;
            extended = await roomFor(last + delta, { extend });
          }
          call("edit_layer_strips", { operation: "move", layerIds: ids, ...place });
          const r = await withReflow(extended ? { extended } : {});
          return Object.keys(r).length ? r : undefined;
        },
        duplicate: async (clips, to) => {
          // The strips planner's answer rides under `strips` (w263: read at
          // the top, no duplicate ever returned its ids).
          const r = call("edit_layer_strips", { operation: "duplicate", layerIds: [...clips], ...to });
          const ids = r.strips?.layerIds ?? r.layerIds;
          if (!Array.isArray(ids)) fail("pm.timeline.duplicate did not return layer ids.");
          return ids;
        },
        sequence: async (clips, o) => void call("edit_layer_strips", { operation: "sequence", layerIds: [...clips], ...o }),
        align: async (clips, at, edge) => void call("edit_layer_strips", { operation: "align", layerIds: [...clips], at, edge }),
        restack: async (clips, anchor, placement) => void call("edit_layer_strips", { operation: "reorder", layerIds: [...clips], anchorId: anchor, placement }),
        closeGap: async (clips, start, end) => void call("edit_layer_strips", { operation: "close_gap", layerIds: [...clips], start, end }),
        remove: async (clip) => void call("edit_video", { operation: "remove", layerId: clip }),
        separateAudio: async (clip) => needId(video({ operation: "separate_audio", layerId: clip }).audioId, "pm.timeline.separateAudio"),
        ripple: async (o = {}) => control("timeline.ripple", o),
        roll: async (o) => control("timeline.roll", o ?? {}),
        slide: async (o) => control("timeline.slide", o ?? {}),
        link: async (o) => control("timeline.link", o ?? {}),
        unlink: async (o) => control("timeline.unlink", o ?? {}),
      },
      properties: {
        get: async (layerId, path) => (await getLayers(layerId)).properties[path] ?? fail(`Layer "${layerId}" has no property "${path}".`),
        set: async (layerId, path, value, o = {}) =>
          void (await one({ type: "set_property", target: layerId, path, value, ...(o.time !== undefined ? { time: o.time } : {}), ...(o.mode ? { mode: o.mode } : {}), ...(o.ease !== undefined ? { ease: ease(o.ease) } : {}), ...(o.hold !== undefined ? { hold: o.hold } : {}), ...(o.preserveHandEdits !== undefined ? { preserveHandEdits: o.preserveHandEdits } : {}) })),
        expression: async (layerId, path, expression) => {
          await one({ type: "set_expression", target: layerId, path, expression });
          // One that fails leaves the property as it was: say so, don't pass it off as set.
          const { error } = (expression && (await getLayers(layerId)).properties[path]) || {};
          if (error) fail(`The expression ${JSON.stringify(expression)} doesn't work on ${path}, which would keep its old value: ${error}`);
        },
      },
      keyframes: {
        set: async (layerId, path, keys, o) =>
          void (await one({ type: "replace_keyframes", target: layerId, path, keyframes: local(layerId, keys), ...(o?.replace === false ? { replace: false } : {}), ...(o?.preserveHandEdits !== undefined ? { preserveHandEdits: o.preserveHandEdits } : {}) })),
        simplify: async (ids) => {
          const r = await one(ids ? { type: "simplify_keyframes", scope: "layers", targets: [...ids] } : { type: "simplify_keyframes", scope: "project" });
          return { before: r.before ?? 0, after: r.after ?? 0 };
        },
      },
      effects: {
        list: (filter) => {
          let all = REG.effects;
          if (filter?.category) all = all.filter((e) => e.category === filter.category);
          if (filter?.search) {
            const q = filter.search.toLowerCase();
            all = all.filter((e) => [e.id, e.label, e.category, e.description].some((s) => s.toLowerCase().includes(q)));
          }
          return all;
        },
        describe: (id) => effectInfo(id) ?? unknownEffect(id),
        add: async (layerId, effect, params, o) => {
          const info = effectInfo(effect) ?? unknownEffect(effect);
          const { values, inputs } = split(info, params);
          const r = await one({ type: "add_effect", target: layerId, effect, parameters: values, ...(Object.keys(inputs).length ? { inputs } : {}) });
          const h = handle(layerId, needId(r.effectId, "pm.effects.add"), effect);
          if (o?.index !== undefined) await pm.effects.move(h, o.index);
          return h;
        },
        on: async (layerId) => (await pm.layers.get(layerId)).effects,
        get: async (layerId, effect) => {
          effectInfo(effect) ?? unknownEffect(effect);
          return (await pm.layers.get(layerId)).effects.filter((e) => e.effect === effect).map((e) =>
            handle(layerId, e.id, effect, { params: e.params, ...(e.animated ? { animated: e.animated } : {}), enabled: e.enabled }));
        },
        set: async (fx, params, o) => {
          const info = effectInfo(fx.effect) ?? unknownEffect(fx.effect);
          const { values, inputs } = split(info, params);
          if (Object.keys(inputs).length) fail(`Layer, media and path parameters are set when the effect is added; remove and add ${fx.effect} again to change them.`);
          await edit(Object.entries(values).map(([k, value]) => ({ type: "set_property", target: fx.layer, path: `${fx.id}.${k}`, value, ...(o?.time !== undefined ? { time: o.time, mode: "keyframe" } : { mode: "static" }) })));
        },
        remove: async (fx) => {
          const { layer: l, id } = instanceOf(fx);
          await one({ type: "remove_effect", target: l, effect: id });
        },
        enable: async (fx, on) => {
          const { layer: l, id } = instanceOf(fx);
          await one({ type: "set_effect", target: l, effect: id, patch: { enabled: on } });
        },
        move: async (fx, index) => {
          const { layer: l, id } = instanceOf(fx);
          await one({ type: "set_effect", target: l, effect: id, patch: { index } });
        },
      },
      // Layer masks (w263): the kernel's masks (Mask rows in the inspector),
      // placed by a box in fractions of the layer's picture (a video, image
      // or solid) or of the frame (an adjustment, text or any other layer),
      // feathered in composition pixels.
      shapes: (() => {
        // The shape layers named, a group standing for every shape in it in
        // the order the SVG draws them (the bottom one first).
        const shapesIn = async (where, ids) => {
          const all = strips();
          const inside = (id) => {
            const s = all.find((x) => x.id === id) ?? fail(`${where}: no layer ${JSON.stringify(id)}.`);
            return s.type === "group" ? all.filter((x) => x.group === id).reverse().flatMap((x) => inside(x.id)) : s.type === "shape" ? [id] : [];
          };
          const found = [...new Set(list(ids).flatMap(inside))];
          return found.length ? getLayers(found) : fail(`${where}: no shape layer there. pm.shapes.svg(markup) draws some.`);
        };
        const oneShape = async (where, id) => {
          const found = await shapesIn(where, id);
          return found.length === 1 ? found[0] : fail(`${where}: that group holds ${found.length} shapes; name one (art.layers.<id>).`);
        };
        const value = (x) => (isObj(x) && "v" in x ? x.v : x);
        // A new animator on each layer, its numbers set and its lists keyed.
        const animators = async (kind, on) => {
          const first = (v) => (Array.isArray(v) ? v[0]?.value ?? fail(`pm.shapes.animate: keyframes are [{ time, value }, …].`) : v);
          const r = await edit(on.map(({ id, params }) => ({ type: "edit_vector", target: id, action: "addAnimator", patch: { kind, ...Object.fromEntries(Object.entries(params).map(([k, v]) => [k, first(v)])) } })));
          const paths = r.results.map((x) => `sa.${x.data.animatorId}`);
          const keyed = on.flatMap(({ id, start, params }, i) => Object.entries(params).filter(([, v]) => Array.isArray(v)).map(([k, v]) => ({
            type: "replace_keyframes", target: id, path: `${paths[i]}.${k}`, keyframes: v.map((key) => ({ ...key, time: key.time - start })) })));
          if (keyed.length) await edit(keyed);
          return paths;
        };
        return {
          svg: async (markup, o = {}) => {
            const r = await one({ type: "add_svg", svg: markup, ...(o.name ? { name: o.name } : {}), from: o.at ?? 0, ...(o.duration !== undefined ? { duration: o.duration } : {}), ...(o.position ? { position: [...o.position] } : {}), ...(o.scale !== undefined ? { scale: o.scale } : {}) });
            return { group: needId(r.id, "pm.shapes.svg"), layers: r.layers, notes: r.notes };
          },
          draw: async (ids, o = {}) => {
            const drawn = (await shapesIn("pm.shapes.draw", ids)).filter(({ content: c }) => (c.paths?.length ? c.paths.some((p) => value(p.p.strokeWidth) > 0) : c.shape === "line" || value(c.stroke) > 0));
            if (!drawn.length) fail('pm.shapes.draw: no stroke to draw. Give the part one: stroke="#fff" stroke-width="4" in the SVG, { stroke: 4, strokeColor: "#ffffff" } in a shape layer\'s content.');
            const [from, to] = o.reverse ? [100, 0] : [0, 100];
            const spans = drawn.map((l, i) => { const at = (o.at ?? l.start) + i * (o.stagger ?? 0); return [at, at + (o.duration ?? 1)]; });
            await animators("trim", drawn.map((l, i) => ({ id: l.id, start: l.start, params: { end: [{ time: spans[i][0], value: from, ease: o.ease ?? "easeInOut" }, { time: spans[i][1], value: to }] } })));
            // The engine fills an outline once it is whole: ease that in.
            const fills = o.reverse ? [] : drawn.flatMap((l, i) => (l.content.paths ?? []).filter((p) => value(p.p.fillEnabled) !== false && !p.p.fillOpacity?.kf?.length).map((p) => ({
              type: "replace_keyframes", target: l.id, path: `g.${p.id}.fillOpacity`, keyframes: [{ time: spans[i][1] - l.start, value: 0, ease: "easeOut" }, { time: spans[i][1] + 0.3 - l.start, value: value(p.p.fillOpacity) ?? 100 }] })));
            if (fills.length) await edit(fills);
            return drawn.map((l) => l.id);
          },
          morph: async (id, to, o = {}) => {
            const l = await oneShape("pm.shapes.morph", id);
            const d = /^\s*[Mm][\s\d.+-]/.test(to);
            const target = d ? { action: "morphToGeometry", patch: { geometry: to } } : { action: "morphToLayer", patch: { sourceLayerId: (await oneShape("pm.shapes.morph", to)).id } };
            const at = o.at ?? l.start;
            const step = (command) => ({ type: "edit_vector", target: l.id, pathId: l.content.paths?.[0]?.id ?? "path", time: at, ...command });
            await edit([...(l.content.paths?.length ? [] : [step({ action: "convertShape" })]), step({ action: "key" }), step({ ...target, time: at + (o.duration ?? 1) }), step({ action: "setMorph", patch: { ease: o.ease ?? "easeInOut" } })]);
          },
          animate: async (id, kind, params = {}) => {
            const l = await oneShape("pm.shapes.animate", id);
            // Turned about the part's own middle, not the artboard's corner.
            const middle = (axis) => l.properties.find((p) => p.path === `anchor.${axis}`)?.value ?? 0;
            const about = kind === "twist" || kind === "repeater" ? { centerX: middle("x"), centerY: middle("y"), ...(kind === "repeater" ? { x: 0 } : {}) } : {};
            return (await animators(kind, [{ id: l.id, start: l.start, params: { ...about, ...params } }]))[0];
          },
        };
      })(),
      masks: (() => {
        const MODES = ["add", "subtract", "intersect", "difference"];
        const num = (x, d) => (typeof x === "number" ? x : typeof x?.v === "number" ? x.v : d);
        const checkBox = (b, where) => {
          if (!Array.isArray(b) || b.length !== 4 || !b.every((v) => typeof v === "number" && Number.isFinite(v))) fail(`${where}: box is [x0, y0, x1, y1], fractions from the top left (got ${JSON.stringify(b)}).`);
          if (!(b[2] > b[0] && b[3] > b[1])) fail(`${where}: box [x0, y0, x1, y1] needs x1 > x0 and y1 > y0 (got ${JSON.stringify(b)}).`);
          return b;
        };
        // The layer's picture in mask units (layer pixels, the space its
        // masks are drawn in) and composition pixels per mask unit.
        const space = (d) => {
          const c = openComp() ?? { width: 1920, height: 1080 };
          const W = c.width, H = c.height;
          const prop = (path, dflt) => { const p = d.properties.find((x) => x.path === path); return typeof p?.value === "number" ? p.value : dflt; };
          const sx = Math.abs(prop("scale.x", 100)) / 100 || 1, sy = Math.abs(prop("scale.y", prop("scale.x", 100))) / 100 || 1;
          const k = (sx + sy) / 2;
          const content = d.content ?? {};
          if (d.type === "video" || d.type === "image") {
            const [vw, vh] = pictureSize(content, W, H);
            return { x0: -vw / 2, y0: -vh / 2, w: vw, h: vh, k, of: "picture" };
          }
          if (d.type === "solid") return { x0: 0, y0: 0, w: num(content.w, W), h: num(content.h, H), k, of: "picture" };
          // The frame through the layer's own position, anchor and scale.
          const px = prop("position.x", W / 2), py = prop("position.y", H / 2), ax = prop("anchor.x", 0), ay = prop("anchor.y", 0);
          return { x0: (0 - px) / sx + ax, y0: (0 - py) / sy + ay, w: W / sx, h: H / sy, k, of: "frame" };
        };
        const toLocal = (sp, b) => ({ x: sp.x0 + ((b[0] + b[2]) / 2) * sp.w, y: sp.y0 + ((b[1] + b[3]) / 2) * sp.h, w: (b[2] - b[0]) * sp.w, h: (b[3] - b[1]) * sp.h });
        const r4 = (v) => Number(v.toFixed(4));
        const toBox = (sp, x, y, w, h) => [r4((x - w / 2 - sp.x0) / sp.w), r4((y - h / 2 - sp.y0) / sp.h), r4((x + w / 2 - sp.x0) / sp.w), r4((y + h / 2 - sp.y0) / sp.h)];
        const layerOf = async (layer, where) => {
          if (typeof layer !== "string" || !layer) fail(`${where}: give a layer id (pm.layers.list()).`);
          const d = await getLayers(layer);
          if (d.type === "audio") fail(`${where}: ${d.name} is an audio layer; masks are for pictures.`);
          return d;
        };
        const listed = (layer) => (call("get_project_state", { layerId: layer, propertyLimit: 1, keyframeLimit: 0 }).layers?.[0]?.masks ?? []);
        const known = (layer, mask, where) => listed(layer).find((m) => m.id === mask) ?? fail(`${where}: ${layer} has no mask "${mask}". pm.masks.list(layer) lists them.`);
        // The property values a patch sets, in mask units.
        const values = (sp, p, where) => {
          const out = [];
          if (p.box !== undefined) { const l = toLocal(sp, checkBox(p.box, where)); out.push(["x", l.x], ["y", l.y], ["w", l.w], ["h", l.h]); }
          if (p.feather !== undefined) { if (!(typeof p.feather === "number" && p.feather >= 0)) fail(`${where}: feather is composition pixels, 0 or more.`); out.push(["feather", p.feather / sp.k]); }
          if (p.rotation !== undefined) { if (typeof p.rotation !== "number" || !Number.isFinite(p.rotation)) fail(`${where}: rotation is degrees.`); out.push(["rotation", p.rotation]); }
          return out.map(([f, v]) => [f, Number(v.toFixed(4))]);
        };
        const flags = (layer, mask, p, where) => {
          if (p.mode !== undefined && !MODES.includes(p.mode)) fail(`${where}: mode is ${MODES.map((m) => JSON.stringify(m)).join(", ")} (got ${JSON.stringify(p.mode)}).`);
          const patch = {};
          for (const k of ["mode", "inverted", "name", "on"]) if (p[k] !== undefined) patch[k] = p[k];
          return Object.keys(patch).length ? [{ type: "edit_mask", target: layer, action: "set", maskId: mask, patch }] : [];
        };
        const api = {
          add: async (layer, o = {}) => {
            const where = "pm.masks.add";
            const d = await layerOf(layer, where);
            if (o.shape !== undefined && o.shape !== "rect" && o.shape !== "ellipse") fail(`${where}: shape is "rect" or "ellipse" (got ${JSON.stringify(o.shape)}).`);
            const sp = space(d);
            const mask = `K${Math.random().toString(36).slice(2, 9)}`;
            const props = values(sp, { box: o.box ?? [0.25, 0.25, 0.75, 0.75], feather: o.feather ?? 0, rotation: o.rotation }, where);
            await edit([
              { type: "edit_mask", target: layer, action: "add", maskId: mask, shape: o.shape ?? "rect" },
              ...props.map(([f, value]) => ({ type: "set_property", target: layer, path: `m.${mask}.${f}`, value, mode: "static" })),
              ...flags(layer, mask, { mode: o.mode, inverted: o.inverted, name: o.name ?? (o.shape === "ellipse" ? "Ellipse mask" : "Mask") }, where),
            ], "Add Mask");
            return mask;
          },
          list: async (layer) => {
            const d = await layerOf(layer, "pm.masks.list");
            const sp = space(d);
            return listed(layer).map((m) => {
              const v = (f) => d.properties.find((p) => p.path === `m.${m.id}.${f}`);
              const val = (f, dflt) => (typeof v(f)?.value === "number" ? v(f).value : dflt);
              const animated = ["x", "y", "w", "h", "feather", "rotation"].filter((f) => (v(f)?.keyframes ?? []).length);
              const anim = [...new Set(animated.map((f) => (["x", "y", "w", "h"].includes(f) ? "box" : f)))];
              return { id: m.id, name: m.name ?? "", shape: m.shape === "ellipse" ? "ellipse" : "rect", mode: typeof m.mode === "string" ? m.mode : "add", inverted: m.inverted === true, on: m.on !== false,
                box: toBox(sp, val("x", 0), val("y", 0), Math.abs(val("w", 0)), Math.abs(val("h", 0))), feather: Number((val("feather", 0) * sp.k).toFixed(2)), rotation: val("rotation", 0), of: sp.of,
                ...(anim.length ? { animated: anim } : {}), ...(m.hasPath ? { path: true } : {}) };
            });
          },
          set: async (layer, mask, p, o = {}) => {
            const where = "pm.masks.set";
            if (!isObj(p)) fail(`${where}(layer, mask, { box?, feather?, rotation?, mode?, inverted?, name?, on? }, { time? }).`);
            const d = await layerOf(layer, where);
            known(layer, mask, where);
            const sp = space(d);
            const keyed = o.time !== undefined;
            await edit([
              ...values(sp, p, where).map(([f, value]) => ({ type: "set_property", target: layer, path: `m.${mask}.${f}`, value, ...(keyed ? { time: o.time, mode: "keyframe", ...(o.ease !== undefined ? { ease: o.ease } : {}) } : { mode: "static" }) })),
              ...flags(layer, mask, p, where),
            ], "Edit Mask");
          },
          animate: async (layer, mask, keys) => {
            const where = "pm.masks.animate";
            if (!Array.isArray(keys) || keys.length < 2) fail(`${where}(layer, mask, keys): at least two keys { time, box?, feather?, rotation?, ease? }.`);
            const d = await layerOf(layer, where);
            known(layer, mask, where);
            const sp = space(d);
            const tracks = new Map();
            keys.forEach((k, i) => {
              if (!isObj(k) || typeof k.time !== "number") fail(`${where}: key ${i} needs a time (composition seconds).`);
              for (const [f, value] of values(sp, k, `${where} key ${i}`)) {
                if (!tracks.has(f)) tracks.set(f, []);
                tracks.get(f).push({ time: k.time, value, ...(k.ease !== undefined ? { ease: ease(k.ease) } : {}) });
              }
            });
            if (!tracks.size) fail(`${where}: the keys set nothing (give box, feather or rotation).`);
            await edit([...tracks].map(([f, ks]) => ({ type: "replace_keyframes", target: layer, path: `m.${mask}.${f}`, keyframes: local(layer, ks) })), "Animate Mask");
          },
          remove: async (layer, mask) => {
            known(layer, mask, "pm.masks.remove");
            await one({ type: "edit_mask", target: layer, action: "remove", maskId: mask });
          },
          region: async (effect, params, o = {}) => {
            const where = "pm.masks.region";
            effectInfo(effect) ?? unknownEffect(effect);
            const all = strips();
            const over = o.over !== undefined ? all.find((x) => x.id === o.over) ?? fail(`${where}: no layer "${o.over}".`) : null;
            const c = openComp();
            const start = o.start ?? over?.from ?? 0, end = o.end ?? over?.end ?? c?.duration ?? 0;
            if (!(end > start)) fail(`${where}: end (${end}) must come after start (${start}).`);
            const stack = (await pm.layers.list()).map((l) => l.id);
            const index = over ? Math.max(0, stack.indexOf(over.id)) : 0;
            const layer = await pm.layers.add("adjustment", { name: o.name ?? `${effectInfo(effect).label} (masked)`, start, duration: end - start, index });
            const fx = await pm.effects.add(layer, effect, params);
            const mask = await api.add(layer, { shape: o.shape ?? "ellipse", box: o.box, feather: o.feather ?? 0, rotation: o.rotation, inverted: o.inverted, mode: o.mode, name: o.maskName });
            if (o.keys) await api.animate(layer, mask, o.keys);
            return { layer, mask, effect: fx };
          },
        };
        return api;
      })(),
      color: {
        grade: async (clips, o = {}) => grade(clips, o),
        list: () => REG.effects.filter((e) => e.category === "Color" || ["applyColorLut", "colorSpaceTransform", "colorProfileConverter", "hdrCompander"].includes(e.id)),
        lut: async (layerId, file, o) => {
          const imported = call("import_media", { path: file });
          const asset = needId(imported.assetId ?? imported.asset?.id ?? imported.id, `Importing ${file}`);
          return pm.effects.add(layerId, "applyColorLut", { ...(o ?? {}), lut: asset });
        },
        measure: async (target, o = {}) => colorMeasure(target ?? "composition", o),
      },
      transitions: {
        list: () => REG.transitions,
        describe: (id) => transitionInfo(id) ?? unknownTransition(id),
        set: async (clip, edge, transition, o) => {
          transitionInfo(transition) ?? unknownTransition(transition);
          await one({ type: "set_transition", layer: clip, edge, ...(o?.with ? { pairedWith: o.with } : {}), transition: { type: transition, ...(o?.duration !== undefined ? { dur: o.duration } : {}), ...(o?.params ? { p: o.params } : {}) } });
        },
        clear: async (clip, edge) => void (await one({ type: "set_transition", layer: clip, edge, transition: null })),
      },
      presets: {
        list: (kind) => (kind ? REG.presets.filter((p) => p.kind === kind) : REG.presets),
        saved: (kind = "caption") => {
          if (kind !== "caption" && kind !== "graphics") fail(`pm.presets.saved(kind): "caption" or "graphics", not "${kind}".`);
          const h = skillsCall({ op: "house", kind });
          return { project: h.project ?? null, user: h.user ?? null, uses: h.uses ?? null };
        },
        save: (kind, style, o = {}) => {
          if (kind !== "caption" && kind !== "graphics") fail(`pm.presets.save(kind, style): "caption" or "graphics" house styles are saved, not "${kind}".`);
          const scope = o?.scope ?? "user";
          if (scope !== "user" && scope !== "project") fail(`pm.presets.save: scope is "user" or "project", not ${JSON.stringify(scope)}.`);
          const r = skillsCall({ op: "saveHouse", kind, scope, style: style === null ? null : kind === "graphics" ? checkGraphicsStyle(style, "pm.presets.save") : checkCaptionStyle(style, "pm.presets.save") });
          return { kind, scope: r.scope, style: r.style ?? null };
        },
      },
      text: {
        title: async (content, o = {}) => title(content, o),
        retime: (t, o) => retimeTitle(t, o ?? {}),
        stat: async (value, o = {}) => statCard(value, o),
        endCard: async (headline, o = {}) => endCard(headline, o),
        count: async (layer, o = {}) => countUp(layer, o),
        add: async (content, o = {}) => {
          const { name, start, duration, x, y, parent, ...style } = o;
          leadingCheck(style);
          const properties = {};
          if (x !== undefined) properties["position.x"] = x;
          if (y !== undefined) properties["position.y"] = y;
          style.font ??= SYSTEM_FONT;
          style.tracking ??= trackingFor(typeof style.size === "number" ? style.size : 128);
          return pm.layers.add("text", { name: name ?? content.slice(0, 40), ...(start !== undefined ? { start } : {}), ...(duration !== undefined ? { duration } : {}), ...(parent ? { parent } : {}), content: { text: content, ...style }, ...(Object.keys(properties).length ? { properties } : {}) });
        },
        set: async (layerId, patch) => {
          leadingCheck(patch);
          await one({ type: "set_content", target: layerId, patch: { ...patch } });
        },
      },
      captions: {
        generate: async (clips, o) => captionsFrom(clips, o),
        add: async (src, o = {}) => {
          const body = Array.isArray(src) ? { cues: src.map((c) => ({ ...c })) } : { text: src.text, ...(src.format ? { format: src.format } : {}) };
          const r = await one({ type: "add_captions", ...body, ...(o.name ? { name: o.name } : {}), ...(o.style ? { style: typeof o.style === "string" ? { preset: o.style } : o.style } : {}), ...(o.language ? { language: o.language } : {}) });
          const layer = needId(r.id, "pm.captions.add");
          const preset = presetOf(o.style);
          const fade = typeof o?.fade === "number" ? Math.max(0, Math.min(1, o.fade)) : (preset ? CUE_FADE[preset] ?? 0 : 0);
          if (fade > 0) await cueFades(layer, fade).catch(() => null);
          return layer;
        },
        cues: async (layerId) => {
          const out = [];
          let cueOffset = 0;
          for (;;) {
            const r = call("get_project_state", { layerId, cueOffset, cueLimit: 500, propertyLimit: 1 });
            const c = r.layers[0]?.content ?? {};
            out.push(...(c.cues ?? []).map((q) => ({ id: q.id, start: q.start, end: q.end, text: q.text })));
            if (c.nextCueOffset == null) return out;
            cueOffset = c.nextCueOffset;
          }
        },
        style: async (layerId, style) => {
          await one({ type: "edit_captions", target: layerId, op: "style", style: typeof style === "string" ? { preset: style } : style });
          // Cinematic fades each cue in and out; another look takes it off.
          const preset = presetOf(style);
          if (preset !== undefined) {
            const fade = CUE_FADE[preset] ?? 0;
            await cueFades(layerId, fade).catch(() => null);
            const rec = safeStateGet(captionsEditKey());
            if (isObj(rec) && rec.layer === layerId) safeStateSet(captionsEditKey(), { ...rec, fade });
          }
          // A placed layer keeps its placement through a restyle (w242:
          // positions jumped after captions.style): the cue moves are made
          // again for the new band, from the same base.
          const set = placementOf(layerId) ?? (() => { const rec = safeStateGet(captionsEditKey()); return isObj(rec) && rec.layer === layerId && isObj(rec.set) ? rec.set : null; })();
          if (set) await placeCuesByFace(layerId, set).catch(() => null);
          // A new look reads differently over the same picture (w260).
          const protection = isObj(style) && ("shadow" in style || "backplate" in style) ? null : await protectCaptions(layerId).catch(() => null);
          return protection ? { protection } : undefined;
        },
        place: (layerId, o) => placeBand(layerId, o ?? {}),
        protect: (layerId) => protectCaptions(layerId),
        edit: async (layerId, e) => {
          // A cue's text changed by hand stays that cue's (it follows the
          // edit when captions re-flow); only a true respelling is kept as a
          // correction for the next generate (pm.captions.corrections()).
          const fixes = e?.op === "update" && Array.isArray(e.cues) ? e.cues.filter((c) => typeof c?.text === "string" && c.id) : [];
          const before = fixes.length ? new Map((await pm.captions.cues(layerId)).map((c) => [c.id, c])) : new Map();
          await one({ type: "edit_captions", target: layerId, ...e });
          // Faded cues (cinematic) fade on their new times after a merge,
          // split, move or insert (w254 run: the fades stayed on the old ones).
          const fade = safeStateGet(fadeKey(layerId));
          if (fade > 0 && e?.op !== "update") await cueFades(layerId, fade).catch(() => null);
          const learned = {};
          for (const c of fixes) {
            const was = before.get(c.id);
            if (!was || String(was.text).trim() === String(c.text).trim()) continue;
            Object.assign(learned, learnCorrections(was.text, c.text));
            rememberHandEdit(layerId, was, c.text);
          }
          return Object.keys(learned).length ? { corrections: learned } : undefined;
        },
        corrections: Object.assign(async () => ({ ...captionCorrections() }), { remove: async (heard) => forgetCorrections(heard) }),
        fit: async (layerId) => {
          const comp = openComp() ?? fail("No composition is open.");
          const [d] = await getLayers([layerId]);
          if (d?.type !== "captions") fail(`${layerId} is not a captions layer.`);
          const st = captionStyleOf(d);
          const f = captionFit(st, await pm.captions.cues(layerId), comp.width);
          return { fits: f.fits, size: st.size, fitsAt: f.size, column: f.column, longest: cased(f.longest, st), ...(f.worst ? { word: cased(f.worst, st) } : {}) };
        },
        exportText: async (layerId, format, o) => {
          if (o === undefined) {
            const r = call("export_captions", { layerId, format });
            return typeof r === "string" ? r : r.text ?? r.content ?? "";
          }
          // Delivery rules and/or a file the person can open (the export folder).
          const { path, replace, ...rules } = o;
          const r = call("export_captions", { layerId, format, ...(Object.keys(rules).length ? { rules } : {}), ...(path ? { path } : {}), ...(replace ? { replace: true } : {}) });
          return { text: r.text ?? "", cues: r.cues, ...(r.path ? { path: r.path } : {}), ...(r.report ? { report: r.report } : {}), ...(r.note ? { note: r.note } : {}) };
        },
        sentences: async (layerId) => call("export_captions", { layerId, sentences: true }).sentences ?? [],
        translate: async (layerId, language, lines, o = {}) => {
          if (typeof language !== "string" || !language) fail("pm.captions.translate(layer, language, lines): language is a tag such as \"es\" or \"de\".");
          if (!Array.isArray(lines) || !lines.every((l) => typeof l === "string")) fail("pm.captions.translate(layer, language, lines): lines are your translations of pm.captions.sentences(layer), one string per sentence, in order.");
          const { name, style, ...rules } = o;
          const r = call("export_captions", { layerId, translate: lines, ...(Object.keys(rules).length ? { rules } : {}) });
          const [d] = await getLayers([layerId]);
          const id = await pm.captions.add(r.cues, { language, name: name ?? `${d?.name ?? "Captions"} (${language})`, ...(style ? { style } : {}) });
          return { layer: id, cues: r.cues.length, report: r.report };
        },
        segment: async (layerId, rules = {}) => {
          const r = call("export_captions", { layerId, format: "srt", rules, returnCues: true });
          // Cues are kept in the layer's own seconds, as they are read.
          await pm.captions.edit(layerId, { op: "replace", cues: (r.delivered ?? []).map((c) => ({ start: ms(c.start), end: ms(c.end), text: c.text })) });
          return { cues: r.cues, report: r.report };
        },
      },
      media: {
        list: async () => media(),
        understand: async (ids, o = {}) => understand(ids, o),
        dialogue: async (asset, o = {}) => dialogueOf(asset, o),
        locate: async (asset, word) => {
          if (typeof asset !== "string" || !asset || !Number.isInteger(word) || word < 0) fail("pm.media.locate(asset, word): a media asset id and a word index into its dialogue read (pm.media.dialogue).");
          return settled("transcribe_media", { assetId: asset, perceive: "locate", word });
        },
        shots: async (asset) => shotsOf(media().find((m) => m.id === asset) ?? fail(`No media asset "${asset}". pm.media.list() lists them.`)),
        structure: async (asset, o = {}) => {
          if (typeof asset !== "string" || !asset) fail("pm.media.structure(asset): a media asset id (pm.media.list()).");
          return structureOf(asset, o);
        },
        query: async (s, pattern, o = {}) => {
          const { segments } = await pm.media.transcribe(s);
          const re = typeof pattern === "string" ? new RegExp(pattern.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "i") : pattern;
          const n = Math.max(0, o.context ?? 1);
          const line = (g) => g.text.trim();
          return segments.flatMap((g, i) => (g.text.search(re) >= 0 ? [{ start: g.start, end: g.end, text: line(g), before: segments.slice(Math.max(0, i - n), i).map(line), after: segments.slice(i + 1, i + 1 + n).map(line) }] : []));
        },
        add: async (path, o = {}) => {
          if (o.place !== false && !o.sequenceFps && AV.test(path)) {
            const r = call("import_media", { path });
            const asset = needId(r.assetId ?? r.asset?.id ?? r.id, "pm.media.add");
            return { asset, layer: await pm.timeline.insert(asset, { at: o.at ?? 0 }) };
          }
          if (o.place === false) {
            const r = call("import_media", { path });
            return { asset: needId(r.assetId ?? r.asset?.id ?? r.id, "pm.media.add"), layer: null };
          }
          const r = call("import_media_to_timeline", { path, ...(o.at !== undefined ? { at: o.at } : {}), ...(o.svg ? { svgMode: o.svg } : {}), ...(o.sequenceFps ? { sequence: { fps: o.sequenceFps } } : {}) });
          return { asset: needId(r.assetId, "pm.media.add"), layer: r.layerId ?? null };
        },
        // The subject of a clip as a clip of its own, right above it: what
        // goes between the two is behind the subject.
        cutout: async (clip, o = {}) => {
          const at = "pm.media.cutout";
          const all = strips();
          const s = all.find((x) => x.id === clip) ?? fail(`${at}: no layer "${clip}".`);
          const { content } = await getLayers(clip);
          const media = s.assetId ?? content.asset;
          if (!["video", "image"].includes(s.type) || !media) fail(`${at}: ${s.name} is not a video or an image.`);
          if (o.subject !== undefined && !["person", "object"].includes(o.subject)) fail(`${at}: subject is "person" or "object" (default: people, else what stands out).`);
          const behind = [o.behind ?? []].flat();
          const under = behind.map((id) => all.find((x) => x.id === id) ?? fail(`${at}: no layer "${id}" to put behind.`));
          const from = Math.max(s.from, o.start ?? (under.length ? Math.min(...under.map((x) => x.from)) : s.from));
          const to = Math.min(s.end, o.end ?? (under.length ? Math.max(...under.map((x) => x.end)) : s.end));
          if (!(to > from)) fail(`${at}: ${s.name} plays ${s.from}–${s.end} s, outside the time asked.`);
          const plain = (t) => s.sourceIn + (t - s.from) * (s.speed ?? 1);
          // A remapped clip may show any of its media at any time.
          const remapped = (content.timeRemap?.v ?? content.timeRemap) === true;
          const keys = (content.sourceTime?.kf ?? []).map((k) => k.v);
          const shown = s.type === "image" ? [0] : remapped ? (keys.length ? keys : [content.sourceTime?.v ?? content.sourceTime ?? 0]) : [plain(from), plain(to)];
          read.clear();
          const r = JSON.parse(raw("script.cutout", JSON.stringify({
            assetId: media, subject: o.subject ?? "auto", long: o.long === true,
            start: Math.max(0, Math.min(...shown) - 0.1), end: Math.max(...shown) + 0.1,
          })));
          const [layer] = await pm.timeline.duplicate([clip], { at: s.from });
          await edit([
            { type: "set_content", target: layer, patch: { asset: r.assetId } },
            { type: "set_layer", target: layer, patch: { name: `${s.name} cutout` } },
          ], "Cut out subject");
          await pm.timeline.restack([layer], clip, "before");
          if (from > s.from + 1e-3 || to < s.end - 1e-3) await pm.timeline.trim(layer, { start: from, end: to });
          for (const [edge, moved] of [["in", from > s.from + 1e-3], ["out", to < s.end - 1e-3]]) {
            if (moved) await pm.transitions.clear(layer, edge);
          }
          if (behind.length) await pm.timeline.restack(behind, clip, "before");
          return { layer, media: r.assetId, subject: r.subject, coverage: r.coverage, start: from, end: to, ...(r.note ? { note: r.note } : {}) };
        },
        probe: async (s) => probe(await parallel("probe_media", source(s))),
        snapToSentences: (range, ws) => snapSentences(range, ws.map(wordOf)),
        waveform: async (s, o) => {
          // The measurement's limits (api.d.ts WaveformOptions): out-of-range values clamp, and the result says so.
          const opts = { ...(o ?? {}) };
          const clamped = [];
          const clamp = (key, lo, hi) => {
            const v = opts[key];
            if (v === undefined) return;
            if (typeof v !== "number" || !Number.isFinite(v)) fail(`pm.media.waveform: ${key} must be a number, got ${JSON.stringify(v)}.`);
            const c = Math.min(hi, Math.max(lo, v));
            if (c !== v) clamped.push(`${key} ${v} → ${c} (limits ${lo} to ${hi})`);
            opts[key] = c;
          };
          clamp("minSilence", 0.05, 10);
          clamp("silenceThresholdDb", -90, -10);
          const w = wave(await parallel("media_waveform", { ...source(s), image: false, ...opts }));
          return clamped.length ? { ...w, clamped } : w;
        },
        assignSpeaker: async (asset, range, speaker) => {
          const usage = "pm.media.assignSpeaker(asset, [from, to], speaker): words from..to (inclusive, indices into the dialogue read's words) are said by speaker (0, 1, …).";
          if (typeof asset !== "string" || !asset) fail(usage);
          if (!Array.isArray(range) || range.length !== 2 || !range.every((x) => Number.isInteger(x) && x >= 0) || range[1] < range[0]) fail(`${usage} Got range ${JSON.stringify(range)}.`);
          if (!Number.isInteger(speaker) || speaker < 0 || speaker > 7) fail(`${usage} Got speaker ${JSON.stringify(speaker)}.`);
          const ws = await dialogueWords(asset);
          const [a, b] = [ws[range[0]], ws[range[1]]];
          if (!a || !b) fail(`${usage} This media's dialogue read has ${ws.length} words.`);
          const text = ws.slice(range[0], range[1] + 1).map((w) => String(w.text).trim()).join(" ");
          video({ operation: "assign_speaker", assetId: asset, assign: { start: a.start, end: b.end, speaker, text } });
          return { words: range, text, speaker, source: [Number(a.start.toFixed(3)), Number(b.end.toFixed(3))] };
        },
        words: async (s, o = {}) => {
          // One index space (w252: media.words and the dialogue read
          // numbered the same word 154 and 156): the dialogue read's words
          // and indices (the ones pm.media.dialogue lists and tighten's cuts
          // take) unless dialogue: false asks for the raw transcript. A
          // clip's words are its media's, in composition seconds, the
          // ones it plays.
          if (o.dialogue !== false) {
            const args = source(s);
            const clip = args.layerId ? strips().find((x) => x.id === args.layerId) : null;
            const asset = args.assetId ?? clip?.assetId;
            if (o.dialogue === true && !asset) fail("pm.media.words(source, { dialogue: true }) reads a media asset: pass the clip's asset (layer.asset).");
            let d = null;
            try { d = asset ? await dialogueRaw(asset) : null; } catch (e) { if (o.dialogue === true) throw e; d = null; }
            if (d && Array.isArray(d.words) && d.words.length) {
              // Each word with its index first (w232), also in a span.
              let list = d.words.map((w, i) => (typeof w[3] === "number" ? [i, ...tuple(w), w[3]] : [i, ...tuple(w)]));
              if (clip) {
                const speed = clip.speed ?? 1, sIn = clip.sourceIn ?? 0, sOut = clip.sourceOut ?? sIn + clip.duration * speed;
                const toComp = (t) => ms(clip.from + (t - sIn) / speed);
                list = list.filter(([, , a, b]) => b > sIn + 1e-3 && a < sOut - 1e-3).map(([i, text, a, b, ...rest]) => [i, text, toComp(a), toComp(b), ...rest]);
              }
              return list.filter(([, , a, b]) => (o.start === undefined || b > o.start) && (o.end === undefined || a < o.end));
            }
            if (o.dialogue === true) fail("pm.media.words: this media has no dialogue read (no speech).");
          }
          const out = [];
          let cursor;
          // The whole transcript, so a span keeps each word's index.
          for (;;) {
            const r = await settled("transcribe_media", { ...source(s), format: "words", ...(cursor !== undefined ? { cursor } : {}) });
            if (r.status && r.status !== "done" && !r.segments) fail(r.message ?? `Transcription did not finish: ${JSON.stringify(r).slice(0, 300)}`);
            for (const g of r.segments ?? []) for (const w of g.words ?? []) out.push([out.length, ...tuple(w)]);
            if (r.nextCursor == null) break;
            cursor = r.nextCursor;
          }
          return out.filter(([, , a, b]) => (o.start === undefined || b > o.start) && (o.end === undefined || a < o.end));
        },
        transcribe: async (s, o) => {
          const segments = [];
          let cursor;
          let language = null;
          for (;;) {
            const r = await settled("transcribe_media", { ...source(s), format: "words", ...(o ?? {}), ...(cursor !== undefined ? { cursor } : {}) });
            if (r.status && r.status !== "done" && !r.segments) fail(r.message ?? `Transcription did not finish: ${JSON.stringify(r).slice(0, 300)}`);
            language = r.language ?? language;
            segments.push(...(r.segments ?? []).map((g) => ({ start: ms(g.start), end: ms(g.end), text: g.text, words: words([g]) })));
            if (r.nextCursor == null) break;
            cursor = r.nextCursor;
          }
          return { text: segments.map((g) => g.text.trim()).join(" "), words: segments.flatMap((g) => g.words), segments, language };
        },
        wait: async (facets, assets, o) => control("media.wait", { facets, ...(assets !== undefined ? { assets } : {}), ...(o ?? {}) }),
        replace: async (asset, path) => void call("replace_media", { assetId: asset, path }),
        rename: async (asset, name) => void call("manage_media", { operation: "rename", assetIds: [asset], name }),
        remove: async (assets) => void call("manage_media", { operation: "delete", assetIds: [...assets] }),
      },
      audio: {
        // Constant-power crossfade between two clips that meet (w263): up to
        // 0.2 s the mixer's join overlap (both sides play on past the cut by
        // half, equal power); longer, each side's sound on its own audio layer
        // overlapping by `duration`, with equal-power gain keys.
        crossfade: async (a, b, duration = 0.2) => {
          if (!(typeof duration === "number" && duration > 0 && duration <= 10)) fail("pm.audio.crossfade(a, b, duration): seconds, above 0 and at most 10.");
          const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
          const all = strips();
          const A = all.find((x) => x.id === a) ?? fail(`No layer "${a}".`), B = all.find((x) => x.id === b) ?? fail(`No layer "${b}".`);
          const sounds = (x) => x.type === "audio" || (x.type === "video" && x.embeddedAudio);
          for (const x of [A, B]) if (!x.assetId || !sounds(x)) fail(`pm.audio.crossfade: ${x.name} has no sound of its own (separated sound is its own audio layer: crossfade those).`);
          if (Math.abs(A.end - B.from) > 0.5 / fps) fail(`pm.audio.crossfade: ${A.name} ends at ${Number(A.end.toFixed(3))} s and ${B.name} starts at ${Number(B.from.toFixed(3))} s; they must meet (a crossfade plays across their cut).`);
          const at = B.from;
          if (duration <= 0.2 + 1e-9) {
            const key = (x, edge) => (x.type === "audio" ? `overlap${edge}` : `audioOverlap${edge}`);
            await edit([
              { type: "set_content", target: A.id, patch: { [key(A, "Out")]: duration } },
              { type: "set_content", target: B.id, patch: { [key(B, "In")]: duration } },
            ], "Crossfade");
            return { at: Number(at.toFixed(4)), duration, how: "join overlap", clips: [A.id, B.id] };
          }
          // Longer: the sounds overlap on audio layers.
          for (const x of [A, B]) if (x.type === "video" && Math.abs((x.speed ?? 1) - 1) > 1e-6) fail(`pm.audio.crossfade: ${x.name} plays at ${x.speed}×; a crossfade longer than 0.2 s puts each sound on its own layer, which a retimed clip can't do yet (0.2 s or less works).`);
          const own = (x) => (x.type === "audio" ? x.id : needId(video({ operation: "separate_audio", layerId: x.id }).audioId, "pm.audio.crossfade"));
          const sa = own(A), sb = own(B);
          const half = Math.round((duration / 2) * fps) / fps;
          const t0 = at - half, t1 = at + half;
          const ra = video({ operation: "trim", layerId: sa, start: strips().find((x) => x.id === sa).from, end: t1 });
          const rb = video({ operation: "trim", layerId: sb, start: t0, end: strips().find((x) => x.id === sb).end });
          const [na, nb] = [strips().find((x) => x.id === sa), strips().find((x) => x.id === sb)];
          if (ra.clamped || rb.clamped || na.end < t1 - 0.5 / fps || nb.from > t0 + 0.5 / fps) fail(`pm.audio.crossfade: the media has no ${Number(half.toFixed(3))} s to play on past the cut on ${ra.clamped || na.end < t1 - 0.5 / fps ? A.name : B.name}'s side (a crossfade needs handles); try a shorter one (0.2 s needs none).`);
          const gains = await getLayers([sa, sb]);
          // Equal-power ramps scaled by the level each side already has at
          // the cut; the clip's other gain keys are kept.
          const gainOf = (d) => d.properties.find((p) => p.path === "c.gain");
          const levelAt = (g, t) => {
            const ks = (g?.keyframes ?? []).slice().sort((x, y) => x.time - y.time);
            if (!ks.length) return typeof g?.value === "number" ? g.value : 1;
            if (t <= ks[0].time) return ks[0].value;
            for (let i = 1; i < ks.length; i++) if (t <= ks[i].time) return ks[i - 1].value + ((t - ks[i - 1].time) / (ks[i].time - ks[i - 1].time)) * (ks[i].value - ks[i - 1].value);
            return ks.at(-1).value;
          };
          const N = 8, curve = (x) => Math.sin((x * Math.PI) / 2);
          const keys = (d, up) => {
            const g = gainOf(d), base = levelAt(g, up ? t1 : t0);
            const ramp = Array.from({ length: N + 1 }, (_, i) => ({ time: t0 + (i / N) * (t1 - t0), value: Number((base * curve(up ? i / N : 1 - i / N)).toFixed(5)) }));
            const kept = (g?.keyframes ?? []).filter((k) => k.time < t0 - 1e-6 || k.time > t1 + 1e-6);
            return [...kept, ...ramp].sort((x, y) => x.time - y.time).map((k) => ({ time: Number(k.time.toFixed(6)), value: k.value }));
          };
          await edit([
            { type: "replace_keyframes", target: sa, path: "c.gain", keyframes: local(sa, keys(gains[0], false)) },
            { type: "replace_keyframes", target: sb, path: "c.gain", keyframes: local(sb, keys(gains[1], true)) },
          ], "Crossfade");
          return { at: Number(at.toFixed(4)), duration: Number((t1 - t0).toFixed(4)), how: "overlapping audio layers, equal-power gain keys", clips: [A.id, B.id], audio: [sa, sb] };
        },
        bed: async (music, o = {}) => bed(music, o),
        duck: async (music, o = {}) => duck(music, o),
        mixLoudness: async (o = {}) => mixLoudness(o),
        evenSpeakers: async (clips, o) => evenSpeakers(clips, o),
        set: async (clips, o) => {
          for (const layerId of list(clips)) call("edit_video", { operation: "audio", layerId, ...o });
        },
        loudness: (s) => pm.media.waveform(s),
        effects: {
          list: (filter) => (filter?.category ? REG.audioEffects.filter((e) => e.category === filter.category) : REG.audioEffects),
          describe: (id) => audioInfo(audioType(id)),
          add: async (target, effect, params, o) => audioFxAdd(target, effect, params, o),
          on: async (target) => audioFxOn(target),
          get: async (fx) => audioFxGet(fx),
          set: async (fx, params, o) => audioFxSet(fx, params, o),
          enable: async (fx, on) => audioFxPatch(fx, { enabled: on !== false }),
          move: async (fx, index) => audioFxPatch(fx, { index }),
          remove: async (fx) => audioFxRemove(fx),
        },
        enhance: async (clips, o = {}) => enhance(clips, o),
        presets: audioPresets,
        align: async (a, b, o = {}) => {
          if (o.search !== undefined && !(typeof o.search === "number" && o.search > 0)) fail(`pm.audio.align: search is the largest offset to try, in seconds (a positive number); got ${JSON.stringify(o.search)}.`);
          return parallel("media_waveform", { ...source(a), image: false, ...windowArgs(o), align: { ...source(b), ...(o.search ? { search: o.search } : {}) } });
        },
        beats: async (s, o = {}) => {
          if (o.tempo !== undefined && !(typeof o.tempo === "number" && o.tempo >= 30 && o.tempo <= 300)) fail(`pm.audio.beats: tempo is the beats per minute to prefer (30–300); got ${JSON.stringify(o.tempo)}.`);
          const r = await parallel("media_waveform", { ...source(s), image: false, ...windowArgs(o), beats: o.tempo ? { tempo: o.tempo } : true });
          return { ...r, onsets: (r.onsets ?? []).map(([time, strength]) => ({ time, strength })) };
        },
      },
      look: {
        frames: async (times, o = {}) => {
          if (o.overlay !== undefined && o.overlay !== false && o.overlay !== "safe" && o.overlay !== "captions") fail(`pm.look.frames overlay is "safe" (the platform's safe zone) or "captions" (that, each captions band, and the faces and insets captions keep clear of); got ${JSON.stringify(o.overlay)}.`);
          // A preview overlay (w230): tinted boxes laid over the frames while
          // they render, then taken off again.
          const overlay = o.overlay ? await previewOverlay(o.overlay, times) : null;
          try {
            const frames = await renderLook(times, o);
            // Relabelled frames stay frames pm.show takes (same image).
            return overlay ? frames.map((f) => { const g = Object.freeze({ ...f, label: `${f.label} with ${overlay.legend}` }); frameIds.set(g, frameIds.get(f)); return g; }) : frames;
          } finally {
            if (overlay?.ids.length) await pm.layers.remove(overlay.ids);
          }
        },
        join: async (where, o = {}) => {
          let at = where;
          if (typeof where === "string") at = ((call("get_timeline", { limit: 1, cuts: true }).cuts ?? []).find((x) => isCut(x, where)) ?? fail(`No cut "${where}". pm.cuts.list() lists them.`)).time;
          if (typeof at !== "number" || !Number.isFinite(at)) fail("pm.look.join(at | cutId, { listen? }): a join's composition time, or a cut id from pm.cuts.list().");
          const read = await settled("transcribe_media", { perceive: "joins", compositionId: currentCompId(), ...(o.listen !== false ? { listen: true, at: [at] } : {}) });
          const j = [...(read.joins ?? [])].sort((a, b) => Math.abs(a.at - at) - Math.abs(b.at - at))[0];
          if (!j || Math.abs(j.at - at) > 0.5) fail(`No join within 0.5 s of ${at} s${j ? ` (the nearest is at ${j.at} s)` : ""}. pm.cuts.list() gives each cut's time.`);
          return await joinCard(j);
        },
        sheet: async (of, o = {}) => {
          const target = of === "composition" ? { target: "composition" } : source(of);
          // At most 10 columns (w252: 12 failed the whole script).
          const capped = typeof o.columns === "number" && o.columns > 10;
          const args = { ...o, ...(typeof o.columns === "number" ? { columns: Math.max(1, Math.min(10, Math.round(o.columns))) } : {}), ...(typeof o.count === "number" ? { count: Math.max(1, Math.min(48, Math.round(o.count))) } : {}) };
          const r = call("media_contact_sheet", { ...target, ...args });
          const cells = (r.cells ?? []).map((c) => c.time);
          const span = cells.length ? ` (${cells[0]}–${cells[cells.length - 1]} s, each cell stamped with its time)` : "";
          return framesOf(r, () => ({ label: `${of === "composition" ? "contact sheet of the composition" : "contact sheet"}${span}${capped ? `; ${o.columns} columns brought down to 10` : ""}`, time: null }))[0] ?? fail("The contact sheet came back without an image.");
        },
        source: async (of, times, o = {}) => {
          // sample_media_frames takes eight times a call: more go in batches (w227).
          const out = [];
          for (let i = 0; i < times.length || (i === 0 && !times.length); i += 8) {
            const batch = times.slice(i, i + 8);
            const r = call("sample_media_frames", { ...source(of), times: [...batch], ...(o.quality ? { quality: o.quality } : {}) });
            const f = r.frames ?? [];
            out.push(...framesOf(r, (j) => ({ label: `source frame at ${f[j]?.time ?? batch[j]} s`, time: f[j]?.time ?? batch[j] })));
          }
          return out;
        },
      },
      model,
      scene,
      geometry: makeGeometry((args) => run("edit_3d", args)),
      comments: {
        list: async (o = {}) => {
          const pick = (key, allowed, base) => {
            const v = o[key] ?? base;
            if (!allowed.includes(v)) fail(`pm.comments.list: ${key} is one of ${allowed.map((a) => JSON.stringify(a)).join(", ")}; got ${JSON.stringify(v)}.`);
            return v;
          };
          const whole = (key, base, least, most) => {
            const v = o[key] ?? base;
            if (!Number.isInteger(v) || v < least) fail(`pm.comments.list: ${key} is a whole number from ${least}; got ${JSON.stringify(v)}.`);
            return Math.min(v, most);
          };
          const status = pick("status", ["open", "resolved", "all"], "open");
          const sort = pick("sort", ["time", "createdAt", "updatedAt"], "time");
          const sign = pick("direction", ["asc", "desc"], "asc") === "desc" ? -1 : 1;
          const participant = o.participant === undefined ? null : pick("participant", ["user", "agent"], "user");
          const [limit, offset, shown] = [whole("limit", 50, 1, 200), whole("offset", 0, 0, Infinity), whole("previewLength", 240, 20, 1000)];
          const search = String(o.search ?? "").trim().toLowerCase();
          const threads = commentThreads().filter((t) =>
            (status === "all" || t.status === status)
            && (o.composition === undefined || t.composition.id === o.composition)
            && (o.layer === undefined || t.layer?.id === o.layer)
            && (!participant || t.messages.some((m) => m.author === participant))
            && (!search || t.messages.some((m) => `${m.name}\n${m.text}`.toLowerCase().includes(search))));
          // Playing order within each composition, compositions as first commented on.
          const comps = [...new Set(threads.map((t) => t.composition.id))];
          const place = (t) => comps.indexOf(t.composition.id);
          threads.sort((a, b) => sign * (sort === "time" ? place(a) - place(b) || a.time - b.time : Date.parse(a[sort]) - Date.parse(b[sort])));
          const page = threads.slice(offset, offset + limit).map(({ messages, resolvedBy, ...pin }) => {
            const text = messages[0]?.text ?? "";
            return { ...pin, author: messages[0]?.author ?? "user", preview: text.length > shown ? `${text.slice(0, shown - 1)}…` : text, replies: Math.max(0, messages.length - 1) };
          });
          return { threads: page, total: threads.length, nextOffset: offset + page.length < threads.length ? offset + page.length : null };
        },
        get: async (id) => commentThread(id),
        reply: async (id, text) => {
          if (typeof text !== "string" || !text.trim()) fail("pm.comments.reply(id, text): the reply needs some text.");
          await one({ type: "reply_comment", comment: commentThread(id).id, text });
        },
        setStatus: async (id, status) => {
          if (status !== "open" && status !== "resolved") fail(`pm.comments.setStatus: status is "resolved" or "open"; got ${JSON.stringify(status)}.`);
          await one({ type: "set_comment_status", comment: commentThread(id).id, status });
        },
      },
      scene3d: {
        get: () => run("get_3d_scene", {}),
        edit: (args) => run("edit_3d", args),
        extrude: (layer, options) => extrude(layer, options ?? {}),
      },
      exports: {
        video: async (o = {}) => {
          // `path`: the file's name (and format, from .mp4/.mov/.webm); files
          // land in the project's export folder, which `path` in the result
          // gives in full.
          const { composition, path, readback, captionRules, ...rest } = o;
          if (path !== undefined) {
            if (typeof path !== "string" || !path.trim()) fail("pm.exports.video({ path }): a file name such as \"Reel 1.mp4\".");
            const m = /^(.*?)(?:\.(mp4|mov|webm|gif|wav|m4a|mp3|png|jpe?g))?$/i.exec(path.trim().split("/").pop());
            if (m[1] && rest.name === undefined) rest.name = m[1].slice(0, 120);
            if (m[2] && rest.format === undefined) rest.format = { mp4: "mp4", mov: "prores", webm: "webm", gif: "gif", wav: "wav", m4a: "m4a", mp3: "mp3", png: "png", jpg: "jpeg", jpeg: "jpeg" }[m[2].toLowerCase()];
          }
          // Caption files re-cut to delivery rules: written beside the file
          // by export_captions once it exists.
          const sidecar = captionRules && rest.captionsSidecar && rest.captionsSidecar !== "none" ? rest.captionsSidecar : null;
          if (sidecar) delete rest.captionsSidecar;
          // wait: false (or background: true) starts it and returns its jobId at once (w242: exports
          // took 100–150 s with nothing to show); pm.exports.status(jobId)
          // reads how far it got and, once done, its file.
          const { wait, background, ...args } = rest;
          if (wait === false || background === true) {
            const started = call("export_video", { ...(composition ? { ...args, compositionId: composition } : args), background: true });
            return { ...started, status: started.status ?? "running", path: started.path ?? started.file ?? null };
          }
          let r = call("export_video", composition ? { ...args, compositionId: composition } : args);
          let said = -1;
          while (r.status === "running" && r.jobId) {
            exportProgress(r, said, (n) => { said = n; });
            r = call("export_video", { jobId: r.jobId });
          }
          const out = r.path ?? r.file ?? null;
          const asked = typeof path === "string" && path.includes("/") ? path.trim() : null;
          // The words heard back from the file are kept out unless asked
          // (readback: true): ok, blocking and findings say what matters.
          if (!readback && r.verified?.words?.text !== undefined) r = { ...r, verified: { ...r.verified, words: (({ text, ...w }) => w)(r.verified.words) } };
          let captionFiles;
          if (sidecar && out) {
            const stem = out.split("/").pop().replace(/\.[^.]+$/, "");
            const layers = strips(composition).filter((x) => x.type === "captions");
            captionFiles = layers.map((x, i) => {
              const c = call("export_captions", { layerId: x.id, format: sidecar, rules: captionRules, path: `${stem}${layers.length > 1 ? `.${i + 1}` : ""}.${sidecar}`, replace: o.replace === true });
              return { layer: x.id, path: c.path, report: c.report ?? null };
            });
          }
          return { ...r, status: r.status ?? "done", path: out, ...(captionFiles ? { captionFiles } : {}), ...(asked && out && asked !== out ? { note: `Exports are written to the project's export folder: the file is ${out} (asked ${asked}).` } : {}) };
        },
        status: async (jobId) => {
          if (jobId === undefined) return run("export_status", {});
          if (typeof jobId !== "string" || !jobId) fail("pm.exports.status(jobId): the jobId pm.exports.video({ wait: false }) returned.");
          const r = call("export_video", { jobId });
          return { ...r, status: r.status ?? "done", path: r.path ?? r.file ?? null };
        },
        project: (o) => run("export_project", o ?? {}),
      },
      sharing: {
        status: () => run("project_history", { op: "status" }),
        versions: (o) => run("project_history", { op: "versions", ...(o ?? {}) }),
        pull: (o) => run("pull_project", o ?? {}),
        push: (o) => run("push_project", o ?? {}),
        restore: (version, o) => run("restore_version", { version, ...(o ?? {}) }),
        branches: () => run("project_history", { op: "branches" }),
        changes: (from, to) => run("project_history", { op: "changes", from, ...(to ? { to } : {}) }),
        newBranch: (name, o) => run("change_branch", { op: "new", name, ...(o ?? {}) }),
        switchTo: (branch) => run("change_branch", { op: "switch", branch }),
        merge: (branch, o) => run("change_branch", { op: "merge", ...(branch ? { branch } : {}), ...(o ?? {}) }),
        nameVersion: (version, name) => run("name_version", { version, ...(name ? { name } : {}) }),
        guestChanges: () => run("project_history", { op: "guestChanges" }),
        workspaces: () => run("list_workspaces", {}),
        workspace: (workspace) => run("list_workspaces", { workspace: workspace ?? "" }),
        ask: (request) => run("ask_person", request ?? {}),
        library: (o) => run("library_sync", o ?? {}),
      },
      commands: {
        list: async (query) => {
          const r = call("list_commands", query ? { query } : {});
          return (r.commands ?? []).map((c) => ({ id: c.command, title: c.label ?? c.command, menu: c.menu ?? "", keys: c.keys ?? [], enabled: c.enabled !== false, checked: !!c.checked, args: c.args ?? [] }));
        },
        run: (id, args) => run("run_command", { command: id, ...(args ? { args: [...args] } : {}) }),
      },
      extensions: {
        staging: async () => control("extensions.staging", {}),
        write: async (files) => {
          const entries = Object.entries(files ?? {});
          if (!entries.length) fail("pm.extensions.write takes { \"<extension id>/<file>\": \"its text\" }.");
          return extensionFiles("write", entries.map(([path, content]) => [path, { text: typeof content === "string" ? content : JSON.stringify(content, null, 2) }]));
        },
        edit: async (files, edits) => {
          const entries = typeof files === "string" ? [[files, edits]] : Object.entries(files ?? {});
          if (!entries.length || entries.some(([, list]) => !list || typeof list !== "object")) fail("pm.extensions.edit takes (path, edits) or { path: edits }, each edit { find, replace }, { part, replace }, { import } or { end }.");
          return extensionFiles("edit", entries.map(([path, list]) => [path, { edits: Array.isArray(list) ? [...list] : [list] }]));
        },
        read: async (path, parts) => control("extensions.files.read", { path, ...(parts === undefined ? {} : { parts: Array.isArray(parts) && !(parts.length === 2 && parts.every((n) => typeof n === "number")) ? [...parts] : [parts] }) }).text,
        outline: async (path) => control("extensions.files.map", { path }).text,
        search: async (path, text) => control("extensions.files.search", { path, text }).text,
        files: async (extension) => control("extensions.files.list", extension ? { path: extension } : {}).items.map((f) => f.path),
        validateEffect: (definition) => run("validate_effect", { definition }),
        updateSvg: async (l) => void call("update_svg_from_file", { layerId: l }),
        publish: async (a) => {
          const list = a === undefined || a === null ? [] : typeof a === "string" ? [a] : Array.isArray(a) ? [...a] : a.extensions ?? [a];
          const { changes, drafts } = control("extensions.files.changes", { extensions: list });
          const waiting = drafts.length ? { drafts } : {};
          if (!changes.length) return { published: [], ...waiting, note: "Already published with these files: nothing to change." };
          return { ...publishedBriefly(call("publish_extensions", { extensions: changes }), changes), ...waiting };
        },
        fork: (a) => run("fork_builtin_extension", a),
        rebase: (a) => run("stage_fork_rebase", a),
        store: {
          search: (a) => run("store_search", typeof a === "string" ? { query: a } : a),
          info: (a) => run("store_extension", a),
          source: (a) => run("store_source", a),
          installed: () => run("store_library", {}),
          install: (a) => run("store_install", a),
          update: (a) => run("store_update", a),
          uninstall: (a) => run("store_uninstall", a),
          preparePublish: (a) => run("store_publish_prepare", a),
          publish: (a) => run("store_publish", a),
        },
      },
      panels: {
        layout: () => run("get_panel_layout", {}),
        setLayout: (a) => run("set_panel_layout", a),
        open: (a) => run("open_panel", a),
        state: (a) => run("get_panel_state", a),
        interact: (a) => run("interact_panel", a),
        pointer: (a) => run("computer_use_panel", a),
        begin: (a) => run("panel_begin", a),
        build: (a) => run("panel_build", a),
        workspace: () => run("get_workspace_state", {}),
        inspectWorkspace: (a) => run("inspect_creative_workspace", a),
        inspectExtension: (a) => run("inspect_creative_extension", a),
        slots: async () => control("panels.slots", {}),
        listRegistered: async () => control("panels.listRegistered", {}),
        replace: async (builtinId, replacementId) => control("panels.replace", { builtinId, replacementId }),
        restore: async (builtinId) => control("panels.restore", { builtinId }),
        inspectTree: async (panelId, opts) => control("panels.inspectTree", { panelId, ...(opts ?? {}) }),
      },
      tools: {
        get: async () => control("tools.get", {}),
        set: async (tool, o) => control("tools.set", { tool, ...(o ?? {}) }),
        list: async () => control("tools.list", {}),
        getDefaults: async (tool) => control("tools.getDefaults", tool ? { tool } : {}),
        setDefaults: async (tool, patch) => control("tools.setDefaults", { tool, patch }),
      },
      layout: {
        get: async () => control("layout.get", {}),
        set: async (spec) => control("layout.set", { spec }),
        movePanel: async (id, target) => control("layout.movePanel", { id, target }),
        tabWith: async (id, targetId, index) => control("layout.tabWith", { id, targetId, ...(index !== undefined ? { index } : {}) }),
        setSizes: async (a, b) => Array.isArray(b) ? control("layout.setSizes", { dockId: a, sizes: b }) : control("layout.setSizes", { sizesByDock: a }),
        collapse: async (id, collapsed) => control("layout.collapse", { id, collapsed }),
        maximize: async (id) => control("layout.maximize", { id }),
        open: async (id) => control("layout.open", { id }),
        close: async (id) => control("layout.close", { id }),
        popout: async (id, rect) => control("layout.popout", { id, ...(rect ? { rect } : {}) }),
        dockFloating: async (id, dockId) => control("layout.dockFloating", { id, ...(dockId ? { dockId } : {}) }),
      },
      layouts: {
        list: async () => control("workspace.list", {}),
        get: async (id) => control("workspace.get", id ? { id } : {}),
        activate: async (id) => control("workspace.activate", { id }),
        create: async (spec) => control("workspace.create", { spec }),
        update: async (id, patch) => control("workspace.update", { id, patch }),
        rename: async (id, newName) => control("workspace.rename", { id, newName }),
        duplicate: async (id, newName) => control("workspace.duplicate", { id, ...(newName !== undefined ? { newName } : {}) }),
        delete: async (id) => control("workspace.delete", { id }),
        reset: async (id) => control("workspace.reset", id ? { id } : {}),
        exportJson: async (id) => control("workspace.exportJson", id ? { id } : {}),
        importJson: async (json, activate) => control("workspace.importJson", { json, ...(activate !== undefined ? { activate } : {}) }),
        export: async (id) => control("workspace.export", id ? { id } : {}),
        import: async (json, activate) => control("workspace.import", { json, ...(activate !== undefined ? { activate } : {}) }),
      },
      theme: {
        get: async () => control("theme.get", {}),
        setMode: async (mode) => control("theme.setMode", { mode }),
        patch: async (tokens, o) => control("theme.patch", { tokens, ...(o ?? {}) }),
        applyCss: async (css) => control("theme.applyCss", { css }),
        reset: async (keys) => control("theme.reset", keys ? { keys: [...keys] } : {}),
      },
      chrome: {
        toolbar: {
          get: async () => control("chrome.toolbar.get", {}),
          set: async (patch) => control("chrome.toolbar.set", { patch: patch ?? {} }),
        },
        strings: {
          get: async () => control("chrome.strings.get", {}),
          set: async (strings) => control("chrome.strings.set", { strings }),
          clear: async () => control("chrome.strings.clear", {}),
        },
        // The Home button, the project name and its menu, and the Settings
        // gear's glass: shortcuts over chrome.toolbar (one setting each).
        home: {
          get: async () => (await control("chrome.toolbar.get", {})).home ?? {},
          set: async (patch) => (await control("chrome.toolbar.set", { patch: { home: patch ?? {} } })).home ?? {},
          reset: async () => (await control("chrome.toolbar.set", { patch: { home: null } })).home ?? {},
        },
        projectTitle: {
          get: async () => (await control("chrome.toolbar.get", {})).projectTitle ?? {},
          set: async (patch) => (await control("chrome.toolbar.set", { patch: { projectTitle: patch ?? {} } })).projectTitle ?? {},
          reset: async () => (await control("chrome.toolbar.set", { patch: { projectTitle: null } })).projectTitle ?? {},
        },
        projectMenu: {
          get: async () => (await control("chrome.toolbar.get", {})).projectMenu ?? {},
          set: async (patch) => (await control("chrome.toolbar.set", { patch: { projectMenu: patch ?? {} } })).projectMenu ?? {},
          reset: async () => (await control("chrome.toolbar.set", { patch: { projectMenu: null } })).projectMenu ?? {},
        },
        settingsButton: {
          get: async () => (await control("chrome.toolbar.get", {})).settings ?? {},
          set: async (patch) => (await control("chrome.toolbar.set", { patch: { settings: patch ?? {} } })).settings ?? {},
        },
        panelHeaders: {
          get: async () => control("chrome.panelHeaders.get", {}),
          set: async (panelId, patch) => control("chrome.panelHeaders.set", { panelId, patch }),
          clear: async (panelId) => control("chrome.panelHeaders.clear", panelId ? { panelId } : {}),
        },
        name: {
          set: async (name) => control("chrome.name.set", { name }),
        },
        tweaks: {
          list: async () => control("interfaceMod.tweaks.list", {}),
          mount: async (name, target, spec) => control("interfaceMod.tweaks.mount", { name, target, spec }),
        },
        interfaces: {
          list: async () => control("interfaceMod.list", {}),
          use: async (name, options) => control("interfaceMod.use", { ...options, name: name ?? null }),
        },
        window: {
          get: async () => control("chrome.window.get", {}),
          set: async (patch) => control("chrome.window.set", { patch }),
        },
        statusBar: {
          get: async () => control("chrome.statusBar.get", {}),
          set: async (patch) => control("chrome.statusBar.set", { patch }),
        },
        timeline: {
          get: async () => control("chrome.timeline.get", {}),
          set: async (patch) => control("chrome.timeline.set", { patch }),
        },
      },
      keymap: {
        get: async () => control("keymap.get", {}),
        bind: async (spec) => control("keymap.bind", spec),
        unbind: async (spec) => control("keymap.unbind", spec),
        conflicts: async () => control("keymap.conflicts", {}),
        set: async (keymap) => control("keymap.set", { keymap }),
      },
      viewport: {
        get: async () => control("viewport.get", {}),
        set: async (patch) => control("viewport.set", { patch }),
      },
      timelineUi: {
        get: async () => control("timelineUi.get", {}),
        set: async (patch) => control("timelineUi.set", { patch }),
      },
      fonts: {
        list: async () => control("fonts.list", {}),
        measure: async (spec) => control("fonts.measure", spec),
      },
      controls: {
        inventory: async () => control("controls.inventory", {}),
        get: async (target) => control("controls.get", target !== undefined ? { target } : {}),
        set: async (target, style) => control("controls.set", { target, style }),
        setMany: async (styles) => control("controls.setMany", { styles }),
        mount: async (target, spec, mode) => control("controls.mount", { target, spec, ...(mode !== undefined ? { mode } : {}) }),
        unmount: async (target) => control("controls.unmount", { target }),
        reset: async (target) => control("controls.reset", target !== undefined ? { target } : {}),
      },
      agentTools: {
        list: async () => control("agentTools.list", {}),
        call: async (name, args) => control("agentTools.call", { name, args: args ?? [] }),
      },
      ui: (() => {
        const layout = () => call("get_panel_layout", {});
        const docked = (l) => {
          const at = new Map();
          for (const d of l.docks ?? []) (d.panels ?? []).forEach((p, index) => at.set(p.id, { id: d.id, index, collapsed: !!p.collapsed }));
          return at;
        };
        const surfaces = async () => {
          const l = layout();
          const at = docked(l);
          const commands = uiCommands(call);
          const of = (id) => commands.map((c) => c.command).filter((c, i, all) => UI_COMMAND_SURFACE(c) === id && all.indexOf(c) === i);
          // Settings is listed once, as data (its panel is reserved).
          const panels = (l.registeredPanels ?? []).filter((p) => p.id !== "status-bar" && !UI_CHROME.some(([id]) => id === p.id)).map((p) => {
            const where = at.get(p.id);
            const fork = UI_FORKS.includes(p.id) ? p.id : null;
            const settings = p.id === "settings";
            const notes = [];
            const has = l.window === p.id;
            if (has) notes.push("It has the whole window (pm.chrome.window).");
            else if (l.window && where) notes.push(`Behind ${l.window}, which has the whole window.`);
            if (settings) notes.push("Settings is reserved for Powermove: it can't be forked, replaced or placed by an agent.");
            else if (!fork) notes.push(UI_NATIVE.includes(p.id)
              ? "A native panel with no shipped extension source: build a replacement panel beside it, or extend it through its slots and header."
              : "An extension panel: change it by editing its extension in the staging folder and publishing it (built-in panels fork; extensions are already yours to edit).");
            return {
              id: p.id, kind: "panel", title: p.title ?? p.id,
              state: has ? "shown" : where ? (where.collapsed || l.window ? "collapsed" : "shown") : "closed",
              dock: where ? { id: where.id, index: where.index } : null,
              commands: of(p.id),
              can: { read: true, act: true, place: !settings, fork: !!fork, extend: !settings },
              fork, extend: settings ? UI_EXTEND.settings : UI_PANEL_EXTEND(p.id), notes,
            };
          });
          const chrome = UI_CHROME.map(([id, kind, title, can, notes]) => ({
            id, kind, title, state: "live", dock: null,
            commands: id === "commands" || id === "menus" ? [] : of(id),
            can: { ...can }, fork: kind === "screen" || id === "toolbar" ? id : id === "statusBar" ? "status-bar" : null, extend: UI_EXTEND[id], notes: [...notes],
          }));
          return [...panels, ...chrome];
        };
        const keymap = () => {
          const stored = uiCall({ op: "keymap" });
          const rows = uiCommands(call).filter((c) => (c.keys ?? []).length).map((c) => ({ command: c.command, args: c.args ?? [], label: c.label ?? c.command, keys: c.keys }));
          return { preset: stored.keymap.preset, own: stored.keymap.bindings ?? [], commands: rows };
        };
        const bind = async (keys, command, args) => {
          if (typeof command !== "string" || !command) fail("pm.ui.bind(keys, command): name a command id from pm.ui.read(\"commands\").");
          const list = (typeof keys === "string" ? [keys] : [...(keys ?? [])]).map((k) => String(k).trim()).filter(Boolean);
          const a = [...(args ?? [])];
          const stored = uiCall({ op: "keymap" }).keymap;
          const same = (b) => b.command === command && JSON.stringify(b.args ?? []) === JSON.stringify(a);
          // A key held by another of the person's own bindings moves here.
          const others = (stored.bindings ?? []).filter((b) => !same(b)).map((b) => ({ ...b, keys: (b.keys ?? []).filter((k) => !list.some((n) => uiNorm(n) === uiNorm(k))) }));
          const value = { preset: stored.preset, bindings: [...others, { command, args: a, keys: list }] };
          const r = call("run_command", { command: "shortcuts", args: [{ op: "set", value }] });
          if (r.ran === false) fail(r.reason ?? "The keymap was not written.");
          const after = uiCall({ op: "keymap" }).keymap;
          const mine = (after.bindings ?? []).find(same);
          return { command, args: a, keys: mine?.keys ?? list, preset: after.preset };
        };
        const panelControl = (panel, ref) => {
          const read = call("get_panel_state", { panelId: panel });
          const all = read.controls ?? [];
          const want = uiNorm(ref);
          const found = all.find((c) => c.ref === ref) ?? all.find((c) => uiNorm(c.label ?? "") === want) ?? all.find((c) => uiNorm(c.label ?? "").includes(want));
          if (!found) fail(`No control "${ref}" in ${panel}. Its controls: ${all.slice(0, 24).map((c) => JSON.stringify(c.label ?? c.ref)).join(", ")}.`);
          return found.ref;
        };
        const act = async (id, command, args) => {
          if (id === "keymap" && command === "bind") {
            if (!isObj(args)) fail("pm.ui.act(\"keymap\", \"bind\", { keys, command, args? })");
            return bind(args.keys, args.command, args.args);
          }
          if (["click", "fill", "select", "press"].includes(command) && isObj(args) && typeof args.control === "string") {
            const ref = panelControl(id, args.control);
            return call("interact_panel", { panelId: id, ref, action: command, ...(args.value !== undefined ? { value: String(args.value) } : {}), ...(args.key ? { key: args.key } : {}) });
          }
          if (args !== undefined && !Array.isArray(args)) fail(`pm.ui.act(${JSON.stringify(id)}, ${JSON.stringify(command)}, args): app command args are a list.`);
          return call("run_command", { command, ...(args ? { args: [...args] } : {}) });
        };
        const write = (name, docks, extensions) => call("set_panel_layout", {
          name: String(name).slice(0, 80),
          ...(Array.isArray(extensions) && extensions.length ? { extensions: [...extensions] } : {}),
          docks: docks.filter((d) => d.id === "center" || (d.panels ?? []).length).map((d) => ({
            id: d.id,
            ...(d.id !== "center" && typeof d.size === "number" ? { size: Math.min(720, Math.max(160, d.size)) } : {}),
            panels: (d.panels ?? []).map((p) => ({ id: p.id, ...(typeof p.size === "number" && p.flex !== true ? { size: Math.min(1200, Math.max(72, p.size)) } : { flex: true }) })),
          })),
        });
        const place = async (id, placement) => {
          if (id === "layout" || id === "workspace") {
            if (!isObj(placement) || !Array.isArray(placement.docks)) fail("pm.ui.place(\"layout\", layout): pass { name?, docks } as pm.ui.read(\"layout\") returns it.");
            return write(placement.name ?? `${placement.workspace?.name ?? "Layout"} (agent)`, placement.docks, placement.extensions);
          }
          if (placement === "open" || placement === "focus") return call("open_panel", { panelId: id });
          const l = layout();
          const docks = ["left", "center", "right", "bottom"].map((dock) => {
            const d = (l.docks ?? []).find((x) => x.id === dock);
            return { id: dock, size: d?.size ?? null, panels: (d?.panels ?? []).filter((p) => p.id !== id).map((p) => ({ id: p.id, size: p.size, flex: p.flex })) };
          });
          const name = l.workspace?.name ?? "Layout";
          if (placement === "close") {
            if (!(l.docks ?? []).some((d) => (d.panels ?? []).some((p) => p.id === id))) return { panelId: id, closed: true, note: "It was not docked." };
            return write(`${name} (agent)`, docks);
          }
          if (!isObj(placement) || !["left", "center", "right", "bottom"].includes(placement.dock)) fail(`pm.ui.place(${JSON.stringify(id)}, placement): "open", "focus", "close" or { dock: "left" | "center" | "right" | "bottom", index?, size?, dockSize? }.`);
          const target = docks.find((d) => d.id === placement.dock);
          const index = Math.max(0, Math.min(target.panels.length, placement.index ?? target.panels.length));
          target.panels.splice(index, 0, { id, size: placement.size, flex: placement.size === undefined });
          if (typeof placement.dockSize === "number") target.size = placement.dockSize;
          return write(`${name} (agent)`, docks);
        };
        const read = async (id) => {
          switch (id) {
            case "layout":
            case "workspace": return layout();
            case "keymap": return keymap();
            case "commands":
            case "menus": return { commands: uiCommands(call).map((c) => ({ id: c.command, title: c.label ?? c.command, menu: c.menu ?? "", keys: c.keys ?? [], enabled: c.enabled !== false, checked: !!c.checked, args: c.args ?? [] })), extend: UI_EXTEND[id] };
            case "settings": return { settings: uiCall({ op: "settings" }), note: "Settings is the person's; the keymap is its writable part (pm.ui.bind). Credentials are left out." };
            case "themes": {
              // The selected window's look: the active theme, effective control
              // values per scope (window and each panel:<id> a recipe names)
              // and why a recipe paint is not drawn.
              const settings = uiCall({ op: "settings" });
              const look = await call("get_panel_state", { panelId: "themes" });
              return { surface: id, extend: UI_EXTEND[id], themeMode: settings.themeMode ?? null, ...look,
                note: "Themes live in the extensions that register them: edit their source in the staging folder and publish_extensions; Undo Extension Change reverts." };
            }
            case "home":
            case "recents":
            case "trash":
            case "store": {
              const screen = control("ui.tree", {}).regions.screens.find(s => s.id === id);
              return { ...screen, surface: id, extend: UI_EXTEND[id] };
            }
            case "toolbar":
            case "statusBar": {
              return { surface: id, extend: UI_EXTEND[id],
                note: "Contributions live in the extensions that add them: list them with pm.ui.read(\"extensions\") and edit their source in the staging folder." };
            }
            case "extensions": return { installed: call("store_library", {}), forkable: UI_FORKS, note: "Fork a built-in with pm.extensions.fork({ id }), edit it in the staging folder, publish with pm.extensions.publish; delete the folder and publish it as removed to roll back." };
          }
          if (typeof id !== "string" || !id) fail("pm.ui.read(id): a surface id from pm.ui.surfaces().");
          return call("get_panel_state", { panelId: id });
        };
        const present = async (command, o) => {
          if (!isObj(o) || typeof o.ask !== "string") fail("pm.ui.present(command, { ask }): quote the person's request in ask.");
          return uiCall({ op: "present", command, ask: o.ask, ...(o.args ? { args: [...o.args] } : {}) });
        };
        const presented = async () => uiCall({ op: "presented" }).presented ?? [];
        return { tree: async (opts) => control("ui.tree", opts ?? {}), surfaces, read, act, place, bind, present, presented };
      })(),
      edit: async (commands, o) => {
        const r = call("apply_commands", { commands: [...commands], ...(o?.label ? { label: o.label } : {}), ...(o?.composition ? { compositionId: o.composition } : {}) });
        return (r.results ?? []).map((x) => ({ ok: x.ok !== false, data: x.data ?? {} }));
      },
    };
    // Its earlier name, in scripts written before saved layouts were called that.
    // It works but isn't listed, so whoever looks through `pm` finds one name.
    Object.defineProperty(pm, "workspace", { value: pm.layouts });
    // Blurred fills follow their pieces after any timeline or cut edit,
    // and before an export renders them (w263: a cut split a fitted piece
    // and its fill kept the old range; restore and adjust were refused).
    {
      const READS = new Set(["transcript", "list", "held"]);
      const follow = (ns) => {
        for (const [k, f] of Object.entries(ns)) {
          if (typeof f !== "function" || f.constructor.name !== "AsyncFunction" || READS.has(k)) continue;
          ns[k] = async (...a) => { const r = await f(...a); await followFills(); return r; };
        }
      };
      follow(pm.timeline);
      follow(pm.cuts);
      const exportVideo = pm.exports.video;
      pm.exports.video = async (...a) => { await followFills(); return exportVideo(...a); };
    }
    Object.defineProperty(pm, INTERNAL, { enumerable: false, value: Object.freeze({
      pieceFaces: (o) => pieceFaces(o),
      placeCuesByFace: (layer, set) => placeCuesByFace(layer, set ?? {}),
      keepPlacement: (set, layer) => { const rec = safeStateGet(captionsEditKey()); if (isObj(rec)) safeStateSet(captionsEditKey(), { ...rec, set }); if (layer) safeStateSet(placeKey(layer), set); },
    }) });
    checkArgs(pm, (id) => ({ media: media().some((m) => m.id === id), layer: strips().some((s) => s.id === id) }));
    return deepFreeze(pm);
  };

  // Each pm function's id parameters: "name:kind" by position, or
  // { name: { key: kind } } for an options object. Kinds: layer, layers (one
  // or a list), layerList, layerOrRanges, media, mediaList, medias (one or a list), source,
  // sourceOrComposition, composition; "?" allows undefined (and null).
  const ARGS = {
    "layers.get": ["ids:layers"], "layers.bounds": ["ids:layers"], "properties.get": ["layer:layer"], "layers.set": ["ids:layers"], "layers.remove": ["ids:layers"],
    "layers.agentGroup": ["ids:layerList"], "layers.setAgentControls": ["id:layer"], "layers.stretchAgentGroup": ["id:layer"],
    "layers.group": ["ids:layerList"], "layers.ungroup": ["groups:layerList"], "layers.moveToGroup": ["ids:layerList", "group:layer?"],
    "layers.reorder": ["id:layer"], "layers.reframe": ["clip:layer"], "layers.select": ["ids:layerList"],
    "timeline.split": ["clip:layer"], "timeline.cut": ["clip:layerOrRanges"], "timeline.trim": ["clip:layer"], "timeline.slip": ["clip:layer"],
    "timeline.remap": ["clip:layer"], "timeline.speed": ["clip:layer"], "timeline.remove": ["clip:layer"], "timeline.separateAudio": ["clip:layer"],
    "timeline.move": ["clips:layers"], "timeline.duplicate": ["clips:layerList"], "timeline.sequence": ["clips:layerList"],
    "timeline.align": ["clips:layerList"], "timeline.closeGap": ["clips:layerList"], "timeline.restack": ["clips:layerList", "anchor:layer"],
    "timeline.insert": ["asset:media"],
    "properties.set": ["layer:layer"], "properties.expression": ["layer:layer"],
    "keyframes.set": ["layer:layer"], "keyframes.simplify": ["layers:layerList?"],
    "shapes.draw": ["layers:layers"], "shapes.morph": ["layer:layer"], "shapes.animate": ["layer:layer"],
    "effects.add": ["layer:layer"], "effects.on": ["layer:layer"], "effects.get": ["layer:layer"],
    "color.grade": ["clips:layerList"], "color.lut": ["layer:layer"], "color.measure": ["target:sourceOrComposition?"],
    "transitions.set": ["clip:layer", "edge", "transition", { options: { with: "layer" } }], "transitions.clear": ["clip:layer"],
    "text.set": ["layer:layer"],
    "captions.generate": ["clips:layerList"], "captions.cues": ["layer:layer"], "captions.style": ["layer:layer"],
    "captions.edit": ["layer:layer"], "captions.exportText": ["layer:layer"],
    "media.understand": ["assets:medias?"], "media.shots": ["asset:media"], "media.structure": ["asset:media"], "reframe.read": ["asset:media"], "media.rename": ["asset:media"],
    "media.replace": ["asset:media"], "media.remove": ["assets:mediaList"],
    "media.probe": ["source:source"], "media.waveform": ["source:source"], "media.words": ["source:source"], "media.transcribe": ["source:source"], "media.query": ["source:source"],
    "audio.bed": ["music:media"], "audio.duck": ["music:layer"], "audio.set": ["clips:layers"], "audio.evenSpeakers": ["clips:layers"], "audio.loudness": ["source:source"], "audio.align": ["a:source", "b:source"], "audio.beats": ["source:source"],
    "audio.mixLoudness": [{ options: { composition: "composition" } }],
    "cuts.record": [{ cut: { clip: "layer" } }],
    "look.sheet": ["of:sourceOrComposition"], "look.source": ["of:source"], "watch": ["of:sourceOrComposition"], "captions.sentences": ["layer:layer"], "captions.translate": ["layer:layer"], "captions.segment": ["layer:layer"],
    "extensions.updateSvg": ["layer:layer"],
    "reels.make": ["asset:media"],
    "compositions.with": ["id:composition"], "compositions.duplicate": ["id:composition"], "compositions.remove": ["id:composition"],
    "compositions.variant": [{ options: { from: "composition" } }],
    "exports.video": [{ options: { composition: "composition" } }],
    "review": [{ options: { composition: "composition" } }],
    "edit": ["commands", { options: { composition: "composition" } }],
  };
  const checkArgs = (pm, lookup) => {
    const one = (fn, param, kind, v) => {
      const where = `${fn}(${param})`;
      const optional = kind.endsWith("?");
      const k = optional ? kind.slice(0, -1) : kind;
      if (optional && (v === undefined || v === null)) return v;
      const each = (base) => {
        if (!Array.isArray(v)) fail(`${where}: expected a list of ${EXPECT[base]}, got ${shape(v)}.`);
        return v.map((x, i) => one(fn, `${param}[${i}]`, base, x));
      };
      switch (k) {
        case "layer": return asLayer(where, v);
        case "layers": return Array.isArray(v) ? each("layer") : asLayer(where, v);
        case "layerList": return each("layer");
        // pm.timeline.cut(ranges) cuts across the composition.
        case "layerOrRanges": return Array.isArray(v) ? v : asLayer(where, v);
        case "media": return asMedia(where, v);
        case "medias": return Array.isArray(v) ? each("media") : asMedia(where, v);
        case "mediaList": return each("media");
        case "composition": return asComposition(where, v);
        case "source": return asSource(where, v, lookup);
        case "sourceOrComposition": return v === "composition" ? v : asSource(where, v, lookup);
      }
      return fail(`pm: no argument kind "${kind}".`);
    };
    for (const [path, specs] of Object.entries(ARGS)) {
      const parts = path.split(".");
      const holder = parts.length === 1 ? pm : pm[parts[0]];
      const name = parts.at(-1);
      const fn = holder?.[name];
      if (typeof fn !== "function") fail(`pm: no function pm.${path} to check.`);
      holder[name] = (...args) => {
        try {
          specs.forEach((spec, i) => {
            if (typeof spec === "string") {
              const [param, kind] = spec.split(":");
              if (kind) args[i] = one(`pm.${path}`, param, kind, args[i]);
            } else {
              const [[param, keys]] = Object.entries(spec);
              const o = args[i];
              if (o === undefined || o === null) return;
              if (!isObj(o)) fail(`pm.${path}(${param}): expected an options object, got ${shape(o)}.`);
              const fixed = { ...o };
              for (const [key, kind] of Object.entries(keys)) {
                if (fixed[key] !== undefined) fixed[key] = one(`pm.${path}`, `${param}.${key}`, kind, fixed[key]);
              }
              args[i] = fixed;
            }
          });
        } catch (error) {
          return Promise.reject(error);
        }
        return fn(...args);
      };
    }
  };

  globalThis.pm = makePm(null);
}
