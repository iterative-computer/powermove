// Extracted from v1.2.0 apps/desktop/src/renderer/src/kernel/host.ts.
import { chordOfEvent } from "../../keychord";
import {
  ASYNC_CONTRIBUTOR,
  runKernelCommand,
  settledWhen,
  withWhenCheck,
} from "./registries";
import {
  IMPORT_DEFAULTS_SERVICE,
  validatedImportDefaults,
} from "./import-defaults";
import { PANEL_FRAME } from "./panel-frame";
import { ownWorkspaceAppearance } from "./workspace-appearance";
import { ownThemeState } from "./theme-state";
/* Extensions never see the raw bridge (bridge.ts); haptics is the one bit a
   built-in (the viewer's snapping) needs, so it goes through the API. */

/* Callbacks the host polls on its own schedule (status text, `when`, menu and
   palette items) may run inside the host's own $derived. Reactive reads there
   stay plain, so an extension that never asked for reactivity cannot tie that
   UI to per-frame events. Shared: one extension's callback may read another's API. */
let polling = 0;
const polled =
  (fn) =>
  (...args) => {
    polling++;
    try {
      return fn(...args);
    } finally {
      polling--;
    }
  };
const FALLBACK_MANIFEST = (id) => ({
  id,
  name: id,
  version: "0.0.0",
  apiVersion: 1,
});
/** `api.vars` over a frozen copy of the values delivered for one activation. */
export function createVarsAPI(values = {}) {
  const own = new Map(
    Object.entries(values).filter(([, value]) => typeof value === "string"),
  );
  return Object.freeze({
    get: (key) => own.get(key),
    has: (key) => own.has(key),
    keys: () => [...own.keys()],
  });
}
export function createExtensionAPI(kernel, record, deps, vars = {}) {
  const createSubscriber = deps.createSubscriber ?? (() => () => {});
  const mountComponent = deps.mount;
  const HOST_HAPTIC = deps.haptic ?? Object.freeze({ alignment() {} });
  const performanceMonitor = {
    record: (...args) => deps.metrics?.record?.(...args),
  };
  const extensionLoad = { record: (...args) => deps.metrics?.load?.(...args) };
  const id = record.id;
  const manifest = record.manifest ?? FALLBACK_MANIFEST(id);
  const disposers = [];
  let disposed = false;
  let activating = false;
  const workspace =
    deps.workspace && record.scope !== "builtin"
      ? ownWorkspaceAppearance(deps.workspace, id, deps.workspaceAppearance)
      : null;
  const themeState =
    record.scope !== "builtin"
      ? ownThemeState(kernel, id, deps.themeAppearance)
      : null;
  const log = (level, message, ...data) => {
    const line = `[ext:${id}] ${message}`;
    if (level === "error") console.error(line, ...data);
    else if (level === "warn") console.warn(line, ...data);
    else console.info(line, ...data);
  };
  /** Wrap an extension callback so a throw is attributed, logged, and reported. */
  function guard(fn, label, fallback) {
    return (...args) => {
      if (disposed && label !== "onDispose handler") return fallback;
      const start = deps.now?.() ?? Date.now();
      const fail = (error) => {
        log("error", `${label} threw`, error);
        if (!disposed) deps.reportRuntimeError(id, error, label);
        return fallback;
      };
      try {
        const result = fn(...args);
        if (result && typeof result.then === "function") {
          return Promise.resolve(result).catch(fail);
        }
        return result;
      } catch (error) {
        return fail(error);
      } finally {
        if (record.scope !== "builtin") {
          const elapsed = (deps.now?.() ?? Date.now()) - start;
          performanceMonitor.record(
            {
              id: `extension:${id}`,
              name: `${manifest.name} · ${label}`,
              kind: "extension",
            },
            elapsed,
          );
          extensionLoad.record(id, elapsed);
        }
      }
    };
  }
  /* What an extension says is that extension's notice, not the editor's. Stamp
       its identity last so the toast can name the speaker and keep the message
       out of the editor's error family, whatever the extension passed. */
  const extensionUI = {
    ...deps.ui,
    toast: (text, opts) =>
      deps.ui.toast(text, { ...opts, source: { id, name: manifest.name } }),
  };
  const collect = (disposable) => {
    if (disposed) {
      disposable.dispose();
      return { dispose: () => {} };
    }
    let released = false;
    const release = () => {
      if (released) return;
      released = true;
      disposable.dispose();
    };
    disposers.push(release);
    return { dispose: release };
  };
  // Dropping an already registered contribution still emits registry changes.
  // Retired APIs must stop before registration can rebuild live UI or replace it.
  const contribute = (register) => {
    if (disposed) return { dispose() {} };
    return collect(register());
  };
  /* Reactive reads: inside a template, $derived or $effect a read subscribes
       its reader to the kernel event that changes the value (the first reader
       subscribes, the last one's teardown unsubscribes); anywhere else it is the
       plain call it always was. Unguarded on purpose: `time` fires every frame
       and Svelte's update cannot throw. */
  const tracked = (event) =>
    createSubscriber((update) => {
      const off = kernel.events.on(event, update, id);
      return () => off.dispose();
    });
  const reads = {
    time: tracked("time"),
    transport: tracked("transport"),
    selection: tracked("selection"),
    project: tracked("project:changed"),
    theme: tracked("theme:changed"),
  };
  const reactive = (track, value) => () => {
    if (!polling) track();
    return value();
  };
  const extensions = {
    ...deps.extensions,
    fork:
      deps.extensions.fork ??
      (async () => {
        throw new Error(
          "Forking built-in extensions is unavailable in this host.",
        );
      }),
    setUp: deps.extensions.setUp ?? (() => undefined),
  };
  /* ── panels ────────────────────────────────────────────── */
  const panels = {
    register(def) {
      if (!def || typeof def.id !== "string" || !def.id)
        throw new Error(`[ext:${id}] panels.register requires an id`);
      if (!def.component && typeof def.build !== "function")
        throw new Error(
          `[ext:${id}] panel "${def.id}" needs component or build`,
        );
      const guarded = { ...def };
      let releaseComponent = null;
      if (typeof def.build === "function") {
        const build = def.build;
        guarded.build = guard(
          (body, inst) => build(body, inst),
          `panel ${def.id} build`,
          undefined,
        );
      }
      if (typeof def.header === "function") {
        const header = def.header;
        guarded.header = guard(
          (el, inst) => header(el, inst),
          `panel ${def.id} header`,
          undefined,
        );
      }
      if (def.library && typeof def.library.render === "function") {
        const render = def.library.render;
        guarded.library = {
          ...def.library,
          render: guard(
            (context) => render(context),
            `panel ${def.id} library preview`,
            undefined,
          ),
        };
      }
      /* A component panel still has to satisfy the host's imperative `build`
               contract (legacy layout calls `def.build(body, inst)`), so mount it
               through the shared Svelte runtime here. One live instance per panel id:
               a rebuild (refresh, override) unmounts the previous one first, and
               disposing the registration unmounts the last one. */
      if (!guarded.build && def.component) {
        const component = def.component;
        let unmountPrevious = null;
        const release = () => {
          const fn = unmountPrevious;
          unmountPrevious = null;
          fn?.();
        };
        guarded.build = guard(
          (body, inst) => {
            release();
            unmountPrevious = mountComponent(component, body, {
              panelId: def.id,
              spec: inst?.spec ?? {},
              api,
            });
          },
          `panel ${def.id} mount`,
          undefined,
        );
        releaseComponent = release;
      }
      return contribute(() => {
        const registration = kernel.panels.register(id, guarded);
        return {
          dispose() {
            registration.dispose();
            releaseComponent?.();
          },
        };
      });
    },
    /* The backend merges kernel ids with panels the legacy PM still owns. */
    list: () => deps.panelsBackend.list(),
    open: (panelId, dock) => {
      /* Extensions habitually open their panel from activate(), which runs on
               every launch. If the user closed that panel, their choice wins over the
               extension's boot-time reveal; explicit opens later (commands, menus)
               still bring it back. */
      if (activating && deps.panelsBackend.isHidden?.(panelId)) return;
      deps.panelsBackend.open(panelId, dock);
    },
    close: (panelId) => deps.panelsBackend.close(panelId),
    isOpen: (panelId) => deps.panelsBackend.isOpen(panelId),
    refresh: (panelId) => deps.panelsBackend.refresh(panelId),
  };
  function registerFramePanel(def, frame) {
    if (!def || typeof def.id !== "string" || !def.id)
      throw new Error(`[ext:${id}] panels.register requires an id`);
    /* One live view per panel id, like the component variant: a rebuild
           (layout refresh, override swap) disposes the previous view first. */
    let current = null;
    const release = () => {
      const view = current;
      current = null;
      view?.dispose();
    };
    const panel = {
      id: def.id,
      title: typeof def.title === "string" && def.title ? def.title : def.id,
      ...(typeof def.icon === "string" ? { icon: def.icon } : {}),
      ...(typeof def.size === "number" ? { size: def.size } : {}),
      ...(typeof def.min === "number" ? { min: def.min } : {}),
      ...(def.flush ? { flush: true } : {}),
      ...(def.noscroll ? { noscroll: true } : {}),
      build: guard(
        (body, inst) => {
          release();
          current = frame.mount(body, { spec: inst?.spec ?? {} });
        },
        `panel ${def.id} view`,
        undefined,
      ),
    };
    Object.defineProperty(panel, PANEL_FRAME, {
      value: { extensionId: id },
      enumerable: true,
    });
    return contribute(() => {
      const registration = kernel.panels.register(id, panel);
      return {
        dispose() {
          registration.dispose();
          release();
        },
      };
    });
  }
  /* ── commands ──────────────────────────────────────────── */
  const commands = {
    register(def) {
      if (!def || typeof def.id !== "string" || !def.id)
        throw new Error(`[ext:${id}] commands.register requires an id`);
      if (typeof def.run !== "function")
        throw new Error(`[ext:${id}] command "${def.id}" requires run()`);
      const run = def.run;
      const when = def.when;
      const settled =
        typeof when === "function"
          ? settledWhen(
              guard(
                polled(() => when()),
                `command ${def.id} when`,
                false,
              ),
            )
          : null;
      const guarded = {
        ...def,
        run: guard((...args) => run(...args), `command ${def.id}`, undefined),
        ...(settled ? { when: settled.when } : {}),
      };
      return contribute(() =>
        kernel.commands.register(
          id,
          settled ? withWhenCheck(guarded, settled.check) : guarded,
        ),
      );
    },
    run: (commandId, ...args) => runKernelCommand(kernel, commandId, args),
    has: (commandId) => kernel.commands.has(commandId),
    // Every registration path leaves `when` synchronous (settledWhen above; legacy commands are).
    list: () => kernel.commands.list(),
  };
  /* ── keybindings ───────────────────────────────────────── */
  const keybindings = {
    bind: (def) => contribute(() => kernel.bind(id, def)),
    unbind: (key, all) => {
      if (!disposed) kernel.unbind(id, key, all);
    },
    list: () => kernel.listBindings(),
    chordOf: (event) => chordOfEvent(event),
  };
  /* ── effects & transitions ─────────────────────────────── */
  const effects = {
    register: (def) => contribute(() => kernel.registerEffect(id, def)),
    list: () => kernel.effects.list(),
    get: (effectId) => kernel.effects.get(effectId),
  };
  const transitions = {
    register: (def) => contribute(() => kernel.registerTransition(id, def)),
    list: () => kernel.transitions.list(),
    get: (transitionId) => kernel.transitions.get(transitionId),
  };
  const layers = {
    register: (def) => contribute(() => kernel.registerLayerType(id, def)),
    list: () => kernel.layerTypes.list(),
    get: (definitionId) => kernel.layerTypes.get(definitionId),
  };
  /* ── theme ─────────────────────────────────────────────── */
  const theme = {
    register: (def) => {
      if (!def || typeof def.id !== "string" || !def.id)
        throw new Error(`[ext:${id}] theme.register requires an id`);
      for (const key of Object.keys(def.tokens ?? {})) {
        if (!key.startsWith("--"))
          throw new Error(
            `[ext:${id}] theme "${def.id}" token "${key}" must start with --`,
          );
      }
      return contribute(() => kernel.themes.register(id, def));
    },
    activate: (themeId) =>
      themeState ? themeState.activate(themeId) : kernel.activateTheme(themeId),
    active: reactive(reads.theme, () => kernel.theme.activeId),
    list: () => kernel.themes.list(),
    scheme: reactive(reads.theme, () => kernel.theme.scheme),
    setScheme: (mode) =>
      themeState ? themeState.setScheme(mode) : kernel.setScheme(mode),
  };
  /* ── palette, menus, status ────────────────────────────── */
  const palette = {
    registerProvider(provider) {
      if (typeof provider !== "function")
        throw new Error(
          `[ext:${id}] palette.registerProvider requires a function`,
        );
      const guarded = guard(
        polled((query) => provider(query) ?? []),
        "palette provider",
        [],
      );
      return contribute(() => kernel.registerPaletteProvider(id, guarded));
    },
    open: (query) => deps.paletteOpen(query),
  };
  const menus = {
    contribute(location, items) {
      if (typeof items !== "function")
        throw new Error(`[ext:${id}] menus.contribute requires a function`);
      const guarded = guard(
        polled((ctx) => items(ctx) ?? []),
        `menu ${location}`,
        [],
      );
      const async = items[ASYNC_CONTRIBUTOR] === true;
      return contribute(() =>
        kernel.contributeMenu(id, location, guarded, { async }),
      );
    },
    collect: (location, ctx) => kernel.collectMenu(location, ctx),
    gather: async (location, ctx) => kernel.gatherMenu(location, ctx),
  };
  const status = {
    register(item) {
      if (!item || typeof item.id !== "string" || !item.id)
        throw new Error(`[ext:${id}] status.register requires an id`);
      if (typeof item.text !== "function")
        throw new Error(`[ext:${id}] status item "${item.id}" requires text()`);
      const text = item.text;
      const onClick = item.onClick;
      const guarded = {
        ...item,
        text: guard(
          polled(() => text()),
          `status ${item.id}`,
          null,
        ),
        ...(typeof onClick === "function"
          ? {
              onClick: guard(
                () => onClick(),
                `status ${item.id} click`,
                undefined,
              ),
            }
          : {}),
      };
      return contribute(() => kernel.status.register(id, guarded));
    },
    list: () => kernel.status.list(),
  };
  /* ── project (origin forced) ───────────────────────────── */
  const project = {
    ...deps.project,
    latest: reactive(reads.project, () => deps.project.latest()),
    revision: reactive(reads.project, () => deps.project.revision()),
    selection: reactive(reads.selection, () => deps.project.selection()),
    time: reactive(reads.time, () => deps.project.time()),
    playing: reactive(reads.transport, () => deps.project.playing()),
    apply: (input, meta) =>
      deps.project.apply(input, { ...(meta ?? {}), origin: `ext:${id}` }),
  };
  /* Accessors (quality, perf, previewResolution) are copied as accessors. */
  const transport =
    deps.transport &&
    Object.defineProperties(
      {},
      {
        ...Object.getOwnPropertyDescriptors(deps.transport),
        time: {
          value: reactive(reads.time, () => deps.transport.time()),
          enumerable: true,
        },
        playing: {
          value: reactive(reads.transport, () => deps.transport.playing()),
          enumerable: true,
        },
      },
    );
  /* ── events ────────────────────────────────────────────── */
  const events = {
    on(event, fn) {
      const guarded = guard(
        (payload) => fn(payload),
        `event ${String(event)}`,
        undefined,
      );
      return contribute(() => kernel.events.on(event, guarded, id));
    },
    emit: (event, payload) => kernel.events.emit(event, payload),
  };
  const services = {
    register: (name, implementation) =>
      contribute(() => kernel.services.register(name, implementation)),
    get: (name) => kernel.services.get(name),
  };
  const api = {
    id,
    apiVersion: manifest.apiVersion,
    manifest,
    panels,
    commands,
    keybindings,
    effects,
    transitions,
    layers,
    assets: deps.assets,
    theme,
    palette,
    menus,
    status,
    project,
    anim: deps.anim,
    model: deps.model,
    selection: deps.selection,
    groups: deps.groups,
    transport: transport,
    history: deps.history,
    edit: deps.edit,
    media: {
      ...deps.media,
      get fonts() {
        return deps.media?.fonts;
      },
      registerImportDefaults(defaults) {
        return contribute(() =>
          kernel.services.register(
            IMPORT_DEFAULTS_SERVICE,
            validatedImportDefaults(defaults),
          ),
        );
      },
      getImportDefaults() {
        const defaults = kernel.services.get(IMPORT_DEFAULTS_SERVICE);
        return defaults ? validatedImportDefaults(defaults) : null;
      },
    },
    inspector: {
      registerSection(section) {
        if (
          !section ||
          typeof section.id !== "string" ||
          !section.id ||
          typeof section.title !== "string" ||
          typeof section.build !== "function" ||
          (section.when !== undefined && typeof section.when !== "function") ||
          (section.after !== undefined &&
            !["content", "transform", "effects"].includes(section.after))
        ) {
          throw new Error(
            "inspector.registerSection requires id, title, build and a valid placement.",
          );
        }
        const build = section.build;
        const when = section.when;
        const mounts = new Set();
        return contribute(() => {
          const registration = kernel.inspectorSections.register(id, {
            ...section,
            after: section.after ?? "transform",
            ...(when
              ? {
                  when: guard(
                    polled(when),
                    `inspector ${section.id} visibility`,
                    false,
                  ),
                }
              : {}),
            build: guard(
              (target, context) => {
                let cleanup;
                try {
                  cleanup = build(target, context);
                } catch (error) {
                  target.replaceChildren();
                  throw error;
                }
                const release = guard(
                  () => {
                    try {
                      if (typeof cleanup === "function") cleanup();
                      else cleanup?.dispose();
                    } finally {
                      target.replaceChildren();
                    }
                  },
                  "onDispose handler",
                  undefined,
                );
                const mount = {
                  dispose() {
                    if (mounts.delete(mount)) release();
                  },
                };
                mounts.add(mount);
                return mount;
              },
              `inspector ${section.id}`,
              undefined,
            ),
          });
          return {
            dispose() {
              registration.dispose();
              for (const mount of [...mounts]) mount.dispose();
            },
          };
        });
      },
      sections: () => kernel.inspectorSections.list(),
    },
    render: deps.render,
    uiState: deps.uiState,
    ui: extensionUI,
    dnd: deps.dnd,
    workspace: workspace?.api ?? deps.workspace,
    util: deps.util,
    ease: deps.ease,
    space3d: deps.space3d,
    scene3d: deps.scene3d,
    services,
    storage: deps.storage(id),
    events,
    extensions,
    vars: createVarsAPI(vars),
    host: {
      pm: deps.pm,
      state: deps.state,
      mount: mountComponent,
      haptic: HOST_HAPTIC,
    },
    on: events.on,
    log,
    onDispose(fn) {
      if (typeof fn !== "function") return;
      collect({ dispose: guard(fn, "onDispose handler", undefined) });
    },
  };
  return {
    id,
    api,
    setActivating(on) {
      activating = on;
    },
    registerFramePanel,
    disposeAll() {
      if (disposed) return;
      disposed = true;
      // LIFO: later registrations unwind before the state they were built on.
      for (const release of disposers.splice(0).reverse()) {
        try {
          release();
        } catch (error) {
          log("error", "disposer failed", error);
        }
      }
      try {
        workspace?.dispose();
      } catch (error) {
        log("error", "workspace cleanup failed", error);
      }
      themeState?.dispose();
      kernel.disposeOwner(id);
    },
  };
}
