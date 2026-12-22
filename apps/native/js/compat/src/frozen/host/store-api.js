// Extracted from v1.2.0 apps/desktop/src/renderer/sandbox/shim-api.ts.
import { createSubscriber } from "svelte/reactivity";
import { createRpc, serializeRpcError } from "./sandbox-rpc";
import { install as installEase } from "./ease-runtime";
import {
  CHANNELS_3D,
  projectPoint,
  inversePlane,
} from "../reference/legacy/core/space-3d";
export class PermissionError extends Error {
  code = "full-access";
  constructor(member, alternative = "project.apply or commands") {
    super(
      `${member} requires full access. Use ${alternative} in a sandboxed extension.`,
    );
    this.name = "PermissionError";
  }
}
export class ProjectWritePermissionError extends Error {
  code = "project:write";
  constructor(member) {
    super(
      `${member} requires project:write permission. Without it, commands.run may call only commands this extension registered.`,
    );
    this.name = "PermissionError";
  }
}
export const sandboxControl = (api) => api.__sandbox;
const REPORT_CAP = 50;
export function sandboxReporter(rpc) {
  const counts = new Map();
  return (kind, member) => {
    const key = `${kind}:${member}`;
    const count = (counts.get(key) ?? 0) + 1;
    counts.set(key, count);
    if (count > REPORT_CAP) return;
    try {
      rpc.notify("sandbox-report", { kind, member });
    } catch {
      /* port closed */
    }
  };
}
const trustedOnly = (name, report, alternative) =>
  new Proxy(
    {},
    {
      has(_target, member) {
        if (typeof member === "symbol") return false;
        report("permission", `${name}.${member}`);
        return false;
      },
      get(_target, member) {
        if (member === "then" || typeof member === "symbol") return undefined;
        report("permission", `${name}.${member}`);
        throw new PermissionError(`${name}.${member}`, alternative);
      },
    },
  );
/** A sandbox-safe namespace whose other members are trusted-only (`api.ui`, `api.media`). */
const partlyTrusted = (name, safe, report) =>
  new Proxy(safe, {
    has(target, member) {
      if (member in target) return true;
      if (typeof member !== "symbol") report("permission", `${name}.${member}`);
      return false;
    },
    get(target, member, receiver) {
      if (
        typeof member === "symbol" ||
        member === "then" ||
        member === "toJSON" ||
        member in target
      )
        return Reflect.get(target, member, receiver);
      report("permission", `${name}.${member}`);
      throw new PermissionError(`${name}.${member}`);
    },
  });
/* Promise members any caller may touch; reading anything else off a pending
   result (`.ok`, `.length`, iterating, string coercion) is sync-era code. */
