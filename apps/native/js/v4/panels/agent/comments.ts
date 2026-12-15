import { createContext } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import type { BuiltinEnv } from "../../src/builtin";
import type { Json } from "../../src/protocol";

// The prompt is the one place to write: it asks Powermove, or it leaves a
// comment through the Comments extension. The two panels only exchange
// messages, so either works without the other. Comments hides its own box
// while this one is on screen.

/** What Comments can take right now. */
export type CommentTarget = {
  project: string;
  composition: string;
  /** "Main", or the branch being reviewed. */
  place: string;
  people: string[];
  files: { name: string; path: string }[];
};
/** A started comment: its frame and place stay put while it is written. */
export type CommentStart = {
  id: string;
  project: string;
  composition: string;
  place: string;
  time: string;
};
export type CommentBox = {
  target?: CommentTarget;
  start?: CommentStart;
  /** Counts requests from elsewhere (the C key) to write a comment. */
  asked: number;
  begin: () => void;
  forget: () => void;
  file: (action: "add" | "capture" | "remove", path?: string) => void;
  post: (text: string, refs: { kind: string; id: string }[]) => Promise<void>;
};
export const Commenting = createContext<CommentBox | undefined>(undefined);

const object = (data: unknown): data is Record<string, Json> =>
  !!data && typeof data === "object" && !Array.isArray(data);

/** The messages behind the box, apart from Preact so tests can drive them. */
export function commentBridge(
  env: BuiltinEnv,
  changed: (
    change: Partial<Pick<CommentBox, "target" | "start">> & { asked?: true },
  ) => void,
) {
  const m = env.messages!;
  const project = env.host.identity.project;
  const tell = (channel: string, data: Json = null) =>
    void m.send(channel, data).catch(env.report);
  let serial = 0;
  let waiting:
    | { key: string; resolve: () => void; reject: (e: Error) => void }
    | undefined;
  const stops = [
    m.on("aero-review:target", (data) =>
      changed({
        target:
          object(data) && data.project === project
            ? (data as unknown as CommentTarget)
            : undefined,
      }),
    ),
    m.on("aero-review:started", (data) => {
      if (object(data) && data.project === project)
        changed({ start: data as unknown as CommentStart });
    }),
    m.on("aero-review:compose", (data) => {
      if (data === project) changed({ asked: true });
    }),
    m.on("aero-review:posted", (data) => {
      if (!object(data) || !waiting || data.key !== waiting.key) return;
      const { resolve, reject } = waiting;
      waiting = undefined;
      if (typeof data.error === "string") reject(Error(data.error));
      else resolve();
    }),
    // Comments may load after the Agent does, or reload.
    m.on("aero-review:ready", () => tell("agent:comment-box", project)),
  ];
  tell("agent:comment-box", project);
  return {
    begin: () => tell("agent:comment-start", project),
    file: (action: string, path?: string) =>
      tell("agent:comment-file", { project, action, path: path ?? null }),
    async post(
      start: CommentStart | undefined,
      text: string,
      refs: { kind: string; id: string }[],
      patience = 20000,
    ) {
      if (waiting) throw Error("The last comment is still being posted.");
      const key = env.host.identity.project + ":" + ++serial;
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        await new Promise<void>((resolve, reject) => {
          waiting = { key, resolve, reject };
          timer = setTimeout(
            () => reject(Error("Comments did not answer. Your words are still here.")),
            patience,
          );
          tell("agent:comment", { key, project, text, refs, start: start ?? null } as unknown as Json);
        });
      } finally {
        clearTimeout(timer);
        waiting = undefined;
      }
    },
    stop: () => stops.forEach((stop) => stop()),
  };
}

export function useCommentBox(
  env: BuiltinEnv | undefined,
  thread: string,
): CommentBox | undefined {
  const [target, setTarget] = useState<CommentTarget>();
  // Each thread keeps its own draft, so each keeps its own comment's frame.
  const [starts, setStarts] = useState<Record<string, CommentStart | undefined>>({});
  const [asked, ask] = useState(0);
  const current = useRef(thread);
  current.current = thread;
  const bridge = useRef<ReturnType<typeof commentBridge> | undefined>(undefined);
  useEffect(() => {
    if (!env?.messages) return;
    const live = commentBridge(env, (change) => {
      if ("target" in change) setTarget(change.target);
      if (change.start)
        setStarts((all) => ({ ...all, [current.current]: change.start }));
      if (change.asked) {
        ask((n) => n + 1);
        // The panel may be on its way in; the field is there after it lays out.
        setTimeout(
          () => void env.platform("focus", "agent-composer-text").catch(env.report),
          200,
        );
      }
    });
    bridge.current = live;
    return () => {
      bridge.current = undefined;
      live.stop();
    };
  }, [env]);
  const start = starts[thread];
  return useMemo(
    () => ({
      target,
      start,
      asked,
      begin: () => bridge.current?.begin(),
      forget: () => setStarts((all) => ({ ...all, [current.current]: undefined })),
      file: (action, path) => bridge.current?.file(action, path),
      post: async (text, refs) => {
        if (!bridge.current) throw Error("Comments is unavailable.");
        await bridge.current.post(start, text, refs);
      },
    }),
    [target, start, asked],
  );
}
