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
  const parallel = (tool, args) =>
    new Promise((resolve, reject) => {
      const id = begin(tool, JSON.stringify(scoped(tool, args)));
      waiting.set(id, { resolve, reject });
    });
  const settled = async (tool, args) => {
    for (;;) {
      const r = await parallel(tool, args);
      if (r.status !== "transcribing" && r.status !== "running") return r;
    }
  };
  const REG = __registry;
  const HELP = __help;
  // pm.compositions.use: the composition the composition tools target.
  let scope = null;
  const scoped = (tool, args) =>
    scope !== null && REG.compositionTools.includes(tool) && (args ?? {}).compositionId === undefined
      ? { ...(args ?? {}), compositionId: scope }
      : args ?? {};
  const call = (tool, args) => JSON.parse(raw(tool, JSON.stringify(scoped(tool, args))));
  // An async wrapper: errors reject the promise at the call's own await.
  const run = (tool, args) => new Promise((resolve) => resolve(call(tool, args)));
  const edit = async (commands, label) => {
    const result = call("apply_commands", label ? { commands, label } : { commands });
    return result;
  };
  const one = async (command) => {
    const result = await edit([command]);
    const first = (result.results ?? [])[0];
    return first?.data ?? {};
  };
  // edit_video answers {applied, clip: {layerId, tailId, audioId, pieceIds, …}, revision}.
  const video = (args) => {
    const r = call("edit_video", args);
    return r.clip ?? r;
  };
  const list = (ids) => (Array.isArray(ids) ? [...ids] : [ids]);
  const fail = (message) => {
    throw new Error(message);
  };
  const near = (written, values) => {
    const w = String(written).toLowerCase();
    return values
      .map((v) => [v, String(v).toLowerCase()])
      .sort(([, a], [, b]) => (a.includes(w) || w.includes(a) ? -1 : 0) - (b.includes(w) || w.includes(b) ? -1 : 0))
      .map(([v]) => v)
      .slice(0, 8);
  };

  // ── reads ──
  const strips = () => {
    const out = [];
    let offset = 0;
    for (;;) {
      const page = call("get_timeline", { offset, limit: 500 });
      out.push(...page.strips);
      if (page.nextOffset == null) return out;
      offset = page.nextOffset;
    }
  };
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
  const layers = async (filter) => strips().map(layer).filter((l) => matches(l, filter));
  // Keyframe times are composition seconds in pm; the kernel keeps them in
  // the layer's own time, from its start.
  const local = (layerId, keys) => {
    const from = strips().find((x) => x.id === layerId)?.from ?? 0;
    return keys.map((k) => ({ ...k, time: k.time - from }));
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
  const instanceOf = (e) => ("effect" in e && "layer" in e ? { layer: e.layer, id: e.id } : fail("Pass an effect from pm.effects.add or pm.effects.on."));
  const ease = (e) => e;
  const source = (s) => ("asset" in s ? { assetId: s.asset } : { layerId: s.clip });
  const waitFor = (tool, args) => {
    // Speech jobs answer within seconds inside a script; ask again while running.
    for (;;) {
      const r = call(tool, args);
      if (r.status !== "transcribing" && r.status !== "running") return r;
      if (r.jobId && tool === "generate_captions") args = { jobId: r.jobId };
    }
  };
  const words = (segments) => segments.flatMap((s) => (s.words ?? []).map((w) => (Array.isArray(w) ? { text: w[0], start: w[1], end: w[2] } : w)));

  const pm = {
    help: (topic) => HELP[topic ?? "overview"] ?? fail(`No help topic "${topic}". Topics: ${Object.keys(HELP).filter((t) => !t.startsWith("effect:")).join(", ")}, effect:<id>.`),
    ids: {
      layer: (id) => (strips().some((s) => s.id === id) ? id : fail(`No layer "${id}" in this composition. pm.layers.list() lists them.`)),
      composition: (id) => (compositions().some((c) => c.id === id) ? id : fail(`No composition "${id}". pm.compositions.list() lists them.`)),
      media: (id) => (media().some((m) => m.id === id) ? id : fail(`No media asset "${id}". pm.media.list() lists them.`)),
    },
    project: {
      state: async () => {
        const s = call("get_project_state", { layerLimit: 1, propertyLimit: 1, keyframeLimit: 0, cueLimit: 0 });
        const markers = s.markers ?? [];
        const c = s.composition;
        // composition.id is the project's; the composition's own id is the open (or used) one in compositions.
        const comps = s.compositions ?? [];
        const own = (scope !== null ? comps.find((x) => x.id === scope) : comps.find((x) => x.open)) ?? comps[0];
        return {
          revision: c.revision, projectId: c.id, playhead: c.playhead, selection: s.selection?.layers ?? [], layerCount: s.layerCount,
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
      add: async (options) => (await one({ type: "add_composition", ...(options ?? {}) })).id ?? options?.id,
      duplicate: async (id, newId) => (await one({ type: "duplicate_composition", target: id, ...(newId ? { id: newId } : {}) })).id ?? newId,
      set: async (patch) => void (await one({ type: "set_composition", patch })),
      use: (id) => {
        scope = id;
      },
    },
    layers: {
      list: (filter) => layers(filter),
      where: async (test) => (await layers()).filter(test),
      find: async (name) => (await layers()).find((l) => l.name.toLowerCase() === name.toLowerCase()) ?? (await layers()).find((l) => l.name.toLowerCase().includes(name.toLowerCase())),
      get: async (id) => {
        const s = strips().find((x) => x.id === id) ?? fail(`No layer "${id}".`);
        const props = [];
        let offset = 0;
        let item;
        for (;;) {
          const r = call("get_project_state", { layerId: id, propertyOffset: offset, propertyLimit: 200, keyframeLimit: 200 });
          item = r.layers[0];
          props.push(...item.properties);
          if (item.nextPropertyOffset == null) break;
          offset = item.nextPropertyOffset;
        }
        return {
          ...layer(s),
          properties: props.map((p) => ({ path: p.path, value: p.value, keyframes: (p.keyframes ?? []).map((k) => ({ time: k.compositionTime ?? k.time, value: k.value })), expression: p.expression ?? null })),
          effects: (item.effects ?? []).map((e) => ({ id: e.id, layer: id, effect: e.type, label: effectInfo(e.type)?.label ?? e.type, enabled: e.enabled !== false })),
          content: item.content ?? {},
        };
      },
      add: async (type, o = {}) => {
        const r = await one({
          type: "add_layer", layerType: type, ...(o.name ? { name: o.name } : {}), ...(o.start !== undefined ? { from: o.start } : {}), ...(o.duration !== undefined ? { duration: o.duration } : {}),
          ...(o.index !== undefined ? { index: o.index } : {}), ...(o.parent ? { parent: o.parent } : {}), ...(o.blend ? { blend: o.blend } : {}), ...(o.color ? { color: o.color } : {}),
          ...(o.content ? { content: o.content } : {}),
        });
        // Property values are set once the layer exists: creation keeps only
        // transform channels and places some types at the origin.
        const props = Object.entries(o.properties ?? {});
        if (props.length) await edit(props.map(([path, value]) => ({ type: "set_property", target: r.id, path, value, mode: "static" })));
        return r.id;
      },
      set: async (ids, patch) => {
        const { start, ...rest } = patch;
        const p = start !== undefined ? { ...rest, from: start } : rest;
        await edit(list(ids).map((target) => ({ type: "set_layer", target, patch: p })));
      },
      remove: async (ids) => void (await one({ type: "delete_layers", targets: list(ids) })),
      group: async (ids, name) => {
        const r = await one({ type: "group_layers", targets: [...ids], ...(name ? { name } : {}) });
        return r.id ?? r.group ?? r.ids?.[0];
      },
      ungroup: async (groups) => void (await one({ type: "ungroup_layers", targets: [...groups] })),
      moveToGroup: async (ids, group) => void (await one({ type: "move_to_group", targets: [...ids], group })),
      reorder: async (id, index) => void (await one({ type: "reorder_layer", target: id, index })),
      select: async (ids, o) => void call("select_layers", { layerIds: [...ids], ...(o?.add ? { add: true } : {}) }),
    },
    timeline: {
      split: async (clip, at) => video({ operation: "split", layerId: clip, at }).tailId,
      cut: async (clip, ranges, o) => {
        const r = video({ operation: "cut", layerId: clip, ranges: ranges.map((x) => [...x]), ...(o?.words ? { words: o.words.map((w) => [w.text, w.start, w.end]) } : {}) });
        return { removed: r.removedSeconds ?? 0, cuts: (r.cut ?? []).length, clips: r.pieceIds ?? [], duration: r.compositionDuration ?? 0 };
      },
      trim: async (clip, e) => {
        // The tool takes both edges: the one not given stays where it is.
        const s = strips().find((x) => x.id === clip) ?? fail(`No layer "${clip}".`);
        void call("edit_video", { operation: "trim", layerId: clip, start: e.start ?? s.from, end: e.end ?? s.end });
      },
      slip: async (clip, sourceIn) => void call("edit_video", { operation: "slip", layerId: clip, sourceIn }),
      speed: async (clip, speed) => void call("edit_video", { operation: "speed", layerId: clip, speed }),
      insert: async (asset, o = {}) => {
        // Placed at `at` for its whole source (from sourceIn), up to the composition's end.
        const at = o.at ?? 0;
        const sourceIn = o.sourceIn ?? 0;
        const media = (call("list_media", { assetId: asset }).assets ?? [])[0] ?? fail(`No media asset "${asset}".`);
        const compEnd = call("get_timeline", { limit: 1 }).duration;
        const duration = o.duration ?? Math.min((media.duration ?? media.dur ?? 0) - sourceIn, compEnd - at);
        if (!(duration > 0)) fail(`There is no room for ${media.name ?? asset} at ${at} s: the composition ends at ${compEnd} s.`);
        return video({ operation: "insert", assetId: asset, from: at, sourceIn, duration }).layerId;
      },
      move: async (clips, to) => void call("edit_layer_strips", { operation: "move", layerIds: list(clips), ...to }),
      duplicate: async (clips, to) => call("edit_layer_strips", { operation: "duplicate", layerIds: [...clips], ...to }).layerIds,
      sequence: async (clips, o) => void call("edit_layer_strips", { operation: "sequence", layerIds: [...clips], ...o }),
      align: async (clips, at, edge) => void call("edit_layer_strips", { operation: "align", layerIds: [...clips], at, edge }),
      restack: async (clips, anchor, placement) => void call("edit_layer_strips", { operation: "reorder", layerIds: [...clips], anchorId: anchor, placement }),
      closeGap: async (clips, start, end) => void call("edit_layer_strips", { operation: "close_gap", layerIds: [...clips], start, end }),
      remove: async (clip) => void call("edit_video", { operation: "remove", layerId: clip }),
      separateAudio: async (clip) => video({ operation: "separate_audio", layerId: clip }).audioId,
    },
    properties: {
      set: async (layerId, path, value, o = {}) =>
        void (await one({ type: "set_property", target: layerId, path, value, ...(o.time !== undefined ? { time: o.time } : {}), ...(o.mode ? { mode: o.mode } : {}), ...(o.ease !== undefined ? { ease: ease(o.ease) } : {}), ...(o.hold !== undefined ? { hold: o.hold } : {}) })),
      expression: async (layerId, path, expression) => void (await one({ type: "set_expression", target: layerId, path, expression })),
    },
    keyframes: {
      set: async (layerId, path, keys, o) =>
        void (await one({ type: "replace_keyframes", target: layerId, path, keyframes: local(layerId, keys), ...(o?.replace === false ? { replace: false } : {}) })),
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
        const h = handle(layerId, r.effectId, effect);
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
      list: () => REG.effects.filter((e) => e.category === "Color" || ["applyColorLut", "colorSpaceTransform", "colorProfileConverter", "hdrCompander"].includes(e.id)),
      lut: async (layerId, file, o) => {
        const imported = call("import_media", { path: file });
        const asset = imported.assetId ?? imported.asset?.id ?? imported.id;
        if (!asset) fail(`Importing ${file} did not return an asset id.`);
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
        return { layer: r.layerId, cues: Array.isArray(r.cues) ? r.cues.length : r.cues ?? 0 };
      },
      add: async (src, o = {}) => {
        const body = Array.isArray(src) ? { cues: src.map((c) => ({ ...c })) } : { text: src.text, ...(src.format ? { format: src.format } : {}) };
        const r = await one({ type: "add_captions", ...body, ...(o.name ? { name: o.name } : {}), ...(o.style ? { style: typeof o.style === "string" ? { preset: o.style } : o.style } : {}), ...(o.language ? { language: o.language } : {}) });
        return r.id;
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
      add: async (path, o = {}) => {
        if (o.place === false) {
          const r = call("import_media", { path });
          return { asset: r.assetId ?? r.asset?.id ?? r.id, layer: null };
        }
        const r = call("import_media_to_timeline", { path, ...(o.at !== undefined ? { at: o.at } : {}), ...(o.svg ? { svgMode: o.svg } : {}), ...(o.sequenceFps ? { sequence: { fps: o.sequenceFps } } : {}) });
        return { asset: r.assetId, layer: r.layerId ?? null };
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
      set: async (clip, o) => void call("edit_video", { operation: "audio", layerId: clip, ...o }),
      loudness: (s) => pm.media.waveform(s),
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
      video: async (o) => {
        let r = call("export_video", o ?? {});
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
    edit: async (commands, o) => {
      const r = call("apply_commands", { commands: [...commands], ...(o?.label ? { label: o.label } : {}), ...(o?.composition ? { compositionId: o.composition } : {}) });
      return (r.results ?? []).map((x) => ({ ok: x.ok !== false, data: x.data ?? {} }));
    },
  };
  const compositions = () => {
    // Every composition, whichever one pm.compositions.use targets.
    const s = JSON.parse(raw("get_project_state", JSON.stringify({ indexOnly: true, layerLimit: 1 })));
    const comps = s.compositions ?? [s.composition];
    const open = s.composition.id;
    return comps.map((c) => ({ id: c.id, name: c.name ?? "", width: c.width ?? c.w, height: c.height ?? c.h, fps: c.fps, duration: c.duration ?? c.dur, open: c.id === open }));
  };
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
  const deepFreeze = (o) => {
    for (const v of Object.values(o)) if (v && typeof v === "object") deepFreeze(v);
    return Object.freeze(o);
  };
  globalThis.pm = deepFreeze(pm);
}
