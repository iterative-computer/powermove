import type { BuiltinEnv } from "../../src/builtin";
import type { AgentModel } from "./contract";
import type { Citation } from "./citations";

export type ReviewItem = {
  id: string;
  text: string;
  composition: string;
} & (
  | { kind: "layer"; detail: string }
  | {
      kind: "comment";
      author: string;
      time: string;
      frame: number;
      layerId?: string;
      branchId?: string;
    }
);
export type ReviewOptions = {
  items: ReviewItem[];
  select: (item: ReviewItem, base: string) => void;
};
export const mention = (text: string) => text.match(/(?:^|\s)@([^@\s]*)$/)?.[1];

function valid(item: unknown): item is ReviewItem {
  if (!item || typeof item !== "object") return false;
  const r = item as ReviewItem;
  return (
    typeof r.id === "string" &&
    !!r.id &&
    typeof r.text === "string" &&
    !!r.text.trim() &&
    typeof r.composition === "string" &&
    !!r.composition &&
    ((r.kind === "layer" && typeof r.detail === "string") ||
      (r.kind === "comment" &&
        typeof r.author === "string" &&
        typeof r.time === "string" &&
        Number.isSafeInteger(r.frame)))
  );
}

// Store references with the thread's existing quoted context. Text, attachments,
// and quotes remain separate, including across draft saves and queue edits.
export async function addReference(
  model: AgentModel,
  item: ReviewItem,
  base?: string,
) {
  const { threadId, draft, projectId } = model.inspect().snapshot;
  if (base !== undefined) {
    const query = mention(base);
    if (query === undefined || draft.text !== base) return;
    const text = base.slice(0, -query.length - 1);
    await model.dispatch({
      type: "draft",
      text,
      base,
      selection: [text.length, text.length],
      ...(draft.sent === undefined ? {} : { composerEpoch: draft.sent }),
    });
  }
  const current = model.inspect().snapshot;
  if (
    current.projectId !== projectId ||
    current.threadId !== threadId ||
    current.draft.sent !== draft.sent
  )
    return;
  const { text, ...review } = item;
  const messageId =
    "review:" + JSON.stringify([item.composition, item.kind, item.id]);
  const citation: Citation = {
    messageId,
    text,
    start: 0,
    end: text.length,
    comment: "",
    review,
  };
  const old = current.draft.citations ?? [];
  const existing = old.findIndex((q) => q.messageId === messageId);
  const citations = old.slice();
  if (existing < 0) citations.push(citation);
  else citations[existing] = citation;
  await model.dispatch({ type: "citations", citations });
}

export function reviewBridge(
  env: BuiltinEnv,
  model: AgentModel,
  publish: (options: ReviewOptions) => void,
) {
  const { host, report } = env;
  if (!env.commands) return;
  let request = 0;
  let thread: string | undefined;
  let layers: ReviewItem[] = [];
  let composition = "";
  let mounted = true;
  function show(items: ReviewItem[]) {
    const current = request;
    publish({
      items,
      select(item, base) {
        if (
          mounted &&
          request === current &&
          model.inspect().snapshot.threadId === thread
        )
          void addReference(model, item, base).catch(report);
      },
    });
  }
  // Search is local to Agent. Only ask Comments for the current composition's
  // open threads, once per picker opening. Layer search works without Comments.
  const update = () => {
    const s = model.inspect().snapshot;
    const next = mention(s.draft.text) === undefined ? undefined : s.threadId;
    if (thread === next) return;
    thread = next;
    const current = ++request;
    layers = [];
    composition = "";
    show([]);
    if (next === undefined) return;
    void (async () => {
      // Agent mounts as a built-in panel, so its plain project query omits the
      // composition and layer lists; ask for those two channels directly.
      const [p, comp, list] = await Promise.all([
        host.query("project").then((r) => r.value as { project: string }),
        host
          .query("project", ["composition"])
          .then((r) => r.value as { id?: string } | null),
        host
          .query("project", ["layers"])
          .then(
            (r) => r.value as { name: string; type: string; id: string }[],
          ),
      ]);
      if (
        !mounted ||
        current !== request ||
        p.project !== host.identity.project ||
        !comp?.id
      )
        return;
      composition = comp.id;
      layers = (Array.isArray(list) ? list : [])
        .map((l) => ({
          kind: "layer" as const,
          id: l.id,
          text: l.name,
          detail: l.type,
          composition,
        }))
        .filter(valid);
      show(layers);
      await askComments();
    })().catch(report);
  };
  // A message, not a command: Comments may be missing, or still loading when
  // a saved draft already ends in "@", and neither is an error.
  const askComments = async () => {
    if (mounted && thread !== undefined && composition)
      await env.messages?.send("aero-review:mention", [
        host.identity.project,
        composition,
        String(request),
      ]);
  };
  const stopReady = env.messages?.on("aero-review:ready", () => {
    void askComments().catch(report);
  });
  const stopList = env.commands.register(
    { id: "reviewItems", title: "Show comment references" },
    ([project, key, items]) => {
      if (
        !mounted ||
        project !== host.identity.project ||
        key !== String(request) ||
        !Array.isArray(items) ||
        thread === undefined
      )
        return;
      show([
        ...layers,
        ...items
          .filter(valid)
          .filter((i) => i.kind === "comment" && i.composition === composition),
      ]);
    },
  );
  const stopAdd = env.commands.register(
    { id: "reviewDraft", title: "Add reference to Agent" },
    async ([data]) => {
      if (!mounted || !data || typeof data !== "object" || Array.isArray(data))
        return;
      if (
        data.project !== host.identity.project ||
        data.project !== model.inspect().snapshot.projectId ||
        !valid(data.reference)
      )
        return;
      await addReference(model, data.reference);
    },
  );
  const stop = model.subscribe(update);
  update();
  return () => {
    mounted = false;
    stop();
    stopReady?.();
    stopList();
    stopAdd();
  };
}
