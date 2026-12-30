import { HostClient, type HostQuery } from "../../src/host-api";
import type { Json } from "../../src/protocol";
import {
  normalizeToolState,
  type ToolDefaults,
  type ToolKind,
  type ToolState,
} from "../../src/builtin";
import type {
  Binding,
  CommentRow,
  InspectorModel,
  InspectorSectionSlot,
  InspectorSnapshot,
  Intent,
  NativeRequest,
  NativeServices,
  ReadoutClock,
  Row,
} from "./contracts";
import { away, rowBindings, sectionRows } from "./contracts";

/** Worker-owned lifecycle. Only acknowledged host bindings are usable. */
export class InspectorSession {
  private stops: (() => Promise<void>)[] = [];
  private bindings = new Map<string, Binding>();
  private listeners = new Set<() => void>();
  private alive = true;
  private serial: Promise<void> = Promise.resolve();
  private cancelFrame?: () => void;
  private snapshot: InspectorSnapshot = {
    target: { kind: "no-project" },
    sections: [],
    playing: false,
    time: 0,
  };
  private tool: ToolState | null = null;
  private threads: CommentRow[] = [];
  private contributedSlots: InspectorSectionSlot[] = [];
  private started = false;
  constructor(
    readonly host: HostClient,
    private readonly model: InspectorModel,
    private readonly native: NativeServices,
    private readonly clock: ReadoutClock,
    readonly onError: (error: unknown) => void,
  ) {}
  inspect() {
    return this.snapshot;
  }
  anchorPreset() {
    return this.native.anchorPreset?.() ?? null;
  }
  toolState() {
    return this.tool;
  }
  setToolState(next: ToolState | null) {
    this.tool = next ? normalizeToolState(next) : null;
    this.notify();
  }
  comments() {
    return this.threads;
  }
  sectionSlots() {
    return this.contributedSlots;
  }
  setSectionSlots(slots: InspectorSectionSlot[]) {
    this.contributedSlots = structuredClone(slots);
    this.notify();
  }
  async setToolDefaults<K extends ToolKind>(
    kind: K,
    patch: Partial<ToolDefaults[K]>,
  ): Promise<ToolState> {
    if (!this.alive) throw new Error("Inspector session retired");
    const ack = await this.host.command("tool.setDefaults", {
      tool: kind,
      patch: patch as unknown as Json,
    });
    const next =
      ack?.value && typeof ack.value === "object" && "tool" in (ack.value as object)
        ? normalizeToolState(ack.value)
        : normalizeToolState({
            ...(this.tool ?? { tool: kind, toolShape: "rect", defaults: {} }),
            ...(kind === "shape" && "variant" in patch && typeof patch.variant === "string"
              ? { toolShape: patch.variant }
              : {}),
            defaults: {
              ...(this.tool?.defaults ?? {}),
              [kind]: {
                ...(this.tool?.defaults?.[kind] ?? {}),
                ...patch,
              },
            },
          });
    this.tool = next;
    this.notify();
    return next;
  }
  subscribe(callback: () => void) {
    this.listeners.add(callback);
    return () => {
      this.listeners.delete(callback);
    };
  }
  ready(handle: string) {
    return this.bindings.has(handle);
  }
  private notify() {
    if (this.alive) for (const listener of this.listeners) listener();
  }
  private queue(job: () => Promise<void>) {
    const next = this.serial.then(job);
    this.serial = next.catch((error) => {
      this.onError(error);
    });
    return next;
  }
  async start() {
    if (this.started || !this.alive)
      throw new Error("Inspector session already started/retired");
    this.started = true;
    try {
      for (const query of [
        "project",
        "selection",
        "time",
        "evaluated",
      ] as HostQuery[]) {
        if (!this.alive) return;
        const stop = await this.host.subscribe(
          `inspector:${query}`,
          query,
          (value) => {
            if (!this.alive) return;
            this.model.update(query, value);
            const next = this.model.inspect();
            if (query === "time" || query === "evaluated") {
              if (next.playing) {
                this.cancelFrame ??= this.clock.schedule(() => {
                  this.cancelFrame = undefined;
                  if (this.alive) this.refresh();
                });
                return;
              }
            }
            // Pausing bypasses the display-clock delay: exact stopped value now.
            this.cancelFrame?.();
            this.cancelFrame = undefined;
            this.refresh();
          },
        );
        if (this.alive) this.stops.push(stop);
        else await stop();
      }
      await this.settled();
    } catch (error) {
      await this.dispose();
      throw error;
    }
  }
  async startToolSubscription(): Promise<void> {
    if (!this.alive) return;
    const stopTool = await this.host.subscribe(
      "inspector:tool",
      "project",
      (value) => {
        if (!this.alive) return;
        if (
          value &&
          typeof value === "object" &&
          !Array.isArray(value) &&
          typeof (value as Record<string, unknown>).tool === "string"
        ) {
          this.tool = normalizeToolState(value);
          this.notify();
        }
      },
      ["tool"],
    );
    if (this.alive) this.stops.push(stopTool);
    else return stopTool();
    const stopComments = await this.host.subscribe(
      "inspector:comments",
      "project",
      (value) => {
        const threads = (value as { threads?: unknown } | null)?.threads;
        if (!this.alive || !Array.isArray(threads)) return;
        this.threads = threads as CommentRow[];
        this.notify();
      },
      ["comments"],
    );
    if (this.alive) this.stops.push(stopComments);
    else await stopComments();
  }
  /** The latest refresh asked for; an older one never publishes over it. */
  private refreshes = 0;
  private refresh() {
    const next = structuredClone(this.model.inspect());
    const seq = ++this.refreshes;
    const wanted = new Map<string, Binding>();
    for (const section of next.sections) {
      if (away(section)) continue;
      for (const row of sectionRows(section)) {
        for (const binding of rowBindings(row)) {
          const duplicate = wanted.get(binding.handle);
          if (
            duplicate &&
            JSON.stringify(duplicate.channels) !==
              JSON.stringify(binding.channels)
          ) {
            this.onError(new Error("Conflicting inspector binding handle"));
            return;
          }
          wanted.set(binding.handle, binding);
        }
      }
    }
    const bound = [...wanted].every(
      ([handle, binding]) =>
        JSON.stringify(this.bindings.get(handle)?.channels) ===
        JSON.stringify(binding.channels),
    );
    // What a shown state no longer uses lets go of its bindings after it is
    // gone.
    const release = async () => {
      for (const handle of [...this.bindings.keys()]) {
        if (seq !== this.refreshes) return;
        if (!wanted.has(handle)) {
          this.bindings.delete(handle);
          await this.host.disposeBinding(handle);
        }
      }
    };
    if (bound) {
      // Nothing new to bind (a value, the time): shown at once.
      this.snapshot = next;
      this.notify();
      if ([...this.bindings.keys()].some((h) => !wanted.has(h)))
        void this.queue(release).catch(() => {});
      return;
    }
    void this.queue(async () => {
      if (!this.alive) return;
      // A handle whose channels change is disposed before it is registered
      // again (cancellation/disposal is native and precedes registration).
      for (const [handle, old] of this.bindings) {
        const again = wanted.get(handle);
        if (
          again &&
          JSON.stringify(again.channels) !== JSON.stringify(old.channels)
        ) {
          this.bindings.delete(handle);
          await this.host.disposeBinding(handle);
        }
      }
      for (const [handle, binding] of wanted) {
        if (!this.alive) return;
        if (!this.bindings.has(handle)) {
          await this.host.registerBinding(handle, binding.channels);
          if (!this.alive) {
            await this.host.disposeBinding(handle);
            return;
          }
          this.bindings.set(handle, binding);
        }
      }
      // A new state (another layer, a section opened) shows once its fields
      // are bound: never a frame of disabled fields while they register.
      if (seq !== this.refreshes) return;
      this.snapshot = next;
      this.notify();
      await release();
    }).catch(() => {}); // queue reports once; no unhandled worker rejection
  }
  /** UI callbacks report asynchronous failures through the host diagnostics path. */
  send(intent: Intent) {
    void this.dispatch(intent).catch(this.onError);
  }
  async dispatch(intent: Intent) {
    if (!this.alive) throw new Error("Inspector session retired");
    if (intent.type === "set-value" && intent.row === "tool.text.font") {
      if (typeof intent.value !== "string" || !intent.value.trim()) return false;
      await this.setToolDefaults("text", { font: intent.value });
      return true;
    }
    // Stale UI events cannot mutate a newly selected layer through old row IDs.
    if ("row" in intent) {
      const row = this.row(intent.row);
      if (row ? row.disabled || row.locked : !this.allowsPartAction(intent))
        return false;
    }
    if (intent.type === "drop-effect") {
      const target = this.snapshot.target;
      if (
        target.kind !== "layers" ||
        target.first.id !== intent.target ||
        target.first.locked ||
        !target.first.acceptsEffects
      )
        return false;
    }
    if (
      (intent.type === "align" || intent.type === "distribute") &&
      (this.snapshot.target.kind !== "layers" ||
        this.snapshot.target.first.audio ||
        (this.snapshot.target.first.locked && this.snapshot.target.count === 1))
    )
      return false;
    // Distribute spaces three or more layers; the outermost stay.
    if (
      intent.type === "distribute" &&
      (this.snapshot.target.kind !== "layers" || this.snapshot.target.count < 3)
    )
      return false;
    const operation = this.model.plan(intent);
    if (!operation) return false;
    if (operation.type === "edit")
      await this.host.edit(operation.label, operation.commands);
    else {
      const ack = (await this.host.command(
        operation.command,
        operation.args,
      )) as { value?: unknown } | undefined;
      // A disclosure changes no document, so no publication follows: the
      // reply is the new projection. Apply it, or the group never opens.
      const value = ack?.value;
      if (
        (intent.type === "copy-settings" ||
          intent.type === "collapse" ||
          intent.type === "vector-action" ||
          (intent.type === "set-value" &&
            (intent.row.startsWith("vector-control.") ||
              intent.row.startsWith("3d.organize.")))) &&
        this.alive &&
        value &&
        typeof value === "object" &&
        "sections" in value
      ) {
        this.model.update("evaluated", value as Json);
        this.refresh();
      }
    }
    return true;
  }
  private allowsPartAction(intent: Intent) {
    if (intent.type !== "set-value") return false;
    const { target, sections } = this.snapshot;
    if (target.kind !== "layers" || target.count !== 1) return false;
    const parts = sections.find(
      (section) => !section.collapsed && section.parts,
    )?.parts;
    if (!parts || parts.layer !== target.first.id) return false;
    if (intent.row === "3d.part.select")
      return (
        intent.value === null ||
        parts.items.some((part) => part.v === intent.value)
      );
    if (target.first.locked) return false;
    if (parts.editableLabels && parts.active !== null) {
      const prefix = `3d.organize.${parts.active}.`;
      if (intent.row === prefix + "undo")
        return !!parts.canUndoLabels && intent.value === null;
      if (intent.row === prefix + "restore") return intent.value === null;
      if (intent.row === prefix + "label" || intent.row === prefix + "group")
        return (
          typeof intent.value === "string" &&
          (intent.row.endsWith(".group") || !!intent.value.trim()) &&
          [...intent.value].length <= 64
        );
    }
    if (
      typeof intent.value === "boolean" &&
      parts.items.some((part) => intent.row === `3d.part.${part.v}.visible`)
    )
      return true;
    return (
      parts.active !== null &&
      parts.activeEdited &&
      intent.row === `3d.part.${parts.active}.reset` &&
      (intent.value === null || intent.value === true)
    );
  }
  row(id: string): Row | undefined {
    for (const section of this.snapshot.sections) {
      if (!away(section)) {
        const row = sectionRows(section).find((row) => row.id === id);
        if (row) return row;
      }
    }
  }
  nativeRequest(request: NativeRequest) {
    if (!this.alive) return;
    // A menu can outlive its document/selection. Keep the originating lease,
    // and never apply its result to the next publication's similarly named row.
    const target = this.snapshot.target;
    const key = "key" in target ? target.key : undefined;
    void this.native
      .request(request)
      .then(async (choice) => {
        if (!this.alive) return;
        const current = this.snapshot.target;
        if (!("key" in current) || current.key !== key) return;
        if (typeof choice !== "string") return;
        if (request.type === "add-effect-menu" && current.kind === "layers") {
          await this.dispatch({
            type: "drop-effect",
            effect: choice,
            target: request.target,
          });
        } else if (
          request.type === "font-menu" ||
          request.type === "fill-popover"
        ) {
          // One chosen value, one edit. A cancelled panel replies with null.
          await this.dispatch({
            type: "set-value",
            row: request.row,
            value: choice,
          });
        } else if (request.type === "animator-menu") {
          await this.dispatch({ type: "add-animator", preset: choice });
        } else if (request.type === "vector-menu") {
          await this.dispatch({
            type: "vector-action",
            action: "menu",
            value: choice,
          });
          if (choice === "pick-follow") {
            const items = this.model.inspect().vectorPicker;
            if (items) this.nativeRequest({ ...request, items });
          }
        } else if (request.type === "audio-menu") {
          await this.dispatch({
            type: "audio-action",
            action: "add",
            effect: choice,
          });
        } else if (request.type === "animator-add-menu") {
          await this.dispatch({
            type: "add-animator-property",
            animator: request.animator,
            item: choice,
          });
        } else if (request.type === "row-menu" || request.type === "section-menu") {
          const item = request.items.find(
            (item) => item.action === choice && item.enabled,
          );
          if (!item) return;
          if (item.action === "copy-settings" || item.action === "paste-settings") {
            if (current.kind !== "layers") return;
            await this.dispatch({
              type: item.action,
              target: current.key,
              ...(request.type === "section-menu"
                ? { section: request.section }
                : { property: request.row }),
            });
          } else if (request.type === "row-menu") {
            await this.dispatch({
              type: "row-action",
              row: request.row,
              action: item.action,
            });
          }
        }
      })
      .catch(this.onError);
  }
  async settled() {
    await this.serial;
  }
  async dispose() {
    if (!this.alive) return;
    this.alive = false;
    this.cancelFrame?.();
    this.cancelFrame = undefined;
    this.listeners.clear();
    await this.settled();
    const errors: unknown[] = [];
    for (const stop of this.stops.splice(0).reverse()) {
      try {
        await stop();
      } catch (error) {
        errors.push(error);
      }
    }
    for (const handle of this.bindings.keys()) {
      try {
        await this.host.disposeBinding(handle);
      } catch (error) {
        errors.push(error);
      }
    }
    this.bindings.clear();
    // HostClient may be shared. Independent realm retirement remains the owner’s job.
    if (errors.length)
      this.onError(new AggregateError(errors, "Inspector cleanup failed"));
  }
}
