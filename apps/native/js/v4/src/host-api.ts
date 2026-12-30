import { json, type Json } from "./protocol";

export const HOST_API_VERSION = 1 as const;
export type HostQuery = "project" | "selection" | "time" | "evaluated";
export interface EditCommand {
  command: string;
  args: Json;
}
export interface PropertyValue {
  value: Json;
  keyframes?: { time: number; value: Json }[];
}
/** The most layers the host reads in one `layer.values`. */
const VALUE_LAYERS = 64;
export interface LayerValues {
  time: number;
  /** By layer id, then by property path. */
  layers: Record<string, Record<string, PropertyValue>>;
}
export interface HostIdentity {
  realm: string;
  generation: number;
  project: string;
}
export type HostOperation =
  | { type: "binding.register"; handle: string; channels: string[] }
  | { type: "binding.dispose"; handle: string }
  | {
      type: "query";
      query: HostQuery;
      channels?: string[];
      time?: number;
    }
  | {
      type: "subscribe";
      subscription: string;
      query: HostQuery;
      channels?: string[];
    }
  | { type: "unsubscribe"; subscription: string }
  | { type: "command"; command: string; args: Json }
  | { type: "edit"; label: string; commands: EditCommand[] }
  | {
      type: "gesture";
      action: "begin" | "step" | "commit" | "cancel";
      label?: string;
      gesture?: number;
      commands?: Json[];
    }
  | { type: "settings.get"; key: string }
  | { type: "settings.set"; key: string; value: Json };