const PROMISE_MEMBERS = new Set([
  "then",
  "catch",
  "finally",
  "constructor",
  Symbol.toStringTag,
]);
/** Wrap a Promise so a synchronous read of its "value" is reported, then behaves exactly like the Promise. */
export function watchPromise(promise, member, report) {
  let reported = false;
  return new Proxy(promise, {
    get(target, key) {
      if (!PROMISE_MEMBERS.has(key) && !reported) {
        reported = true;
        report("async", member);
      }
      const value = Reflect.get(target, key, target);
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
}
export function panelInfo(def) {
  const info = {
    id: String(def.id),
    title:
      typeof def.title === "string" && def.title ? def.title : String(def.id),
  };
  if (typeof def.icon === "string") info.icon = def.icon;
  for (const key of ["size", "min"])
    if (typeof def[key] === "number" && Number.isFinite(def[key]))
      info[key] = def[key];
  for (const key of ["flush", "noscroll"])
    if (def[key] === true) info[key] = true;
  return info;
}
const VIEW_READS = new Set([
  "storage.get",
  "assets.get",
  "assets.readText",
  "media.getImportDefaults",
  "ui.icon",
  "panels.isOpen",
]);
/*
 * A reactive read calls `read()`: inside a template, $derived or $effect that
 * subscribes the reader (the first one runs `start`), anywhere else it does
 * nothing. `bump()` re-runs the current readers; with none it is a null check.
 */
function reactiveSource(start) {
  let update = null;
  const read = createSubscriber((next) => {
    update = next;
    start?.();
    return () => {
      update = null;
    };
  });
  return { read, bump: () => update?.(), live: () => update !== null };
}
/*
 * Callback handles in the replies to a callback the host asks again and
 * again (palette queries, menu opens). Replies can land in any order and the
 * host keeps the one for the newest call it made, so handles are kept by the
 * order the calls were made, not the order they answered: the two newest
 * replies stay runnable, and a reply two newer ones already beat creates none.
 */
function replyHandles(handle, release) {
  let issued = 0,
    disposed = false;
  let kept = [];
  return {
    issue: () => ++issued,
    answer(seq, build) {
      if (disposed || kept.filter((reply) => reply.seq > seq).length >= 2)
        return [];
      const ids = [];
      let items;
      try {
        items = build((fn) => {
          const id = handle(fn);
          ids.push(id);
          return id;
        });
      } catch (error) {
        for (const id of ids) release(id);
        throw error;
      }
      kept = [...kept, { seq, ids }].sort((a, b) => b.seq - a.seq);
      for (const reply of kept.splice(2))
        for (const id of reply.ids) release(id);
      return items;
    },
    dispose() {
      disposed = true;
      for (const reply of kept.splice(0))
        for (const id of reply.ids) release(id);
    },
  };
}
/* The runtime iframe is hidden, where a frame callback may never come; the timer bounds the wait. */
function nextFrame(fn) {
  let done = false;
  const run = () => {
    if (!done) {
      done = true;
      fn();
    }
  };
  if (typeof requestAnimationFrame === "function") requestAnimationFrame(run);
  setTimeout(run, 50);
}
function deepFreeze(value) {
  if (value && typeof value === "object" && !Object.isFrozen(value)) {
    Object.freeze(value);
    for (const item of Object.values(value)) deepFreeze(item);
  }
  return value;
}
/** A per-iframe API. Only serializable values and callback ids cross the port. */
export function createSandboxAPI(rpc, init, mode = "runtime") {
  const state = {
    ...init.state,
    selection: deepFreeze(init.state.selection ?? null),
  };
  const theme = {
    active: init.theme.id ?? init.activeTheme ?? "",
    scheme: init.theme.scheme,
  };
  /** True while a view's `activate` replays; see the mode comment above. */
  let quiet = false;
  const panelPorts = new Map();
  const disposers = [];
  const registrations = new Set();
  let registrationFailure;
  const vars = Object.freeze({ ...init.vars });
  const local = new Map();
  let catalog = init.catalog;
  const list = (kind) => {
    const merged = new Map(
      (catalog?.[kind] ?? []).map((item) => [item.id, item]),
    );
    for (const [id, item] of local.get(kind) ?? []) merged.set(id, item);
    return [...merged.values()];
  };
  const easeRuntime = {};
  installEase(easeRuntime);
  const clamp = (value, min, max) => Math.max(min, Math.min(max, value));
  const util = {
    round: (value, places = 2) =>
      Math.round(value * 10 ** places) / 10 ** places,
    clamp,
    lerp: (from, to, amount) => from + (to - from) * amount,
    snapF: (time, fps) => Math.round(time * fps) / fps,
    tc: (seconds, fps = 30, showFrames = true) => {
      let frame = Math.round(Math.abs(seconds) * fps);
      const ff = frame % fps;
      frame = Math.floor(frame / fps);
      const pad = (n) => String(n).padStart(2, "0");
      return `${seconds < 0 ? "-" : ""}${frame >= 3600 ? `${pad(Math.floor(frame / 3600))}:` : ""}${pad(Math.floor(frame / 60) % 60)}:${pad(frame % 60)}${showFrames ? `:${pad(ff)}` : ""}`;
    },
    parseTc: (value, fps = 30) => {
      const parts = String(value).trim().split(":").map(Number);
      if (parts.some(Number.isNaN)) return null;
      if (parts.length === 4)
        return (
          (parts[0] ?? 0) * 3600 +
          (parts[1] ?? 0) * 60 +
          (parts[2] ?? 0) +
          (parts[3] ?? 0) / fps
        );
      if (parts.length === 3)
        return (parts[0] ?? 0) * 60 + (parts[1] ?? 0) + (parts[2] ?? 0) / fps;
      if (parts.length === 2) return (parts[0] ?? 0) + (parts[1] ?? 0) / fps;
      return parts[0] ?? null;
    },
    uid: (prefix = "l") => `${prefix}${Math.random().toString(36).slice(2, 9)}`,
    hex2rgb: (hex) => {
      const text = hex.replace("#", "");
      const full =
        text.length === 3 || text.length === 4
          ? [...text].map((c) => c + c).join("")
          : text;
      return [0, 2, 4].map(
        (i) => (parseInt(full.slice(i, i + 2), 16) || 0) / 255,
      );
    },
    rgb2hex: (r, g, b) =>
      `#${[r, g, b]
        .map((v) =>
          clamp(Math.round(v * 255), 0, 255)
            .toString(16)
            .padStart(2, "0"),
        )
        .join("")}`,
  };
  const report = sandboxReporter(rpc);
  const restricted =
    (name) =>
    (..._args) => {
      report("permission", name);
      throw new PermissionError(
        name,
        "project.apply or the pure matrix helpers",
      );
    };
  const send = (method, ...args) => {
    if (
      quiet &&
      method === "invoke" &&
      !VIEW_READS.has(`${args[0]}.${args[1]}`)
    )
      return Promise.resolve(undefined);
    if (
      method === "invoke" &&
      !init.manifest.permissions?.includes("project:write")
    ) {
      const [namespace, member, params] = args;
      const command = Array.isArray(params) ? params[0] : undefined;
      if (
        (namespace === "project" && member !== "snapshot") ||
        namespace === "transport" ||
        (namespace === "commands" &&
          typeof command === "string" &&
          !command.startsWith(`${init.id}.`) &&
          !command.startsWith(`${init.id}-`))
      )
        return Promise.reject(
          new ProjectWritePermissionError(
            `${String(namespace)}.${String(member)}`,
          ),
        );
    }
    return rpc.call(method, ...args);
  };
  /* Methods that return a value synchronously in-realm and a Promise here.
       apiVersion 3 code awaits them; older code that reads the result at once
       gets undefined, and the sandbox check names the method. */
  const legacy = init.apiVersion < 3;
  const later = (member, method, ...args) => {
    const promise = send(method, ...args);
    return legacy ? watchPromise(promise, member, report) : promise;
  };
  const fire = (method, ...args) => {
    void send(method, ...args).catch((error) => {
      try {
        rpc.notify("runtime-error", {
          name: error.name,
          message: error.message,
          code: error.code,
        });
      } catch {
        /* port closed during teardown */
      }
    });
  };
  const registration = (method, value, handles = [], localValue = value) => {
    const token = crypto.randomUUID();
    const item = localValue;
    if (typeof item?.id === "string") {
      let entries = local.get(method);
      if (!entries) {
        entries = new Map();
        local.set(method, entries);
      }
      entries.set(item.id, item);
    }
    /* A view records registrations for its own lookup only; the runtime owns
           the kernel's copy. Event subscriptions are the exception: they are how
           panel UI hears about the project. */
    const forwarded = mode === "runtime" || method === "events";
    if (forwarded) {
      const pending = send("register", method, token, value);
      registrations.add(pending);
      void pending.then(
        () => registrations.delete(pending),
        (error) => {
          registrations.delete(pending);
          registrationFailure ??= error;
        },
      );
    }
    let disposed = false;
    const dispose = () => {
      if (disposed) return;
      disposed = true;
      if (forwarded) fire("dispose-registration", token);
      if (typeof item?.id === "string") local.get(method)?.delete(item.id);
      for (const handle of handles) rpc.release(handle);
    };
    disposers.push(dispose);
    return { dispose };
  };
  const handle = (fn) => rpc.handle(fn);
  /* Callbacks cannot cross the port, so a toast's `action.run` and
       `onDismiss` go as handles. The host releases them when the toast closes,
       however it closes; one the host refuses releases them here. */
  const toast = (message, options) => {
    if (!options || typeof options !== "object") {
      fire(
        "invoke",
        "ui",
        "toast",
        options === undefined ? [message] : [message, options],
      );
      return;
    }
    if (quiet) return;
    const input = options;
    const value = {};
    for (const [key, item] of Object.entries(input))
      if (key !== "action" && key !== "onDismiss" && typeof item !== "function")
        value[key] = item;
    const ids = [];
    const release = () => {
      for (const id of ids) {
        try {
          rpc.release(id);
        } catch {
          /* port closed */
        }
      }
    };
    try {
      if (input.action && typeof input.action.run === "function") {
        const run = handle(input.action.run);
        ids.push(run);
        value.action = { label: input.action.label, run };
      }
      if (typeof input.onDismiss === "function") {
        const dismiss = handle(input.onDismiss);
        ids.push(dismiss);
        value.onDismiss = dismiss;
      }
    } catch (error) {
      release();
      throw error;
    }
    void send("invoke", "ui", "toast", [message, value]).catch((error) => {
      release();
      raise(error);
    });
  };
  /* The parsed snapshot of the newest generation fetched; see the data plane comment above. */
  let snapshot = null;
  let inflight = null;
  const fetchSnapshot = () =>
    (inflight ??= rpc
      .call("project-snapshot")
      .then((reply) => {
        // `unchanged` names the generation already held here: the copy stands.
        if (
          "unchanged" in reply ||
          (snapshot && reply.generation < snapshot.generation)
        )
          return;
        snapshot =
          "json" in reply
            ? {
                generation: reply.generation,
                value: deepFreeze(JSON.parse(reply.json)),
              }
            : { generation: reply.generation, tooLarge: true };
        reads.project.bump();
      })
      .finally(() => {
        inflight = null;
      }));
  const pullProject = async () => {
    const wanted = state.generation;
    /* A reply the kernel built before the change this document already heard
           about is one generation behind; the next call is not. */
    for (
      let attempt = 0;
      attempt < 3 && !(snapshot && snapshot.generation >= wanted);
      attempt++
    )
      await fetchSnapshot();
    if (!snapshot) throw new Error("project.get() could not read the project");
    if (snapshot.tooLarge)
      throw new Error(
        "The project is larger than the 8 Mi character sandbox snapshot limit, so project.get() is unavailable until it shrinks",
      );
    return snapshot.value;
  };
  /* A `latest()` reader keeps this document's copy at the current generation.
       A drag changes the project on every pointer move, and each pull builds a
       whole-project copy on the host, so pulls wait for the one in flight and
       for the next frame: at most one a frame, the newest change always among
       them. A failed pull leaves what `latest()` returns as it was. */
  let latestBusy = false,
    latestWanted = false;
  const pullLatest = () => {
    if (snapshot && snapshot.generation >= state.generation) return;
    if (latestBusy) {
      latestWanted = true;
      return;
    }
    latestBusy = true;
    void Promise.all([
      pullProject().catch(() => {}),
      new Promise(nextFrame),
    ]).then(() => {
      latestBusy = false;
      if (!latestWanted) return;
      latestWanted = false;
      if (reads.project.live()) pullLatest();
    });
  };
  const reads = {
    time: reactiveSource(),
    playing: reactiveSource(),
    revision: reactiveSource(),
    selection: reactiveSource(),
    project: reactiveSource(pullLatest),
    theme: reactiveSource(),
  };
  const reactive = (source, value) => () => {
    source.read();
    return value();
  };
  const raise = (error) => {
    try {
      rpc.notify("runtime-error", serializeRpcError(error));
    } catch {
      /* port closed */
    }
  };
  /* Listeners live here; the kernel only learns which names have one. */
  const listeners = new Map();
  const listen = (event, fn) => {
    const name = String(event);
    if (typeof fn !== "function")
      throw new TypeError("events.on needs a listener function");
    let entry = listeners.get(name);
    if (!entry) {
      entry = {
        fns: new Set(),
        interest: registration("events", { event: name }),
      };
      listeners.set(name, entry);
    }
    const listener = { fn };
    entry.fns.add(listener);
    const owner = entry;
    let disposed = false;
    const dispose = () => {
      if (disposed) return;
      disposed = true;
      owner.fns.delete(listener);
      if (owner.fns.size || listeners.get(name) !== owner) return;
      listeners.delete(name);
      owner.interest.dispose();
    };
    disposers.push(dispose);
    return { dispose };
  };
  const simpleRegister = (namespace) => (definition) =>
    registration(namespace, definition);
  const menuContributors = new Set();
  const api = {
    id: init.id,
    apiVersion: init.apiVersion,
    manifest: init.manifest,
    effects: {
      register: simpleRegister("effects"),
      list: () => list("effects"),
      get: (id) => list("effects").find((item) => item.id === id),
    },
    transitions: {
      register: simpleRegister("transitions"),
      list: () => list("transitions"),
      get: (id) => list("transitions").find((item) => item.id === id),
    },
    layers: {
      register: simpleRegister("layers"),
      list: () => list("layers"),
      get: (id) => list("layers").find((item) => item.id === id),
    },
    theme: {
      register: simpleRegister("theme"),
      activate: (id) => fire("invoke", "theme", "activate", [id]),
      setScheme: () => {
        report("permission", "theme.setScheme");
        throw new PermissionError("theme.setScheme");
      },
      active: reactive(reads.theme, () => theme.active),
      scheme: reactive(reads.theme, () => theme.scheme),
      list: () => list("theme"),
    },
    keybindings: {
      bind: simpleRegister("keybindings"),
      unbind: (key) => fire("invoke", "keybindings", "unbind", [key]),
      list: () => list("keybindings"),
      chordOf: (event) => {
        const parts = [
          event.metaKey && "cmd",
          event.ctrlKey && "ctrl",
          event.altKey && "alt",
          event.shiftKey && "shift",
          event.key.toLowerCase(),
        ].filter(Boolean);
        return parts.join("+");
      },
    },
    commands: {
      register(def) {
        if (mode === "view") return registration("commands", def, [], def);
        const ids = [handle(def.run)];
        const value = { ...def, run: ids[0] };
        if (def.when) {
          ids.push(handle(def.when));
          value.when = ids[1];
        }
        return registration("commands", value, ids, def);
      },
      run: (id, ...args) =>
        later("commands.run", "invoke", "commands", "run", [id, ...args]),
      has: (id) => list("commands").some((item) => item.id === id),
      list: () => list("commands"),
    },
    status: {
      register(def) {
        if (mode === "view") return registration("status", def, [], def);
        const ids = [handle(def.text)];
        const value = { ...def, text: ids[0] };
        if (def.onClick) {
          ids.push(handle(def.onClick));
          value.onClick = ids[1];
        }
        return registration("status", value, ids, def);
      },
      list: () => list("status"),
    },
    palette: {
      registerProvider(fn) {
        if (mode === "view")
          return registration("palette", { provider: 0 }, [], fn);
        const replies = replyHandles(handle, (id) => rpc.release(id));
        // The entries may be a Promise.
        const id = handle(async (query) => {
          const seq = replies.issue();
          const entries = await fn(query);
          return replies.answer(seq, (hold) =>
            entries.map((entry) => ({ ...entry, run: hold(entry.run) })),
          );
        });
        const registrationHandle = registration("palette", { provider: id }, [
          id,
        ]);
        const disposable = {
          dispose() {
            registrationHandle.dispose();
            replies.dispose();
          },
        };
        disposers.push(disposable.dispose);
        return disposable;
      },
      open: (query) =>
        fire("invoke", "palette", "open", query === undefined ? [] : [query]),
    },
    menus: {
      contribute(location, fn) {
        const own = { location, fn };
        menuContributors.add(own);
        if (mode === "view") {
          const recorded = registration(
            "menus",
            { location, items: 0 },
            [],
            fn,
          );
          return {
            dispose() {
              menuContributors.delete(own);
              recorded.dispose();
            },
          };
        }
        const replies = replyHandles(handle, (id) => rpc.release(id));
        // The items may be a Promise; the host waits for them within its menu deadline.
        const id = handle(async (ctx) => {
          const seq = replies.issue();
          const items = await fn(ctx);
          return replies.answer(seq, (hold) =>
            items.map((entry) =>
              typeof entry === "string" || !entry.run
                ? entry
                : { ...entry, run: hold(entry.run) },
            ),
          );
        });
        const registrationHandle = registration(
          "menus",
          { location, items: id },
          [id],
        );
        const disposable = {
          dispose() {
            menuContributors.delete(own);
            registrationHandle.dispose();
            replies.dispose();
          },
        };
        disposers.push(disposable.dispose);
        return disposable;
        /* Only this extension's own contributions: another's items carry
                   callbacks that belong to its document. A throwing contributor is
                   reported and skipped, as in-realm. */
      },
      collect: (location, ctx = {}) =>
        [...menuContributors].flatMap(({ location: where, fn }) => {
          if (where !== location) return [];
          try {
            const items = fn(ctx);
            return Array.isArray(items) ? items : [];
          } catch (error) {
            raise(error);
            return [];
          }
        }),
      gather: async (location, ctx = {}) =>
        (
          await Promise.all(
            [...menuContributors]
              .filter(({ location: where }) => where === location)
              .map(async ({ fn }) => {
                try {
                  const items = await fn(ctx);
                  return Array.isArray(items) ? items : [];
                } catch (error) {
                  raise(error);
                  return [];
                }
              }),
          )
        ).flat(),
    },
    panels: {
      register(def) {
        if (!def || typeof def.id !== "string" || !def.id)
          throw new Error("panels.register requires an id");
        if (!def.component && typeof def.build !== "function")
          throw new Error(`panel "${def.id}" needs component or build`);
        /* Only layout hints cross. `header`, `moveSlot`, `headless` and
                   `library.render` touch the app's DOM and do not exist for sandboxed
                   panels: the host draws the header from title, and the Library shows
                   the icon on the extension's art. */
        return registration("panels", panelInfo(def), [], def);
      },
      list: () => list("panels").map((item) => item.id),
      open: (id, options) =>
        fire(
          "invoke",
          "panels",
          "open",
          options === undefined ? [id] : [id, options],
        ),
      close: (id) => fire("invoke", "panels", "close", [id]),
      refresh: (id) => fire("invoke", "panels", "refresh", [id]),
      isOpen: (id) =>
        later("panels.isOpen", "invoke", "panels", "isOpen", [id]),
    },
    project: {
      get: () =>
        legacy
          ? watchPromise(pullProject(), "project.get", report)
          : pullProject(),
      latest: reactive(reads.project, () => snapshot?.value),
      revision: reactive(reads.revision, () => state.revision),
      selection: reactive(reads.selection, () => state.selection),
      time: reactive(reads.time, () => state.time),
      playing: reactive(reads.playing, () => state.playing),
      apply: (...args) =>
        later("project.apply", "invoke", "project", "apply", args),
      select: (...args) =>
        later("project.select", "invoke", "project", "select", args),
      setTime: (time) =>
        later("project.setTime", "invoke", "project", "setTime", [time]),
      play: () => later("project.play", "invoke", "project", "play", []),
      pause: () => later("project.pause", "invoke", "project", "pause", []),
      undo: () => later("project.undo", "invoke", "project", "undo", []),
      redo: () => later("project.redo", "invoke", "project", "redo", []),
      snapshot: (...args) => send("invoke", "project", "snapshot", args),
    },
    transport: {
      time: reactive(reads.time, () => state.time),
      playing: reactive(reads.playing, () => state.playing),
      setTime: (time) =>
        later("transport.setTime", "invoke", "project", "setTime", [time]),
      play: () => later("transport.play", "invoke", "project", "play", []),
      pause: () => later("transport.pause", "invoke", "project", "pause", []),
      toggle: () =>
        later(
          "transport.toggle",
          "invoke",
          "project",
          state.playing ? "pause" : "play",
          [],
        ),
      step: (frames) =>
        later("transport.step", "invoke", "transport", "step", [frames]),
    },
    assets: {
      pick: (...args) => send("invoke", "assets", "pick", args),
      import: (...args) => send("invoke", "assets", "import", args),
      importUrl: (url) => send("invoke", "assets", "importUrl", [url]),
      get: (id) => later("assets.get", "invoke", "assets", "get", [id]),
      readText: (id) => send("invoke", "assets", "readText", [id]),
    },
    storage: {
      get: (key) => later("storage.get", "invoke", "storage", "get", [key]),
      set: (key, value) =>
        later("storage.set", "invoke", "storage", "set", [key, value]),
      delete: (key) =>
        later("storage.delete", "invoke", "storage", "delete", [key]),
    },
    media: partlyTrusted(
      "media",
      {
        registerImportDefaults: simpleRegister("media-defaults"),
        getImportDefaults: () =>
          later(
            "media.getImportDefaults",
            "invoke",
            "media",
            "getImportDefaults",
            [],
          ),
      },
      report,
    ),
    events: {
      on: listen,
      emit: (event, payload) =>
        fire("invoke", "events", "emit", [event, payload]),
    },
    ui: partlyTrusted(
      "ui",
      {
        toast,
        confirm: (...args) => send("invoke", "ui", "confirm", args),
        openExternal: (url) => send("invoke", "ui", "openExternal", [url]),
        icon: (...args) => later("ui.icon", "invoke", "ui", "icon", args),
        copy: (text) => send("invoke", "ui", "copy", [text]),
        controls: trustedOnly("ui.controls", report),
        modal: trustedOnly("ui.modal", report),
        menu: trustedOnly("ui.menu", report),
        drag: trustedOnly("ui.drag", report),
        gesture: trustedOnly("ui.gesture", report),
        mount: trustedOnly("ui.mount", report),
      },
      report,
    ),
    vars: {
      get: (key) => vars[key],
      has: (key) => Object.hasOwn(vars, key),
      keys: () => Object.keys(vars),
    },
    extensions: {
      list: () => later("extensions.list", "extensions-list"),
      setUp: (id) => send("invoke", "extensions", "setUp", [id]),
      fork: restricted("extensions.fork"),
      setEnabled: restricted("extensions.setEnabled"),
      remove: restricted("extensions.remove"),
      reload: restricted("extensions.reload"),
      reveal: restricted("extensions.reveal"),
      requestFix: restricted("extensions.requestFix"),
      rebase: restricted("extensions.rebase"),
    },
    log: (level, message, ...data) => rpc.notify("log", level, message, data),
    onDispose: (fn) => {
      disposers.push(fn);
    },
  };
  for (const name of [
    "anim",
    "model",
    "selection",
    "groups",
    "history",
    "edit",
    "inspector",
    "render",
    "uiState",
    "dnd",
    "workspace",
    "services",
    "host",
  ])
    api[name] = trustedOnly(name, report);
  api.util = util;
  api.ease = easeRuntime.Ease;
  api.space3d = {
    CHANNELS_3D,
    projectPoint,
    inversePlane,
    local3D: restricted("space3d.local3D"),
    parent3D: restricted("space3d.parent3D"),
    world3D: restricted("space3d.world3D"),
    is3DLayer: restricted("space3d.is3DLayer"),
    perspectiveAmount: restricted("space3d.perspectiveAmount"),
    planeMatrix: restricted("space3d.planeMatrix"),
    planeContains: restricted("space3d.planeContains"),
  };
  api.on = api.events.on;
  const control = {
    tick(delta, events) {
      if (delta) {
        Object.assign(state, delta);
        if ("selection" in delta)
          state.selection = deepFreeze(delta.selection ?? null);
        for (const key of ["time", "playing", "revision", "selection"])
          if (key in delta) reads[key].bump();
        if ("generation" in delta && reads.project.live()) pullLatest();
      }
      for (const [name, payload] of events ?? []) {
        const entry = listeners.get(name);
        if (entry)
          for (const { fn } of [...entry.fns]) {
            try {
              void fn(payload);
            } catch (error) {
              raise(error);
            }
          }
      }
    },
    theme(next) {
      const active = next.id ?? theme.active;
      if (active === theme.active && next.scheme === theme.scheme) return;
      theme.active = active;
      theme.scheme = next.scheme;
      reads.theme.bump();
    },
    catalog(next) {
      if (next && typeof next === "object") catalog = next;
    },
    ready: async () => {
      await Promise.all([...registrations]);
      if (registrationFailure) throw registrationFailure;
    },
    dispose() {
      for (const port of panelPorts.values()) port.close();
      panelPorts.clear();
      for (const fn of disposers.reverse()) fn();
    },
    setQuiet(on) {
      quiet = on;
    },
    panel: (id) => local.get("panels")?.get(id),
    /* Runtime side of the brokered port: the kernel hands the runtime one end
           and the panel's view iframe the other, so they talk directly. */
    mountPanel(panelId, token, port) {
      panelPorts.get(token)?.close();
      panelPorts.set(
        token,
        createRpc(port, {
          definition(id) {
            if (id !== panelId) return null;
            const def = local.get("panels")?.get(id);
            return def
              ? {
                  ...panelInfo(def),
                  kind: def.component ? "component" : "build",
                }
              : null;
          },
        }),
      );
    },
    unmountPanel(token) {
      panelPorts.get(token)?.close();
      panelPorts.delete(token);
    },
  };
  Object.defineProperty(api, "__sandbox", { value: control });
  return api;
}
