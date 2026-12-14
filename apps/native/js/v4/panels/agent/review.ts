import type { BuiltinEnv } from "../../src/builtin";
import type { AgentModel } from "./contract";

// Only active in a local fork running alongside the Comments preview.
export function reviewBridge(env: BuiltinEnv, model: AgentModel) {
  const { workspace, host, report } = env;
  if (!env.commands || !workspace) return;
  let mounted = true;
  // This preview uses the same picker for every provider. Only the search
  // fragment crosses panels, never the rest of the draft or conversation.
  let previous: string | undefined;
  const stopMentions = model.subscribe(() => {
    const { draft } = model.inspect().snapshot;
    const query = draft.text.match(/(?:^|\s)@([^@\s]*)$/)?.[1];
    if (previous === query) return;
    previous = query;
    void workspace
      .getLayout()
      .then((layout) => {
        if (
          !mounted ||
          previous !== query ||
          !layout.contributedPanels.some(({ id }) => id === "aero-review")
        )
          return;
        return workspace.runCommand("extension.v4:aero-review:mention", [
          host.identity.project,
          query ?? null,
        ]);
      })
      .catch(report);
  });
  // The Comments capture button uses exactly the same native region picker
  // and attachment limits as the Agent composer. Never accept a file path.
  const stopCapture = env.commands.register(
    { id: "reviewCapture", title: "Capture Window for Agent" },
    async ([project]) => {
      if (!mounted || project !== host.identity.project) return;
      const { snapshot: s, native } = model.inspect();
      if (project !== s.projectId) return;
      if (
        s.attachments.length >= 6 ||
        s.composerDisabled ||
        (native.connection !== "connected" && s.runId === null)
      ) {
        throw Error("Check Agent availability and its attachment limit.");
      }
      await model.dispatch({ type: "pickRegion" });
    },
  );
  // The review preview may append reference text to an existing draft. This
  // path never submits, changes access or creates a thread.
  const unsubscribe = env.commands?.register(
    { id: "reviewDraft", title: "Draft from review comments" },
    async ([data]) => {
      if (!data || typeof data !== "object" || Array.isArray(data)) return;
      const { project, prompt, replace } = data;
      if (
        project !== host.identity.project ||
        typeof prompt !== "string" ||
        !prompt.trim()
      )
        return;
      const { draft } = model.inspect().snapshot;
      if (typeof replace === "string" && !draft.text.endsWith("@" + replace))
        return;
      const text =
        typeof replace === "string"
          ? draft.text.slice(0, -replace.length - 1) + prompt + " "
          : draft.text.endsWith(prompt)
            ? draft.text
            : [draft.text.trimEnd(), prompt].filter(Boolean).join("\n\n");
      if (text !== draft.text) {
        await model.dispatch({
          type: "draft",
          text,
          base: draft.text,
          selection: [text.length, text.length],
          ...(draft.sent === undefined ? {} : { composerEpoch: draft.sent }),
        });
      }
      await env.workspace?.notify(
        "Added to Agent. Review the draft before sending.",
      );
    },
  );
  return () => {
    mounted = false;
    stopMentions();
    stopCapture();
    unsubscribe?.();
  };
}
