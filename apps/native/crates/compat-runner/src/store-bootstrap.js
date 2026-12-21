// Host-installed transport for the unchanged frozen asynchronous Store facade.
// No PM global or trusted extension API is installed in this helper.
globalThis.__storeCheck = {
  create(init) {
    if (this.api) throw Error("Store helper already initialized");
    let sequence = 0,
      closed = false;
    const handles = new Map();
    // Calls the window's realm answers: each settles when the host says so
    // (`settle`), so this helper never waits on the window.
    const deferred = new Map();
    this.settle = (id, outcome) => {
      const waiting = deferred.get(id);
      if (!waiting) return;
      deferred.delete(id);
      if (outcome.ok) return waiting.resolve(outcome.value);
      const error = Error(String(outcome.error?.message ?? "The call failed"));
      error.name = String(outcome.error?.name ?? "Error");
      waiting.reject(error);
    };
    const call = async (method, ...args) => {
      if (closed) throw Error("Store RPC is closed");
      const [namespace, member, params = []] = method === "invoke" ? args : [];
      // Its panels live in this helper: whether one is open, and drawing it
      // again, are answered here.
      if (
        namespace === "panels" &&
        (member === "isOpen" || member === "refresh")
      )
        return this.ownPanel(member, String(params[0] ?? ""));
      // A file it imports is one the person picked for it: its host token
      // goes, never its bytes (`assets.pick` below).
      if (namespace === "assets" && member === "import") {
        const token = runtime.fileToken(params[0]);
        args = ["assets", "import", [{ picked: token ?? null }, params[1] ?? {}]];
      }
      const reply = runtime.engine("store.rpc", { method, args });
      // The app's toasts take no action or dismiss callback, so the handles
      // the facade made for them are never called: release them now.
      if (namespace === "ui" && member === "toast")
        for (const id of [params[1]?.action?.run, params[1]?.onDismiss])
          if (typeof id === "number") handles.delete(id);
      if (reply.deferred !== undefined) {
        const answer = new Promise((resolve, reject) =>
          deferred.set(reply.deferred, { resolve, reject }),
        );
        this.awaitingWindow?.();
        // Picked files are the app's: Files here that name them.
        if (namespace === "assets" && member === "pick")
          return answer.then((value) => (value?.picked ?? []).map((file) => runtime.hostFile(file)));
        return answer;
      }
      if (reply.callback) {
        // Pinned runKernelCommand invokes run directly. `when` belongs to
        // eligibility polling; it never gates a programmatic commands.run.
        const { run, args } = reply.callback;
        try {
          return await rpc.invokeHandle(run, ...args);
        } catch (error) {
          if (!closed)
            await call("runtime-error", {
              name: error.name,
              message: error.message,
            });
          return undefined; // The pinned host's guarded command fallback.
        }
      }
      return reply.value;
    };
    const rpc = {
      call,
      notify: (method, ...args) => {
        void call(method, ...args).catch((error) =>
          this.errors.push({ name: error.name, message: error.message }),
        );
      },
      handle(fn) {
        if (handles.size >= 2000) throw Error("Store callback handle limit");
        const id = ++sequence;
        handles.set(id, fn);
        return id;
      },
      invokeHandle: async (id, ...args) => {
        const fn = handles.get(id);
        if (!fn) throw Error("Unknown Store callback");
        return fn(...args);
      },
      release: (id) => {
        handles.delete(id);
      },
      close() {
        closed = true;
        handles.clear();
        deferred.clear();
      },
    };
    this.errors = [];
    this.rpc = rpc;
    // A command the app runs (its palette, its key): a failure is reported
    // as the callback path reports one, never dropped.
    this.run = (id, args) =>
      void rpc.invokeHandle(id, ...args).catch((error) => {
        if (!closed)
          rpc.notify("runtime-error", { name: error?.name, message: error?.message });
      });
    this.views = new Map();
    this.rects = new Map();
    this.extensionId = init.id;
    this.extensionName = init.manifest?.name ?? init.id;
    this.dom = new StoreCompat.RemoteDOM({
      session: { panel: "store", generation: 1 },
      realmGlobal: globalThis,
      send: (batch) => runtime.engine("store.dom", { batch }),
      requestAnimationFrame: (fn) =>
        setTimeout(() => fn(performance.now()), 16),
      cancelAnimationFrame: (id) => clearTimeout(id),
      reportError: (error) =>
        this.errors.push({ name: error?.name, message: error?.message }),
    });
    this.dom.installGlobals(globalThis);
    if (typeof globalThis.crypto === "undefined")
      globalThis.crypto = Object.freeze({
        randomUUID: () => runtime.engine("store.uuid"),
      });
    globalThis.__powermove_runtime = StoreCompat.runtimeModules;
    StoreCompat.report = StoreCompat.sandboxReporter(rpc);
    this.nativeStyle = ["tokens-only", "none"].includes(
      init.manifest?.nativeStyle,
    )
      ? init.manifest.nativeStyle
      : "full";
    this.api = StoreCompat.createSandboxAPI(rpc, init);
    this.control = StoreCompat.sandboxControl(this.api);
    return true;
  },
  async activate(module) {
    if (this.started)
      throw Error("Store helper requires replacement for reload");
    this.started = true;
    // The window answers a brokered call only once this returns, so an
    // activation waiting on one counts as started and finishes after; a
    // later failure is reported as the extension's error.
    const waiting = new Promise((resolve) => (this.awaitingWindow = resolve));
    const running = (async () => {
      if (typeof module.default !== "function")
        throw Error("Missing activation export");
      const cleanup = await module.default(this.api);
      if (typeof cleanup?.dispose === "function")
        this.api.onDispose(() => cleanup.dispose());
      await this.control.ready();
      if (this.errors.length) throw Error("Store activation reported errors");
    })();
    try {
      const settled = await Promise.race([running.then(() => true), waiting]);
      if (!settled)
        running.catch((error) =>
          this.rpc.notify("runtime-error", {
            name: error?.name,
            message: error?.message,
          }),
        );
      return { ok: true };
    } catch (error) {
      this.control.dispose();
      return {
        ok: false,
        error: { name: error.name, message: error.message },
        reports: this.errors.slice(),
      };
    } finally {
      this.awaitingWindow = undefined;
    }
  },
  /** `panels.isOpen` and `panels.refresh` for one of its own panels. */
  ownPanel(member, id) {
    const full = this.views.has(id) ? id : `${this.extensionId}.${id}`;
    if (member === "isOpen") return this.views.has(full);
    if (!this.views.has(full)) return undefined;
    this.closePanel(full);
    this.openPanel(full, id);
    return undefined;
  },
  /** A panel's own document lives here; only its description reaches WebKit. */
  openPanel(id, short) {
    if (this.views.has(id)) return;
    const definition = this.control.panel(id) ?? this.control.panel(short);
    if (!definition) return;
    const root = this.dom.document.createElement("section");
    root.setAttribute("data-pm-contribution", id);
    if (this.nativeStyle !== "full")
      root.setAttribute("data-pm-style", this.nativeStyle);
    root.setAttribute(
      "style",
      StoreCompat.panelStyle(this.rects.get(id) ?? null),
    );
    const body = this.dom.document.createElement("div");
    body.setAttribute("data-pm-panel-body", "");
    body.setAttribute(
      "style",
      "position:relative;width:100%;height:100%;box-sizing:border-box;overflow:auto",
    );
    this.dom.document.body.append(root);
    root.append(body);
    const entry = { root, cleanup: undefined };
    this.views.set(id, entry);
    let cleanup;
    try {
      if (definition.component) {
        const svelte = StoreCompat.runtimeModules.svelte;
        const instance = svelte.mount(definition.component, {
          target: body,
          props: { api: this.api },
        });
        cleanup = () => svelte.unmount(instance);
      } else {
        const built = definition.build(body, { spec: { id, panel: id } });
        cleanup =
          typeof built === "function" ? built : built?.dispose?.bind(built);
      }
      entry.cleanup = cleanup;
    } catch (error) {
      console.error(`Store panel ${id} build failed`, error);
      this.errors.push({ name: error?.name, message: error?.message });
      StoreCompat.panelFailure(body, this.extensionName, error, () =>
        this.rpc.call("reload"),
      );
    } finally {
      this.dom.flush();
    }
  },
  placePanel(id, rect) {
    this.rects.set(id, rect);
    this.views
      .get(id)
      ?.root.setAttribute("style", StoreCompat.panelStyle(rect));
    this.dom.flush();
  },
  closePanel(id) {
    const view = this.views.get(id);
    if (!view) return;
    this.views.delete(id);
    try {
      view.cleanup?.();
    } finally {
      view.root.remove();
      this.dom.flush();
    }
  },
  /** The native compiler's graph, linked inside this confined realm. */
  async activateGraph(text) {
    const [done, namespace] = __linkModules(
      StoreCompat.linkRequest(
        JSON.parse(text),
        "pmext://",
        globalThis.__powermove_runtime,
      ),
    );
    await done;
    namespace.__powermoveAcquireStyles?.((css) => {
      const style = this.dom.document.createElement("style");
      style.textContent = css;
      this.dom.document.head.append(style);
    });
    return this.activate(namespace);
  },
  dispose() {
    if (this.disposed) return true;
    this.disposed = true;
    this.control.dispose();
    this.rpc.close();
    return true;
  },
};