export interface HostRequest extends HostIdentity {
  version: typeof HOST_API_VERSION;
  requestId: number;
  expectedRevision: number;
  expectedStateRevision?: number;
  operation: HostOperation;
}
export interface HostAck extends HostIdentity {
  version: typeof HOST_API_VERSION;
  requestId: number;
  revision: number;
  accepted: boolean;
  stateRevision?: number;
  value?: Json;
  error?: string;
}
export interface HostPublication extends HostIdentity {
  version: typeof HOST_API_VERSION;
  subscription: string;
  revision: number;
  sequence: number;
  value: Json;
}
/** Worker-only async queue. Native adapter must route to pm-kernel, never a JS document mirror. */
export type HostTransport = (request: HostRequest) => Promise<HostAck>;
export class HostClient {
  private requestId = 0;
  private revision: number;
  private stateRevision = 0;
  private retired = false;
  private fenced = false;
  private queue: Promise<unknown> = Promise.resolve();
  private usedSubscriptions = new Set<string>();
  private subscriptions = new Map<
    string,
    {
      revision: number;
      sequence: number;
      callback: (value: Json) => void;
      ready: boolean;
      pending?: Json;
    }
  >();
  constructor(
    readonly identity: HostIdentity,
    private readonly transport: HostTransport,
    revision = 0,
  ) {
    this.identity = Object.freeze({ ...identity });
    if (
      !identity.realm ||
      !identity.project ||
      !Number.isSafeInteger(identity.generation) ||
      identity.generation < 1 ||
      !Number.isSafeInteger(revision) ||
      revision < 0
    )
      throw new TypeError("Invalid host identity/revision");
    this.revision = revision;
  }
  async request(operation: HostOperation): Promise<HostAck> {
    // Copy at submission; execute in order so concurrent callers cannot submit
    // two edits against the same obsolete acknowledged revision.
    const data = json(operation) as unknown as HostOperation;
    const job = this.queue.then(() => this.send(data));
    this.queue = job.catch(() => undefined);
    return job;
  }
  private async send(operation: HostOperation): Promise<HostAck> {
    if (this.retired) throw new Error("Host generation retired");
    if (this.fenced)
      throw new Error("Host acknowledgement ambiguous; reset generation");
    const operationData = json(operation) as unknown as HostOperation;
    if (!Number.isSafeInteger(this.requestId + 1))
      throw new RangeError("Host request IDs exhausted");
    const request: HostRequest = {
      ...this.identity,
      version: HOST_API_VERSION,
      requestId: ++this.requestId,
      expectedRevision: this.revision,
      operation: operationData,
      ...(operationData.type.startsWith("settings.")
        ? { expectedStateRevision: this.stateRevision }
        : {}),
    };
    json(request);
    let ack: HostAck;
    try {
      ack = json(await this.transport(request)) as unknown as HostAck;
    } catch (error) {
      this.fenced = true;
      throw error;
    }
    if (
      this.retired ||
      typeof ack.accepted !== "boolean" ||
      !this.matches(ack) ||
      ack.requestId !== request.requestId ||
      !Number.isSafeInteger(ack.revision) ||
      ack.revision < request.expectedRevision
    ) {
      this.fenced = true;
      throw new Error("Stale or mismatched host acknowledgement");
    }
    this.revision = Math.max(this.revision, ack.revision);
    if (
      request.expectedStateRevision !== undefined &&
      (ack.accepted || ack.stateRevision !== undefined)
    ) {
      if (
        !Number.isSafeInteger(ack.stateRevision) ||
        ack.stateRevision! < request.expectedStateRevision
      ) {
        this.fenced = true;
        throw new Error("Stale or missing settings revision");
      }
      this.stateRevision = Math.max(this.stateRevision, ack.stateRevision!);
    }
    if (!ack.accepted) throw new Error(ack.error ?? "Host request rejected");
    if (ack.value !== undefined) json(ack.value);
    return structuredClone(ack);
  }
  registerBinding(handle: string, channels: string[]) {
    return this.request({ type: "binding.register", handle, channels });
  }
  disposeBinding(handle: string) {
    return this.request({ type: "binding.dispose", handle });
  }
  query(query: HostQuery, channels?: string[], time?: number) {
    return this.request({ type: "query", query, channels, time });
  }
  command(command: string, args: Json) {
    return this.request({ type: "command", command, args });
  }
  /** One undoable pm-kernel transaction; acknowledgement is never optimistic. */
  async edit(label: string, commands: EditCommand[]) {
    const data = json({ type: "edit", label, commands }) as unknown as Extract<
      HostOperation,
      { type: "edit" }
    >;
    if (
      typeof data.label !== "string" ||
      !data.label ||
      !Array.isArray(data.commands) ||
      !data.commands.length ||
      data.commands.length > 256 ||
      data.commands.some(
        (c) => !c || typeof c.command !== "string" || !c.command,
      )
    )
      return Promise.reject(new TypeError("Invalid edit transaction"));
    return this.request(data);
  }
  /** pm.edit's typed commands (the `Command` union agent scripts use:
   * set_layer, edit_timing, add_layer, delete_layers, set_content…) as one
   * undoable transaction. */
  apply(label: string, commands: Json[]) {
    return this.edit(label, [{ command: "commands", args: { commands } }]);
  }
  /** A media asset's waveform as `count` peaks (0–1) across media seconds
   * `from`–`to`, to draw a clip's sound: `{ peaks }`, or `{ pending: true }`
   * while it is read (ask again shortly). */
  async waveform(asset: string, from: number, to: number, count: number) {
    const ack = await this.command("media.waveform", {
      asset,
      from,
      to,
      count,
    });
    return ack.value as { peaks?: number[]; pending?: boolean };
  }
  /** What layers' properties are at `time` (the playhead when left out), by
   * the same paths `set_property` writes, 3D layers' own included:
   * `camera.fov`, `light.intensity`, `position.z`. `paths` reads only those.
   * Keyframe times are composition seconds; an unkeyed property lists none. */
  async values(
    layers: string[],
    options: { paths?: string[]; time?: number } = {},
  ): Promise<LayerValues> {
    const read = async (from: number, time = options.time) => {
      const ack = await this.command("layer.values", {
        ...options,
        layers: layers.slice(from, from + VALUE_LAYERS),
        ...(time === undefined ? {} : { time }),
      });
      return ack.value as unknown as LayerValues;
    };
    // The host reads so many at a time; all of them at the first ones' time.
    const values = await read(0);
    for (let from = VALUE_LAYERS; from < layers.length; from += VALUE_LAYERS)
      Object.assign(values.layers, (await read(from, values.time)).layers);
    return values;
  }
  /** Selects clips by id (`add` keeps the rest selected), as clicking them does. */
  select(ids: string[], add = false) {
    return this.command("selection.set", { ids, add });
  }
  /** A live edit, such as a drag: `begin` it, `step` it with the commands it
   * stands for now (each step replaces the last; plan from where the drag
   * began, with absolute times), then `commit` it as one Undo step or
   * `cancel` it to put everything back. */
  async beginGesture(label: string): Promise<number> {
    const ack = await this.request({ type: "gesture", action: "begin", label });
    const id = (ack.value as { gesture?: number } | undefined)?.gesture;
    if (typeof id !== "number") throw new Error("No gesture");
    return id;
  }
  stepGesture(gesture: number, commands: Json[]) {
    return this.request({ type: "gesture", action: "step", gesture, commands });
  }
  commitGesture(gesture: number) {
    return this.request({ type: "gesture", action: "commit", gesture });
  }
  cancelGesture(gesture: number) {
    return this.request({ type: "gesture", action: "cancel", gesture });
  }
  getSetting(key: string) {
    return this.request({ type: "settings.get", key });
  }
  setSetting(key: string, value: Json) {
    return this.request({ type: "settings.set", key, value });
  }
  async subscribe(
    subscription: string,
    query: HostQuery,
    callback: (value: Json) => void,
    channels?: string[],
  ) {
    if (
      this.subscriptions.has(subscription) ||
      this.usedSubscriptions.has(subscription)
    )
      throw new Error("Duplicate or retired subscription ID");
    const entry: {
      revision: number;
      sequence: number;
      callback: (value: Json) => void;
      ready: boolean;
      pending?: Json;
    } = { revision: this.revision, sequence: -1, callback, ready: false };
    this.subscriptions.set(subscription, entry);
    let registered = false;
    try {
      const ack = await this.request({
        type: "subscribe",
        subscription,
        query,
        channels,
      });
      this.usedSubscriptions.add(subscription);
      registered = true;
      entry.ready = true;
      // A publication delivered before the ack wins over its initial snapshot.
      if (entry.pending !== undefined && entry.revision >= ack.revision)
        callback(entry.pending);
      else if (ack.value !== undefined) callback(ack.value);
      entry.revision = Math.max(entry.revision, ack.revision);
      entry.sequence = Math.max(entry.sequence, 0);
      delete entry.pending;
    } catch (error) {
      this.subscriptions.delete(subscription);
      if (registered && !this.retired) {
        try {
          await this.request({ type: "unsubscribe", subscription });
        } catch (cleanupError) {
          throw new AggregateError(
            [error, cleanupError],
            "Subscriber failed and native cleanup failed",
          );
        }
      }
      throw error;
    }
    return async () => {
      await this.request({ type: "unsubscribe", subscription });
      this.subscriptions.delete(subscription);
    };
  }
  publish(publication: HostPublication): boolean {
    publication = json(publication) as unknown as HostPublication;
    const entry = this.subscriptions.get(publication.subscription);
    if (
      this.retired ||
      !entry ||
      !this.matches(publication) ||
      !Number.isSafeInteger(publication.revision) ||
      publication.revision < entry.revision ||
      !Number.isSafeInteger(publication.sequence) ||
      publication.sequence < 1 ||
      publication.sequence <= entry.sequence
    )
      return false;
    const value = json(publication.value);
    entry.revision = publication.revision;
    entry.sequence = publication.sequence;
    this.revision = Math.max(this.revision, publication.revision);
    if (entry.ready) entry.callback(value);
    else entry.pending = value;
    return true;
  }
  /** Native realm retirement releases bindings/subscriptions independently of a tree commit. */
  retire() {
    this.retired = true;
    this.subscriptions.clear();
    this.usedSubscriptions.clear();
  }
  private matches(value: HostIdentity & { version: number }) {
    return (
      value.version === HOST_API_VERSION &&
      value.realm === this.identity.realm &&
      value.project === this.identity.project &&
      value.generation === this.identity.generation
    );
  }
}
