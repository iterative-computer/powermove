// The `pm` library a script edits with (declared in api.d.ts). Each function
// is one host tool call, made with the same access, revision and Undo rules
// as a direct call. `__registry` and `__help` are prepended by the host.
"use strict";
{
  const raw = globalThis.__call;
  const begin = globalThis.__start;
  delete globalThis.__call;
  delete globalThis.__start;
  // Parallel reads: the host runs them off the script's thread and settles
  // each by its ticket, so `Promise.all` over them runs them together.
  const waiting = new Map();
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
  const HELP = __help;
  const fail = (message) => {
    throw new Error(message);
  };
  const checkDropped = (tool, r) => {
    if (r && typeof r === "object" && r.status === "dropped") {
      fail(r.reason ?? (r.error === "user_owned" ? "The user owns this value for this turn." : `${tool} was dropped.`));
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
  // A checked MediaSource (see `checkArgs`) as tool arguments.
  const source = (s) => ("asset" in s ? { assetId: s.asset } : { layerId: s.clip });
  const words = (segments) => segments.flatMap((s) => (s.words ?? []).map((w) => (Array.isArray(w) ? { text: w[0], start: w[1], end: w[2] } : w)));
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
    raw: r,
  });
  const layer = (s) => {
    const l = {
      id: s.id, index: s.index, name: s.name ?? "", type: s.type, start: s.from, end: s.end, duration: s.duration,
      group: s.group ?? null, parent: s.parent ?? null, locked: !!s.locked, visible: s.visible !== false, solo: !!s.solo,
    };
    if (s.assetId !== undefined) {
      l.asset = s.assetId;
      l.sourceIn = s.sourceIn;
      l.sourceOut = s.sourceOut;
      l.speed = s.speed;
      l.hasAudio = s.type === "audio" || !!s.embeddedAudio;
    }
    return l;
  };
  const matches = (l, f) => {
    if (!f) return true;
    if (f.type !== undefined && !(Array.isArray(f.type) ? f.type : [f.type]).includes(l.type)) return false;
    if (f.name !== undefined) {
      if (f.name instanceof RegExp ? !f.name.test(l.name) : !l.name.toLowerCase().includes(String(f.name).toLowerCase())) return false;
    }
    if (f.at !== undefined && !(l.start <= f.at && f.at < l.end)) return false;
    if (f.group !== undefined && l.group !== f.group) return false;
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

  // A cut range: [start, end] or { start, end, kind, reason, words, check }.
  // The options' kind/reason/check describe ranges that carry none.
  const CUT_KINDS = ["pause", "filler", "retake", "aside", "other"];
  const noted = (ranges, o) => ranges.map((r, i) => {
    const n = Array.isArray(r) ? {} : (r ?? {});
    const [s, e] = Array.isArray(r) ? r : [n.start, n.end];
    if (typeof s !== "number" || typeof e !== "number") fail(`pm.timeline.cut: range ${i} needs start and end seconds ([start, end] or { start, end, kind, reason }).`);
    const kind = n.kind ?? o?.kind;
    if (kind !== undefined && !CUT_KINDS.includes(kind)) fail(`pm.timeline.cut: kind is one of ${CUT_KINDS.join(", ")}; got "${kind}".`);
    const check = n.check ?? o?.check;
    const note = {};
    if (kind !== undefined) note.kind = kind;
    const reason = n.reason ?? o?.reason;
    if (reason) note.reason = String(reason);
    if (n.words !== undefined) note.words = String(n.words);
    if (check) note.check = check === true ? "unsure" : check;
    return { s, e, note };
  });
  // Transcript words keep a pause (or an undescribed range) to its unspoken
  // parts; a filler, retake or aside cut takes the words it names.
  const unspokenNoted = (items, wlist) => items.flatMap((it) =>
    (it.note.kind && it.note.kind !== "pause" ? [[it.s, it.e]] : unspoken([[it.s, it.e]], wlist)).map(([s, e]) => ({ s, e, note: it.note })));

  // pm.ui: the editor's surfaces as data. Reads no tool answers (the stored
  // keymap, settings) and `present` go through host `script.ui`.
  const uiCall = (args) => JSON.parse(raw("script.ui", JSON.stringify(args)));
  // Built-ins that ship their source as an extension (fork_builtin_extension).
  // Settings ships source too but is reserved for Powermove.
  const UI_FORKS = ["timeline", "inspector", "layer-effects", "viewer", "assets", "fxbrowser", "color", "easing", "agent", "export"];
  // Native panels with no shipped extension source (pm_shell::layout::PANELS less the forkable ones).
  const UI_NATIVE = ["gradient-controls", "takes", "shader", "perf", "notes", "scopes", "mixer", "captions", "transcript", "workspaces"];
  // The v4 extension API (api/v4/builtin.ts) that reaches each surface without forking it.
  const UI_EXTEND = {
    timeline: "timeline.chrome({ rowHeight, clipRadius, gutterWidth, rulerHeight, keyframeSize }), timeline.paint(clips => shapes) for clip colour and marks, slots timeline.toolbar|header|top|bottom|footer, menus timeline:context",
    viewer: "overlays.viewer, tools.register (viewer tools and gizmos), slots viewer.hud|top|bottom|controls.left|controls.right, menus viewer:context",
    inspector: "slots inspector.header|top|bottom, menus inspector:context",
    "layer-effects": "slots layerEffects.top|bottom, effects.register",
    assets: "slots assets.toolbar|top|bottom, menus assets:context, media.importFiles",
    fxbrowser: "effects.register, transitions.register, slots effects.top|bottom, menus effects:context",
    color: "slots color.top|bottom",
    easing: "slots easing.top|bottom",
    agent: "slots agent.toolbar|top|bottom",
    export: "slots export.top|bottom",
    workspace: "workspace.openPanel|closePanel|focusPanel|setLayout in an extension; or pm.ui.place",
    keymap: "commands.register({ id, title, key }) binds an extension command's key; or pm.ui.bind",
    commands: "commands.register (palette and keys), menuBar.contribute (menu bar)",
    menus: "menuBar.contribute(menu, items), menus.contribute(location, ctx => items) for panel, layer, timeline, viewer, assets, inspector, effects, home, toolbar and statusBar context menus",
    toolbar: "toolbar.contribute({ id, label, icon, zone, onClick }) adds a button; toolbar.modify(target, patch) restyles title|tools|add|tasks|agent|export|panelLibrary; toolbar.contributeAddItem adds to +; slots toolbar.leading|center|trailing",
    statusBar: "statusBar.contribute({ id, side, text, onClick }), statusBar.modify(state|offline|dimensions|workspace, patch), slots statusBar.left|center|right",
    themes: "themes.register({ id, title, tokens }) and themes.activate(id) restyle the whole window (tokens are the --pm-* custom properties); timeline.chrome for timeline geometry",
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
    ["workspace", "workspace", "Workspace (dock layout)", { read: true, act: false, place: true, fork: false, extend: true }, ["The layout is data, not code: write it whole with pm.ui.place(\"workspace\", layout)."]],
    ["keymap", "keymap", "Keyboard Shortcuts", { read: true, act: true, place: false, fork: false, extend: true }, ["Keys are data: pm.ui.bind(keys, command). Not a panel to place."]],
    ["commands", "commands", "Commands (menu bar, palette, keys)", { read: true, act: true, place: false, fork: false, extend: true }, ["Commands on the person's view and transport answer ran:false (pm.ui.present on an explicit ask). Add new ones with commands.register in an extension."]],
    ["menus", "menus", "Menu bar and context menus", { read: true, act: true, place: false, fork: false, extend: true }, ["The shipped menus are native: add items with menuBar.contribute / menus.contribute; run any item through pm.ui.act(\"commands\", id)."]],
    ["toolbar", "toolbar", "Window toolbar", { read: true, act: false, place: false, fork: false, extend: true }, ["The toolbar is native chrome, not a forkable panel: add buttons with toolbar.contribute and restyle built-in items with toolbar.modify in an extension; its buttons run commands, which pm.ui.act runs directly."]],
    ["statusBar", "statusBar", "Status bar", { read: true, act: false, place: false, fork: false, extend: true }, ["Native chrome: statusBar.contribute / statusBar.modify in an extension."]],
    ["themes", "themes", "Themes and looks", { read: true, act: false, place: false, fork: false, extend: true }, ["A look is an extension: themes.register + themes.activate (reversible on disable); timeline.chrome for timeline geometry."]],
    ["settings", "settings", "Settings", { read: true, act: true, place: false, fork: false, extend: false }, ["Reserved for Powermove: read it as data; the keymap is its writable part (pm.ui.bind). Other settings are the person's to change."]],
    ["extensions", "extensions", "Extensions", { read: true, act: true, place: false, fork: true, extend: true }, ["Not a panel itself: place the panels an extension adds by their ids; the Store panel places like any other."]],
  ];
  const uiCommands = (call) => (call("list_commands", {}).commands ?? []);
  const uiNorm = (k) => String(k).toLowerCase().replace(/\s+/g, "");

  // Per-session scratchpad backed by host `script.state`.
  const stateCall = (args) => JSON.parse(raw("script.state", JSON.stringify(args)));
  const stateApi = Object.freeze({
    get: (key) => {
      const r = stateCall({ op: "get", key });
      return r.found ? r.value : undefined;
    },
    set: (key, value) => void stateCall({ op: "set", key, value }),
    remove: (key) => void stateCall({ op: "remove", key }),
    keys: () => stateCall({ op: "keys" }).keys ?? [],
    clear: () => void stateCall({ op: "clear" }),
  });

  // Session-local tracking (best-effort through pm.state when room allows)
  // for duck base gains and music beds placed via pm.audio.bed.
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
  // The objects pm hands out, recognised by their own fields.
  const isLayerObj = (v) => isObj(v) && isId(v.id) && typeof v.type === "string" && "start" in v;
  const isMediaObj = (v) => isObj(v) && isId(v.id) && "kind" in v && "usedBy" in v;
  const isCompObj = (v) => isObj(v) && isId(v.id) && typeof v.open === "boolean" && "fps" in v;
  const EXPECT = {
    layer: "LayerId (a string from pm.layers.list())",
    media: "MediaId (a string from pm.media.list())",
    composition: "CompositionId (a string from pm.compositions.list())",
    source: "{ asset: MediaId } or { clip: LayerId }",
  };
  const badArg = (where, kind, v) => fail(`${where}: expected ${EXPECT[kind]}, got ${shape(v)}.`);
  const asLayer = (where, v) => (isId(v) ? v : isLayerObj(v) ? v.id : badArg(where, "layer", v));
  const asMedia = (where, v) =>
    isId(v) ? v : isMediaObj(v) ? v.id : isObj(v) && isId(v.asset) && !("clip" in v) ? v.asset : badArg(where, "media", v);
  const asComposition = (where, v) => (isId(v) ? v : isCompObj(v) ? v.id : badArg(where, "composition", v));
  // `lookup(id)` says whether a bare id is a media asset, a layer, or both.
  const asSource = (where, v, lookup) => {
    if (isObj(v)) {
      const a = "asset" in v, c = "clip" in v;
      if (a && !c && isId(v.asset)) return { asset: v.asset };
      if (c && !a && isId(v.clip)) return { clip: v.clip };
      if (!a && !c && isMediaObj(v)) return { asset: v.id };
      if (!a && !c && isLayerObj(v)) return { clip: v.id };
    } else if (isId(v)) {
      const { media: m, layer: l } = lookup(v);
      if (m && !l) return { asset: v };
      if (l && !m) return { clip: v };
      fail(`${where}: "${v}" is ${m ? "both a media asset and a layer" : "neither a media asset nor a layer in this composition"}; pass { asset: id } or { clip: id }.`);
    }
    return badArg(where, "source", v);
  };

  const deepFreeze = (o) => {
    for (const v of Object.values(o)) if (v && typeof v === "object") deepFreeze(v);
    return Object.freeze(o);
  };

  // Builds a lexically scoped `pm` handle bound to `compId` (null = open comp).
  // No mutable global scope: safe under concurrent `Promise.all`.
  const makePm = (compId) => {
    const scoped = (tool, args) =>
      compId !== null
        && REG.compositionTools.includes(tool)
        && (args ?? {}).compositionId === undefined
        && !(tool === "export_video" && (args ?? {}).jobId !== undefined)
        ? { ...(args ?? {}), compositionId: compId }
        : args ?? {};
    const call = (tool, args) => checkDropped(tool, JSON.parse(raw(tool, JSON.stringify(scoped(tool, args)))));
    const run = (tool, args) => new Promise((resolve) => resolve(call(tool, args)));
    const parallel = (tool, args) =>
      new Promise((resolve, reject) => {
        const id = begin(tool, JSON.stringify(scoped(tool, args)));
        waiting.set(id, {
          resolve: (r) => {
            try { resolve(checkDropped(tool, r)); } catch (e) { reject(e); }
          },
          reject,
        });
      });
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
    const waitFor = (tool, args) => {
      for (;;) {
        const r = call(tool, args);
        if (r.status !== "transcribing" && r.status !== "running") return r;
        if (r.jobId && tool === "generate_captions") args = { jobId: r.jobId };
      }
    };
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
    const detailOf = (s, item) => {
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
        properties: props.map((p) => ({ path: p.path, value: p.value, keyframes: (p.keyframes ?? []).map((k) => ({ time: k.compositionTime ?? k.time, value: k.value })), expression: p.expression ?? null })),
        effects: (item.effects ?? []).map((e) => ({ id: e.id, layer: s.id, effect: e.type, label: effectInfo(e.type)?.label ?? e.type, enabled: e.enabled !== false })),
        content: item.content ?? {},
      };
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
      return wanted.map((id) => {
        const item = byId.get(id) ?? fail(`No layer "${id}".`);
        return detailOf(allStrips.get(id), item);
      });
    };
    const handle = (layerId, instance, effect) => {
      const h = {
        id: instance,
        layer: layerId,
        effect,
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

    const shotsOf = (m) => {
      const r = call("sample_media_frames", { assetId: m.id, auto: true, count: 8, quality: "small" });
      const picks = r.frames ?? [];
      const frames = framesOf(r, (i) => ({ label: `${m.name}: shot from ${picks[i]?.since ?? picks[i]?.time ?? 0} s`, time: picks[i]?.time ?? null }));
      return picks.map((p, i) => ({ start: i === 0 ? 0 : p.since ?? p.time, end: picks[i + 1]?.since ?? picks[i + 1]?.time ?? m.duration ?? p.time, time: p.time ?? 0, frame: frames[i], flags: null, faces: null }));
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
          sound && o.dialogue ? settled("transcribe_media", { assetId: m.id, perceive: "dialogue" }) : Promise.resolve(null),
        ]);
        const word = ([text, start, end]) => ({ text, start, end });
        const v = (pr?.video ?? [])[0];
        const a = (pr?.audio ?? [])[0];
        let shots = [];
        if (visual && o.shots !== false) {
          try { shots = shotsOf(m); } catch { shots = []; }
        }
        const width = v?.width ?? 0, height = v?.height ?? 0, rotation = v?.rotation ?? 0;
        const [w, h] = Math.abs(rotation) % 180 === 90 ? [height, width] : [width, height];
        const wv = heard ? wave(heard) : null;
        return {
          asset: m.id, name: m.name, kind: m.kind, duration: pr?.duration ?? m.duration ?? 0,
          video: v ? { width: w, height: h, fps: v.fps ?? 0, orientation: w > h ? "landscape" : w < h ? "portrait" : "square", rotation, codec: v.codec ?? "", alpha: !!v.alpha, color: encoding(v) } : null,
          audio: a ? { channels: a.channels ?? 0, sampleRate: a.sampleRate ?? 0, integratedLufs: wv?.integratedLufs ?? null, loudnessRangeLu: wv?.loudnessRangeLu ?? null, peakDb: wv?.peakDb ?? null, clipping: wv?.clipping ?? false, silences: wv?.silences ?? [] } : null,
          transcript: said ? { ...said, segments: said.segments.map((g) => ({ ...g, speaker: null })) } : null,
          dialogue: perceived ? { ...perceived, words: perceived.words.map(word), holes: perceived.holes.map((h) => ({ ...h, words: h.words.map(word) })) } : null,
          shots,
          thumbnails: shots.map((x) => x.frame),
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
      return out;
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
        clipping: !!l.clipping,
        audioGain: typeof r.audioGain === "number" ? r.audioGain : 1,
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

    const mixLoudness = async (o = {}) => {
      if (o.composition !== undefined && o.composition !== compId) {
        return pm.compositions.with(o.composition, (p) => p.audio.mixLoudness({ ...o, composition: undefined }));
      }
      let measured = await measureMix(o);
      if (o.target === undefined) return measured;
      if (measured.integratedLufs === null) return { ...measured, adjusted: false };
      const ceiling = o.maxTruePeakDb ?? -1;
      let peakLimited = false;
      for (let pass = 0; pass < 2; pass++) {
        const deltaDb = o.target - measured.integratedLufs;
        const peakNow = measured.truePeakDb ?? measured.peakDb;
        const headroomDb = peakNow !== null ? ceiling - peakNow : deltaDb;
        if (deltaDb > headroomDb) peakLimited = true;
        const applyDb = Math.min(deltaDb, headroomDb);
        if (Math.abs(applyDb) < 0.15) break;
        const scale = Math.pow(10, applyDb / 20);
        const desiredMaster = measured.audioGain * scale;
        if (desiredMaster <= 4 && desiredMaster >= 0) {
          await one({ type: "set_composition", patch: { audioGain: Number(desiredMaster.toFixed(4)) } });
        } else if (desiredMaster > 4) {
          if (measured.audioGain < 4) await one({ type: "set_composition", patch: { audioGain: 4 } });
          await scaleAudibleClips(desiredMaster / 4);
        }
        measured = await measureMix(o);
        if (measured.integratedLufs === null || deltaDb > headroomDb) break;
        if (Math.abs(measured.integratedLufs - o.target) <= 0.3) break;
      }
      return { ...measured, adjusted: true, peakLimited };
    };

    const reframe = async (id) => {
      const l = await pm.layers.get(id);
      if (l.type !== "video" && l.type !== "image") fail(`${l.name} is a ${l.type} layer; reframe fills the frame with a video or image clip.`);
      const s = call("get_project_state", { layerLimit: 1, propertyLimit: 1, keyframeLimit: 0, cueLimit: 0 }).composition;
      const [W, H] = [s.width, s.height];
      const num = (x, d) => (typeof x === "number" ? x : typeof x?.v === "number" ? x.v : d);
      let [vw, vh] = [num(l.content.w, W), num(l.content.h, H)];
      if ((l.content.fit?.v ?? l.content.fit) === "contain" && l.content.asset) {
        const v = (call("probe_media", { assetId: l.content.asset }).video ?? [])[0];
        if (v?.width && v?.height) {
          const [sw, sh] = Math.abs(v.rotation ?? 0) % 180 === 90 ? [v.height, v.width] : [v.width, v.height];
          const k = Math.min(vw / sw, vh / sh);
          [vw, vh] = [sw * k, sh * k];
        }
      }
      const scale = Number((100 * Math.max(W / vw, H / vh)).toFixed(2));
      await edit([
        { type: "set_property", target: id, path: "position.x", value: W / 2, mode: "static" },
        { type: "set_property", target: id, path: "position.y", value: H / 2, mode: "static" },
        { type: "set_property", target: id, path: "scale.x", value: scale, mode: "static" },
        { type: "set_property", target: id, path: "scale.y", value: scale, mode: "static" },
      ]);
    };

    const cutEdit = async (ranges, o) => {
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
      const pieces = unspokenNoted(noted(ranges, o), o?.words).filter(({ s, e }) => e - s >= 1 / fps);
      const all = strips().filter((x) => (x.type === "video" || x.type === "audio") && !x.group);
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
            if (nextStart === undefined) break;
            pos = nextStart;
            continue;
          }
          const chosen = covering[0];
          const segEnd = Math.min(e, chosen.end);
          if (segEnd - pos >= 1 / fps) {
            const entry = byClip.get(chosen.id) ?? { clip: chosen, ranges: [] };
            entry.ranges.push({ start: pos, end: segEnd, ...note });
            byClip.set(chosen.id, entry);
          }
          pos = segEnd;
        }
      }
      let removed = 0, cuts = 0, duration = call("get_timeline", { limit: 1 }).duration ?? 0;
      const clips = [], cutIds = [], snapped = [], held = [];
      for (const { clip, ranges: mine } of [...byClip.values()].sort((a, b) => b.clip.from - a.clip.from)) {
        let r;
        try {
          // Already kept to the unspoken parts above: the clip's cut must
          // not narrow a filler again.
          r = await cutClip(clip.id, mine, o, false);
        } catch (error) {
          if (/nothing was cut/i.test(String(error))) continue;
          throw error;
        }
        removed += r.removed;
        cuts += r.cuts;
        duration = r.duration;
        clips.push(...r.clips);
        cutIds.push(...r.cutIds);
        snapped.push(...r.snapped);
        held.push(...r.held);
      }
      return { removed, cuts, clips, duration, cutIds, snapped, held };
    };
    const cutClip = async (clip, ranges, o, narrow = true) => {
      const fps = call("get_timeline", { limit: 1 }).fps ?? 30;
      const items = noted(ranges, o);
      const keep = (narrow ? unspokenNoted(items, o?.words) : items).filter(({ s, e }) => e - s >= 1 / fps);
      if (!keep.length) return { removed: 0, cuts: 0, clips: [clip], duration: call("get_timeline", { limit: 1 }).duration ?? 0, cutIds: [], snapped: [], held: [] };
      const r = video({
        operation: "cut", layerId: clip, ranges: keep.map(({ s, e }) => [s, e]), notes: keep.map(({ note }) => note),
        ...(o?.words ? { words: o.words.map((w) => [w.text, w.start, w.end]) } : {}),
      });
      return { removed: r.removedSeconds ?? 0, cuts: (r.cut ?? []).length, clips: r.pieceIds ?? [], duration: r.compositionDuration ?? 0, cutIds: r.cutIds ?? [], snapped: r.snapped ?? [], held: r.held ?? [] };
    };

    const grade = async (clips, o) => {
      const look = LOOKS[o.look ?? "natural"] ?? fail(`No look "${o.look}". Looks: ${Object.keys(LOOKS).join(", ")}.`);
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

    const title = async (content, o) => {
      const s = call("get_project_state", { layerLimit: 1, propertyLimit: 1, keyframeLimit: 0, cueLimit: 0 }).composition;
      const [W, H] = [s.width, s.height];
      const short = Math.min(W, H);
      const at = o.at ?? 0, duration = o.duration ?? (o.kind === "lowerThird" ? 5 : 3.5);
      const fade = (id, peak) => pm.keyframes.set(id, "opacity", [
        { time: at, value: 0, ease: "easeOut" }, { time: at + 0.4, value: peak },
        { time: at + duration - 0.4, value: peak, ease: "easeIn" }, { time: at + duration, value: 0 },
      ]);
      const kind = o.kind ?? "center";
      const color = o.color ?? "#FFFFFF";
      if (kind === "lowerThird") {
        const margin = Math.round(short * 0.07);
        const size = Math.round(short * 0.048);
        const barH = Math.round(size * (o.subtitle ? 2.4 : 1.6));
        const top = Math.round(H * 0.62);
        const barW = Math.round(Math.min(W - margin * 2, Math.max(content.length, (o.subtitle ?? "").length * 0.6) * size * 0.62 + size * 2));
        const bar = await pm.layers.add("solid", { name: `Lower third bar: ${content}`, start: at, duration, properties: { "c.w": barW, "c.h": barH, "c.color": o.accent ?? "#0B1F3A", "position.x": margin, "position.y": top } });
        const txt = await pm.text.add(content, { name: `Lower third: ${content}`, start: at, duration, x: margin + size * 0.6, y: top + size * 1.15, size, weight: 700, color, align: "left", ...(o.font ? { font: o.font } : {}) });
        const subtitle = o.subtitle
          ? await pm.text.add(o.subtitle, { name: `Lower third line 2: ${content}`, start: at, duration, x: margin + size * 0.6, y: top + size * 2.05, size: Math.round(size * 0.6), weight: 400, color: "#C9D4E3", align: "left", ...(o.font ? { font: o.font } : {}) })
          : null;
        await fade(bar, 85);
        await fade(txt, 100);
        if (subtitle) await fade(subtitle, 100);
        return { text: txt, subtitle, bar };
      }
      const size = Math.round(short * (kind === "center" ? 0.09 : 0.06));
      const y = kind === "center" ? H * 0.45 : H * 0.18;
      const txt = await pm.text.add(content, { name: `Title: ${content}`, start: at, duration, x: W / 2, y, size, weight: 700, color, align: "center", ...(o.font ? { font: o.font } : {}) });
      await pm.effects.add(txt, "shadow", {});
      await fade(txt, 100);
      const subtitle = o.subtitle
        ? await pm.text.add(o.subtitle, { name: `Title line 2: ${content}`, start: at, duration, x: W / 2, y: y + size * 1.1, size: Math.round(size * 0.45), weight: 500, color, align: "center", ...(o.font ? { font: o.font } : {}) })
        : null;
      if (subtitle) {
        await pm.effects.add(subtitle, "shadow", {});
        await fade(subtitle, 100);
      }
      return { text: txt, subtitle, bar: null };
    };

    const isMusicOnly = (c, detail, beds) => {
      if (beds.includes(c.id)) return true;
      if (c.type !== "audio") return false;
      if (MUSIC_NAME.test(c.name ?? "")) return true;
      const gainProp = detail?.properties?.find((p) => p.path === "c.gain");
      const gain = typeof gainProp?.value === "number" ? gainProp.value : 1;
      return gain <= 0.35;
    };

    const review = async (o) => {
      if (o.composition !== undefined && o.composition !== compId) {
        return pm.compositions.with(o.composition, (p) => p.review({ ...o, composition: undefined }));
      }
      const rubric = { loudnessLufs: -16, loudnessTolerance: 3, peakDb: -1, flashFrames: 3, ...(o.rubric ?? {}) };
      const t = call("get_timeline", { limit: 500 });
      const fps = t.fps ?? 30;
      const compDur = t.duration ?? 0;
      const findings = [];
      const add = (kind, message, time, layerId, measured, target) =>
        findings.push({ kind, message, time: time ?? null, layers: layerId ? [layerId] : [], measured: measured ?? null, target: target ?? null, frames: [] });
      const check = call("check_project", {});
      const KIND = {
        "no-visuals": "blank", "empty-frames": "blank",
        "media-offline": "offline-media", "media-failed": "offline-media", "media-in-cloud": "offline-media", "missing-media": "offline-media", "no-media": "offline-media", "missing-composition": "offline-media",
        "past-media-end": "past-media", "audio-clipping": "clipping",
        "never-visible": "hidden-layer", "outside-composition": "hidden-layer", "outside-work-area": "hidden-layer", "zero-duration": "hidden-layer",
      };
      for (const i of check.issues ?? []) {
        const r = (i.ranges ?? [])[0];
        add(KIND[i.code] ?? "other", i.message ?? i.code ?? "", r ? r[0] : null, i.layerId ?? null);
      }
      const clips = t.strips.filter((x) => (x.type === "video" || x.type === "image") && x.visible !== false);
      for (const c of clips) {
        if (c.duration < rubric.flashFrames / fps) add("flash-frame", `${c.name} shows for ${Math.round(c.duration * fps)} frame(s) at ${c.from.toFixed(2)} s.`, c.from, c.id, Math.round(c.duration * fps), rubric.flashFrames);
      }
      const sound = t.strips.filter((x) => x.assetId && x.visible !== false && (x.type === "audio" || x.embeddedAudio)).sort((a, b) => a.from - b.from);
      // Cuts inside words: transcribe in parallel, skip music-only clips, and
      // never silently swallow transcription failures into empty lists.
      let joins = [];
      if (o.transcript !== false && sound.length) {
        const beds = Array.isArray(safeStateGet("__music_beds")) ? safeStateGet("__music_beds") : [];
        const audioOnlyIds = sound.filter((c) => c.type === "audio").map((c) => c.id);
        const audioDetails = audioOnlyIds.length ? new Map((await getLayers(audioOnlyIds)).map((d) => [d.id, d])) : new Map();
        const speechClips = sound.filter((c) => {
          const hasInteriorEdge = c.from >= 1 / fps || c.end < compDur - 1 / fps;
          if (!hasInteriorEdge) return false;
          return !isMusicOnly(c, audioDetails.get(c.id), beds);
        });
        const uniqueAssets = [...new Set(speechClips.map((c) => c.assetId))];
        const transcribed = await Promise.all(uniqueAssets.map(async (assetId) => [assetId, (await pm.media.transcribe({ asset: assetId })).words]));
        const wordsByAsset = new Map(transcribed);
        for (const c of speechClips) {
          for (const [edge, at] of [["out", c.sourceOut], ["in", c.sourceIn]]) {
            if (typeof at !== "number") continue;
            if (edge === "in" && c.from < 1 / fps) continue;
            if (edge === "out" && c.end >= compDur - 1 / fps) continue;
            const w = (wordsByAsset.get(c.assetId) ?? []).find((w) => w.start + 0.03 < at && at < w.end - 0.03);
            if (w) add("cut-in-word", `${c.name} ${edge === "out" ? "ends" : "starts"} inside "${w.text}".`, edge === "out" ? c.end : c.from, c.id);
          }
        }
        // Every join as heard (pause, edge in a sounding word, voice entry, doubled words).
        if (speechClips.length) {
          joins = (await settled("transcribe_media", { perceive: "joins", compositionId: currentCompId() })).joins ?? [];
          for (const j of joins) if (j.doubled) add("other", `The join at ${j.at.toFixed(2)} s plays "${j.doubled}" on both sides.`, j.at, j.inLayer);
        }
      }
      // Real rendered mix loudness (BS.1770 LUFS, true peak, LRA): never max-of-clips, never swallowed.
      const mix = sound.length ? await measureMix({}) : { integratedLufs: null, truePeakDb: null, loudnessRangeLu: null, peakDb: null, clipping: false, note: null };
      // When nothing was measured, say why (w199): no clip plays sound, or
      // the rendered mix is silent.
      let unmeasured = null;
      if (mix.integratedLufs === null) {
        const visual = t.strips.filter((x) => x.type === "video" && x.assetId && x.visible !== false);
        unmeasured = !sound.length
          ? (visual.length
            ? `Nothing to measure: no audio layer, and no video clip plays its own sound (embedded audio is off on ${visual.length === 1 ? visual[0].name : `all ${visual.length} clips`}).`
            : "Nothing to measure: the composition has no clip with sound.")
          : `The rendered mix is silent: ${mix.note ?? "every 400 ms block is under the −70 LUFS gate."}`;
      }
      const deliveryLufs = mix.integratedLufs;
      const peakDb = mix.truePeakDb ?? mix.peakDb;
      const target = rubric.loudnessLufs;
      if (deliveryLufs !== null && Math.abs(deliveryLufs - target) > rubric.loudnessTolerance) {
        add("loudness", `Mix plays at ${deliveryLufs} LUFS; delivery wants ${target}. Run pm.audio.mixLoudness({ target: ${target} }).`, null, null, deliveryLufs, target);
      }
      if (peakDb !== null && peakDb > rubric.peakDb) {
        add("clipping", `True peak reaches ${peakDb} dBTP (limit ${rubric.peakDb} dBTP).`, null, null, peakDb, rubric.peakDb);
      }
      if (o.frames !== false) {
        const timed = findings.filter((f) => f.time !== null).slice(0, 4);
        if (timed.length) {
          const times = timed.flatMap((f) => [Math.max(0, f.time - 1 / fps), Math.max(0, f.time)]);
          const shot = await pm.look.frames(times, { width: 640 });
          timed.forEach((f, n) => { f.frames = [shot[2 * n], shot[2 * n + 1]].filter(Boolean); });
        }
      }
      return {
        ok: findings.length === 0,
        composition: currentCompId(),
        duration: compDur,
        findings,
        joins,
        loudness: {
          integratedLufs: mix.integratedLufs,
          deliveryLufs,
          truePeakDb: mix.truePeakDb,
          loudnessRangeLu: mix.loudnessRangeLu,
          peakDb,
          unmeasured,
        },
      };
    };

    const variant = async (o) => {
      const from = o.from ?? compositions().find((c) => c.open)?.id ?? fail("No composition is open.");
      const srcComp = compositions().find((c) => c.id === from) ?? fail(`No composition "${from}".`);
      const copy = needId((await one({ type: "duplicate_composition", target: from })).id, "pm.compositions.variant");
      const W = o.width ?? srcComp.width, H = o.height ?? srcComp.height;
      const portrait = H > W;
      const narrower = W < srcComp.width;
      const safeMarginPx = Math.round(Math.min(W, H) * 0.06);
      await pm.compositions.with(copy, async (vp) => {
        await vp.compositions.set({ name: o.name, width: W, height: H });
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

    const pm = {
      show: (...frames) => {
        const ids = frames.map((f) => frameIds.get(f) ?? fail("pm.show takes frames from pm.look or pm.media.understand."));
        if (ids.length) raw("script.show", JSON.stringify({ ids }));
      },
      review: (o) => review(o ?? {}),
      help: (topic) => HELP[topic ?? "overview"] ?? fail(`No help topic "${topic}". Topics: ${Object.keys(HELP).filter((t) => !t.startsWith("effect:")).join(", ")}, effect:<id>.`),
      state: stateApi,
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
      },
      project: {
        state: async () => {
          const s = call("get_project_state", { layerLimit: 1, propertyLimit: 1, keyframeLimit: 0, cueLimit: 0 });
          const markers = s.markers ?? [];
          const c = s.composition;
          const comps = s.compositions ?? [];
          const own = (compId !== null ? comps.find((x) => x.id === compId) : comps.find((x) => x.open)) ?? comps[0];
          return {
            revision: c.revision, projectId: s.projectId ?? c.id, playhead: c.playhead, selection: s.selection?.layers ?? [], layerCount: s.layerCount,
            compositionChanged: s.compositionChanged?.message ?? null,
            composition: { id: own?.id ?? c.id, name: own?.name ?? c.name, width: c.width, height: c.height, fps: c.fps, duration: c.duration, background: typeof c.background === "string" ? c.background : "", workArea: c.workArea ?? null },
            markers: markers.map((m) => ({ time: m.t ?? m.time ?? 0, name: m.name ?? "" })),
          };
        },
        check: async () => {
          const r = call("check_project", {});
          return { ok: r.ok, issues: (r.issues ?? []).map((i) => ({ kind: i.kind ?? i.code ?? "", message: i.message ?? "", ...(i.layerId ? { layerId: i.layerId } : {}), ...(i.ranges ? { ranges: i.ranges } : {}) })) };
        },
        memory: () => run("project_memory", { operation: "list" }),
        remember: (entry) => run("project_memory", { operation: "add", ...entry }),
      },
      compositions: {
        list: async () => compositions(),
        add: async (options) => needId((await one({ type: "add_composition", ...(options ?? {}) })).id ?? options?.id, "pm.compositions.add"),
        duplicate: async (id, newId) => needId((await one({ type: "duplicate_composition", target: id, ...(newId ? { id: newId } : {}) })).id ?? newId, "pm.compositions.duplicate"),
        set: async (patch) => void (await one({ type: "set_composition", patch })),
        with: async (id, fn) => {
          const checked = pm.ids.composition(id);
          return await fn(makePm(checked));
        },
        variant: async (o) => variant(o),
      },
      layers: {
        list: (filter) => layers(filter),
        where: async (test) => (await layers()).filter(test),
        find: async (name) => (await layers()).find((l) => l.name.toLowerCase() === name.toLowerCase()) ?? (await layers()).find((l) => l.name.toLowerCase().includes(name.toLowerCase())),
        get: (idOrIds) => getLayers(idOrIds),
        add: async (type, o = {}) => {
          const r = await one({
            type: "add_layer", layerType: type, ...(o.name ? { name: o.name } : {}), ...(o.start !== undefined ? { from: o.start } : {}), ...(o.duration !== undefined ? { duration: o.duration } : {}),
            ...(o.index !== undefined ? { index: o.index } : {}), ...(o.parent ? { parent: o.parent } : {}), ...(o.blend ? { blend: o.blend } : {}), ...(o.color ? { color: o.color } : {}),
            ...(o.content ? { content: o.content } : {}),
          });
          const id = needId(r.id, "pm.layers.add");
          const props = Object.entries(o.properties ?? {});
          if (props.length) await edit(props.map(([path, value]) => ({ type: "set_property", target: id, path, value, mode: "static" })));
          return id;
        },
        set: async (ids, patch, o) => {
          const { start, ...rest } = patch;
          const p = start !== undefined ? { ...rest, from: start } : rest;
          const extra = o?.preserveHandEdits !== undefined ? { preserveHandEdits: o.preserveHandEdits } : {};
          await edit(list(ids).map((target) => ({ type: "set_layer", target, patch: p, ...extra })));
        },
        remove: async (ids) => void (await one({ type: "delete_layers", targets: list(ids) })),
        group: async (ids, name) => {
          const r = await one({ type: "group_layers", targets: [...ids], ...(name ? { name } : {}) });
          return needId(r.id ?? r.group ?? r.ids?.[0], "pm.layers.group");
        },
        ungroup: async (groups) => void (await one({ type: "ungroup_layers", targets: [...groups] })),
        moveToGroup: async (ids, group) => void (await one({ type: "move_to_group", targets: [...ids], group })),
        reorder: async (id, index) => void (await one({ type: "reorder_layer", target: id, index })),
        reframe: async (clip, o) => {
          if (o?.follow !== undefined && o.follow !== "centre") fail(`follow takes "centre"; following faces comes with the face index.`);
          await reframe(clip);
        },
        select: async (ids, o) => void call("select_layers", { layerIds: [...ids], ...(o?.add ? { add: true } : {}) }),
      },
      cuts: {
        list: async () => (call("get_timeline", { limit: 1, cuts: true }).cuts ?? []).map((c) => ({
          id: c.id, kind: c.kind, reason: c.reason ?? "", words: c.words ?? "", check: c.check ?? null,
          time: c.time, length: c.length, source: c.source, media: c.mediaId ?? null, clip: c.layerId, kept: c.state === "kept",
        })),
        restore: async (id) => {
          if (typeof id !== "string" || !id) fail("pm.cuts.restore(id): give a cut id from pm.cuts.list().");
          const r = video({ operation: "restore_cut", cutId: id });
          return { restored: r.restored, seconds: r.seconds, at: r.at, clip: r.layerId ?? null, joined: r.joined === true, duration: r.compositionDuration };
        },
      },
      timeline: {
        assemble: async (takes, o = {}) => {
          const gap = typeof o.gaps === "number" ? o.gaps : 0;
          const known = media();
          let t = o.at ?? 0;
          const plan = takes.map((take) => {
            const m = known.find((x) => x.id === take.media) ?? fail(`No media asset "${take.media}". pm.media.list() lists them.`);
            const from = take.in ?? 0;
            const to = take.out ?? m.duration ?? fail(`${m.name} has no duration; give its out point.`);
            if (!(to > from)) fail(`A take of ${m.name} ends (${to}) before it starts (${from}).`);
            const at = t;
            t += to - from + gap;
            return { media: take.media, at, from, length: to - from };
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
          return cutClip(clip, ranges, o);
        },
        trim: async (clip, e) => {
          const s = strips().find((x) => x.id === clip) ?? fail(`No layer "${clip}".`);
          void call("edit_video", { operation: "trim", layerId: clip, start: e.start ?? s.from, end: e.end ?? s.end });
        },
        slip: async (clip, sourceIn) => void call("edit_video", { operation: "slip", layerId: clip, sourceIn }),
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
          if (o.ripple === false) return void call("edit_video", { operation: "speed", layerId: clip, speed });
          // Validate before any composition/strip mutation so a refused retime
          // (e.g. a clip with embedded audio) never dirties the timeline first.
          const before = strips();
          const s = before.find((x) => x.id === clip) ?? fail(`No layer "${clip}".`);
          if (s.type !== "video") {
            fail(`Playback speed is supported for video clips (${s.name} is ${s.type}).`);
          }
          if (s.embeddedAudio) {
            fail("Separate embedded audio first: playback speed with sound is not available yet.");
          }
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
          call("edit_video", { operation: "speed", layerId: clip, speed });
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
          const compEnd = call("get_timeline", { limit: 1 }).duration;
          const duration = o.duration ?? Math.min((m.duration ?? m.dur ?? 0) - sourceIn, compEnd - at);
          if (!(duration > 0)) fail(`There is no room for ${m.name ?? asset} at ${at} s: the composition ends at ${compEnd} s.`);
          return needId(video({ operation: "insert", assetId: asset, from: at, sourceIn, duration }).layerId, "pm.timeline.insert");
        },
        move: async (clips, to) => void call("edit_layer_strips", { operation: "move", layerIds: list(clips), ...to }),
        duplicate: async (clips, to) => {
          const ids = call("edit_layer_strips", { operation: "duplicate", layerIds: [...clips], ...to }).layerIds;
          if (!Array.isArray(ids)) fail("pm.timeline.duplicate did not return layer ids.");
          return ids;
        },
        sequence: async (clips, o) => void call("edit_layer_strips", { operation: "sequence", layerIds: [...clips], ...o }),
        align: async (clips, at, edge) => void call("edit_layer_strips", { operation: "align", layerIds: [...clips], at, edge }),
        restack: async (clips, anchor, placement) => void call("edit_layer_strips", { operation: "reorder", layerIds: [...clips], anchorId: anchor, placement }),
        closeGap: async (clips, start, end) => void call("edit_layer_strips", { operation: "close_gap", layerIds: [...clips], start, end }),
        remove: async (clip) => void call("edit_video", { operation: "remove", layerId: clip }),
        separateAudio: async (clip) => needId(video({ operation: "separate_audio", layerId: clip }).audioId, "pm.timeline.separateAudio"),
      },
      properties: {
        set: async (layerId, path, value, o = {}) =>
          void (await one({ type: "set_property", target: layerId, path, value, ...(o.time !== undefined ? { time: o.time } : {}), ...(o.mode ? { mode: o.mode } : {}), ...(o.ease !== undefined ? { ease: ease(o.ease) } : {}), ...(o.hold !== undefined ? { hold: o.hold } : {}), ...(o.preserveHandEdits !== undefined ? { preserveHandEdits: o.preserveHandEdits } : {}) })),
        expression: async (layerId, path, expression) => void (await one({ type: "set_expression", target: layerId, path, expression })),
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
          return (await pm.layers.get(layerId)).effects.filter((e) => e.effect === effect).map((e) => handle(layerId, e.id, effect));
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
      color: {
        grade: async (clips, o = {}) => grade(clips, o),
        list: () => REG.effects.filter((e) => e.category === "Color" || ["applyColorLut", "colorSpaceTransform", "colorProfileConverter", "hdrCompander"].includes(e.id)),
        lut: async (layerId, file, o) => {
          const imported = call("import_media", { path: file });
          const asset = needId(imported.assetId ?? imported.asset?.id ?? imported.id, `Importing ${file}`);
          return pm.effects.add(layerId, "applyColorLut", { ...(o ?? {}), lut: asset });
        },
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
      },
      text: {
        title: async (content, o = {}) => title(content, o),
        add: async (content, o = {}) => {
          const { name, start, duration, x, y, ...style } = o;
          const properties = {};
          if (x !== undefined) properties["position.x"] = x;
          if (y !== undefined) properties["position.y"] = y;
          return pm.layers.add("text", { name: name ?? content.slice(0, 40), ...(start !== undefined ? { start } : {}), ...(duration !== undefined ? { duration } : {}), content: { text: content, ...style }, ...(Object.keys(properties).length ? { properties } : {}) });
        },
        set: async (layerId, patch) => void (await one({ type: "set_content", target: layerId, patch: { ...patch } })),
      },
      captions: {
        generate: async (clips, o) => {
          const r = waitFor("generate_captions", { layerIds: [...clips], ...(o?.style ? { style: o.style } : {}) });
          if (r.status !== "done") fail(r.message ?? `Captions did not finish: ${JSON.stringify(r)}`);
          return { layer: needId(r.layerId, "pm.captions.generate"), cues: Array.isArray(r.cues) ? r.cues.length : r.cues ?? 0 };
        },
        add: async (src, o = {}) => {
          const body = Array.isArray(src) ? { cues: src.map((c) => ({ ...c })) } : { text: src.text, ...(src.format ? { format: src.format } : {}) };
          const r = await one({ type: "add_captions", ...body, ...(o.name ? { name: o.name } : {}), ...(o.style ? { style: typeof o.style === "string" ? { preset: o.style } : o.style } : {}), ...(o.language ? { language: o.language } : {}) });
          return needId(r.id, "pm.captions.add");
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
        style: async (layerId, style) => void (await one({ type: "edit_captions", target: layerId, op: "style", style: typeof style === "string" ? { preset: style } : style })),
        edit: async (layerId, e) => void (await one({ type: "edit_captions", target: layerId, ...e })),
        exportText: async (layerId, format) => {
          const r = call("export_captions", { layerId, format });
          return typeof r === "string" ? r : r.text ?? r.content ?? "";
        },
      },
      media: {
        list: async () => media(),
        understand: async (ids, o = {}) => understand(ids, o),
        shots: async (asset) => shotsOf(media().find((m) => m.id === asset) ?? fail(`No media asset "${asset}". pm.media.list() lists them.`)),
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
        probe: async (s) => probe(await parallel("probe_media", source(s))),
        waveform: async (s, o) => wave(await parallel("media_waveform", { ...source(s), image: false, ...(o ?? {}) })),
        transcribe: async (s, o) => {
          const segments = [];
          let cursor;
          let language = null;
          for (;;) {
            const r = await settled("transcribe_media", { ...source(s), format: "words", ...(o ?? {}), ...(cursor !== undefined ? { cursor } : {}) });
            if (r.status && r.status !== "done" && !r.segments) fail(r.message ?? `Transcription did not finish: ${JSON.stringify(r).slice(0, 300)}`);
            language = r.language ?? language;
            segments.push(...(r.segments ?? []).map((g) => ({ start: g.start, end: g.end, text: g.text, words: words([g]) })));
            if (r.nextCursor == null) break;
            cursor = r.nextCursor;
          }
          return { text: segments.map((g) => g.text.trim()).join(" "), words: segments.flatMap((g) => g.words), segments, language };
        },
        replace: async (asset, path) => void call("replace_media", { assetId: asset, path }),
        rename: async (asset, name) => void call("manage_media", { operation: "rename", assetIds: [asset], name }),
        remove: async (assets) => void call("manage_media", { operation: "delete", assetIds: [...assets] }),
      },
      audio: {
        bed: async (music, o = {}) => bed(music, o),
        duck: async (music, o = {}) => duck(music, o),
        mixLoudness: async (o = {}) => mixLoudness(o),
        set: async (clips, o) => {
          for (const layerId of list(clips)) call("edit_video", { operation: "audio", layerId, ...o });
        },
        loudness: (s) => pm.media.waveform(s),
      },
      look: {
        frames: async (times, o = {}) => {
          // render_frames takes five times a call: more go in batches.
          const out = [];
          for (let i = 0; i < times.length || (i === 0 && !times.length); i += 5) {
            const batch = times.slice(i, i + 5);
            const r = call("render_frames", { times: [...batch], ...(o.width ? { width: o.width } : {}) });
            const at = r.times ?? batch;
            // Times past the end show the last frame, which says so.
            const past = r.pastEnd;
            const label = (t) =>
              past && t === past.lastFrame
                ? `frame at ${t} s (the last frame: ${past.asked.join(", ")} s ${past.asked.length === 1 ? "is" : "are"} past the ${past.duration} s end)`
                : `frame at ${t} s`;
            out.push(...framesOf(r, (j) => ({ label: label(at[j]), time: at[j] })));
          }
          return out;
        },
        sheet: async (of, o = {}) => {
          const target = of === "composition" ? { target: "composition" } : source(of);
          const r = call("media_contact_sheet", { ...target, ...o });
          return framesOf(r, () => ({ label: of === "composition" ? "contact sheet of the composition" : "contact sheet", time: null }))[0] ?? fail("The contact sheet came back without an image.");
        },
        source: async (of, times, o = {}) => {
          const r = call("sample_media_frames", { ...source(of), times: [...times], ...(o.quality ? { quality: o.quality } : {}) });
          const f = r.frames ?? [];
          return framesOf(r, (i) => ({ label: `source frame at ${f[i]?.time ?? times[i]} s`, time: f[i]?.time ?? times[i] }));
        },
      },
      markers: {
        list: async () => (call("get_project_state", { layerLimit: 1, propertyLimit: 1, keyframeLimit: 0 }).markers ?? []).map((m) => ({ time: m.t ?? m.time ?? 0, name: m.name ?? "" })),
        add: async (time, name) => void (await one({ type: "add_marker", time, ...(name ? { name } : {}) })),
        remove: async (index) => void (await one({ type: "remove_marker", index })),
      },
      scene3d: {
        get: () => run("get_3d_scene", {}),
        edit: (args) => run("edit_3d", args),
      },
      exports: {
        video: async (o = {}) => {
          const { composition, ...rest } = o;
          let r = call("export_video", composition ? { ...rest, compositionId: composition } : rest);
          while (r.status === "running" && r.jobId) r = call("export_video", { jobId: r.jobId });
          return { ...r, status: r.status ?? "done", path: r.path ?? r.file ?? null };
        },
        project: (o) => run("export_project", o ?? {}),
      },
      commands: {
        list: async (query) => {
          const r = call("list_commands", query ? { query } : {});
          return (r.commands ?? []).map((c) => ({ id: c.command, title: c.label ?? c.command, menu: c.menu ?? "", keys: c.keys ?? [], enabled: c.enabled !== false, checked: !!c.checked, args: c.args ?? [] }));
        },
        run: (id, args) => run("run_command", { command: id, ...(args ? { args: [...args] } : {}) }),
      },
      extensions: {
        validateEffect: (definition) => run("validate_effect", { definition }),
        updateSvg: async (l) => void call("update_svg_from_file", { layerId: l }),
        publish: (a) => run("publish_extensions", a),
        fork: (a) => run("fork_builtin_extension", a),
        rebase: (a) => run("stage_fork_rebase", a),
        store: {
          search: (a) => run("store_search", a),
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
          const panels = (l.registeredPanels ?? []).filter((p) => !UI_CHROME.some(([id]) => id === p.id)).map((p) => {
            const where = at.get(p.id);
            const fork = UI_FORKS.includes(p.id) ? p.id : null;
            const settings = p.id === "settings";
            const notes = [];
            if (settings) notes.push("Settings is reserved for Powermove: it can't be forked, replaced or placed by an agent.");
            else if (!fork) notes.push(UI_NATIVE.includes(p.id)
              ? "A native panel with no shipped extension source: build a replacement panel beside it, or extend it through its slots and header."
              : "An extension panel: change it by editing its extension in the staging folder and publishing it (built-in panels fork; extensions are already yours to edit).");
            return {
              id: p.id, kind: "panel", title: p.title ?? p.id,
              state: where ? (where.collapsed ? "collapsed" : "shown") : "closed",
              dock: where ? { id: where.id, index: where.index } : null,
              commands: of(p.id),
              can: { read: true, act: true, place: !settings, fork: !!fork, extend: !settings },
              fork, extend: settings ? UI_EXTEND.settings : UI_PANEL_EXTEND(p.id), notes,
            };
          });
          const chrome = UI_CHROME.map(([id, kind, title, can, notes]) => ({
            id, kind, title, state: "live", dock: null,
            commands: id === "commands" || id === "menus" ? [] : of(id),
            can: { ...can }, fork: null, extend: UI_EXTEND[id], notes: [...notes],
          }));
          return [...panels, ...chrome];
        };
        const keymap = () => {
          const stored = uiCall({ op: "keymap" });
          const rows = uiCommands(call).filter((c) => (c.keys ?? []).length).map((c) => ({ command: c.command, args: c.args ?? [], label: c.label ?? c.command, keys: c.keys }));
          return { preset: stored.keymap.preset, presets: stored.presets, own: stored.keymap.bindings ?? [], commands: rows };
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
        const control = (panel, ref) => {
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
            const ref = control(id, args.control);
            return call("interact_panel", { panelId: id, ref, action: command, ...(args.value !== undefined ? { value: String(args.value) } : {}), ...(args.key ? { key: args.key } : {}) });
          }
          if (args !== undefined && !Array.isArray(args)) fail(`pm.ui.act(${JSON.stringify(id)}, ${JSON.stringify(command)}, args): app command args are a list.`);
          return call("run_command", { command, ...(args ? { args: [...args] } : {}) });
        };
        const write = (name, docks) => call("set_panel_layout", {
          name: String(name).slice(0, 80),
          docks: docks.filter((d) => d.id === "center" || (d.panels ?? []).length).map((d) => ({
            id: d.id,
            ...(d.id !== "center" && typeof d.size === "number" ? { size: Math.min(720, Math.max(160, d.size)) } : {}),
            panels: (d.panels ?? []).map((p) => ({ id: p.id, ...(typeof p.size === "number" && p.flex !== true ? { size: Math.min(1200, Math.max(72, p.size)) } : { flex: true }) })),
          })),
        });
        const place = async (id, placement) => {
          if (id === "workspace") {
            if (!isObj(placement) || !Array.isArray(placement.docks)) fail("pm.ui.place(\"workspace\", layout): pass { name?, docks } as pm.ui.read(\"workspace\") returns it.");
            return write(placement.name ?? `${placement.workspace?.name ?? "Workspace"} (agent)`, placement.docks);
          }
          if (placement === "open" || placement === "focus") return call("open_panel", { panelId: id });
          const l = layout();
          const docks = ["left", "center", "right", "bottom"].map((dock) => {
            const d = (l.docks ?? []).find((x) => x.id === dock);
            return { id: dock, size: d?.size ?? null, panels: (d?.panels ?? []).filter((p) => p.id !== id).map((p) => ({ id: p.id, size: p.size, flex: p.flex })) };
          });
          const name = l.workspace?.name ?? "Workspace";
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
            case "workspace": return layout();
            case "keymap": return keymap();
            case "commands":
            case "menus": return { commands: uiCommands(call).map((c) => ({ id: c.command, title: c.label ?? c.command, menu: c.menu ?? "", keys: c.keys ?? [], enabled: c.enabled !== false, checked: !!c.checked, args: c.args ?? [] })), extend: UI_EXTEND[id] };
            case "settings": return { settings: uiCall({ op: "settings" }), note: "Settings is the person's; the keymap is its writable part (pm.ui.bind). Credentials are left out." };
            case "toolbar":
            case "statusBar":
            case "themes": {
              const settings = uiCall({ op: "settings" });
              return { surface: id, extend: UI_EXTEND[id], ...(id === "themes" ? { themeMode: settings.themeMode ?? null } : {}),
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
        return { surfaces, read, act, place, bind, present, presented };
      })(),
      edit: async (commands, o) => {
        const r = call("apply_commands", { commands: [...commands], ...(o?.label ? { label: o.label } : {}), ...(o?.composition ? { compositionId: o.composition } : {}) });
        return (r.results ?? []).map((x) => ({ ok: x.ok !== false, data: x.data ?? {} }));
      },
    };
    checkArgs(pm, (id) => ({ media: media().some((m) => m.id === id), layer: strips().some((s) => s.id === id) }));
    return deepFreeze(pm);
  };

  // Each pm function's id parameters: "name:kind" by position, or
  // { name: { key: kind } } for an options object. Kinds: layer, layers (one
  // or a list), layerList, layerOrRanges, media, mediaList, medias (one or a list), source,
  // sourceOrComposition, composition; "?" allows undefined (and null).
  const ARGS = {
    "layers.get": ["ids:layers"], "layers.set": ["ids:layers"], "layers.remove": ["ids:layers"],
    "layers.group": ["ids:layerList"], "layers.ungroup": ["groups:layerList"], "layers.moveToGroup": ["ids:layerList", "group:layer?"],
    "layers.reorder": ["id:layer"], "layers.reframe": ["clip:layer"], "layers.select": ["ids:layerList"],
    "timeline.split": ["clip:layer"], "timeline.cut": ["clip:layerOrRanges"], "timeline.trim": ["clip:layer"], "timeline.slip": ["clip:layer"],
    "timeline.remap": ["clip:layer"], "timeline.speed": ["clip:layer"], "timeline.remove": ["clip:layer"], "timeline.separateAudio": ["clip:layer"],
    "timeline.move": ["clips:layers"], "timeline.duplicate": ["clips:layerList"], "timeline.sequence": ["clips:layerList"],
    "timeline.align": ["clips:layerList"], "timeline.closeGap": ["clips:layerList"], "timeline.restack": ["clips:layerList", "anchor:layer"],
    "timeline.insert": ["asset:media"],
    "properties.set": ["layer:layer"], "properties.expression": ["layer:layer"],
    "keyframes.set": ["layer:layer"], "keyframes.simplify": ["layers:layerList?"],
    "effects.add": ["layer:layer"], "effects.on": ["layer:layer"], "effects.get": ["layer:layer"],
    "color.grade": ["clips:layerList"], "color.lut": ["layer:layer"],
    "transitions.set": ["clip:layer", "edge", "transition", { options: { with: "layer" } }], "transitions.clear": ["clip:layer"],
    "text.set": ["layer:layer"],
    "captions.generate": ["clips:layerList"], "captions.cues": ["layer:layer"], "captions.style": ["layer:layer"],
    "captions.edit": ["layer:layer"], "captions.exportText": ["layer:layer"],
    "media.understand": ["assets:medias?"], "media.shots": ["asset:media"], "media.rename": ["asset:media"],
    "media.replace": ["asset:media"], "media.remove": ["assets:mediaList"],
    "media.probe": ["source:source"], "media.waveform": ["source:source"], "media.transcribe": ["source:source"], "media.query": ["source:source"],
    "audio.bed": ["music:media"], "audio.duck": ["music:layer"], "audio.set": ["clips:layers"], "audio.loudness": ["source:source"],
    "audio.mixLoudness": [{ options: { composition: "composition" } }],
    "look.sheet": ["of:sourceOrComposition"], "look.source": ["of:source"],
    "extensions.updateSvg": ["layer:layer"],
    "compositions.with": ["id:composition"], "compositions.duplicate": ["id:composition"],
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
