# Agent built-in v4 panel

The conversation with the agent: thread bar, transcript, composer and the changes a turn made (panel `agent`).

- `contract.ts`: the `Publication` the host sends (rows, run, draft, settings, queue) and every `Action`. `present.ts`: what the transcript shows, worked out from the rows without a view or a host. `view.tsx`: the panel. `changes.tsx`: a turn's changed layers. `pill.tsx`: the turn's clock and phase.
- The model is native. `HostAgentModel` reads it with `panel.agent.read`, sends model actions with `panel.agent.dispatch` and follows the `agent` channel. An action carries the publication it was made against, so a stale one is refused rather than overwriting a newer draft.
- Copy sends the full message directly to the window through `ext.clipboard.writeText`. It works across project revisions and shows a checkmark when the native clipboard confirms the write.
- The composer, the transcript's scrolling and the pop-up menus (`agentMenu`) are native controls the view declares.

## Customizing a fork

Call `fork_builtin_extension` with `{"id":"agent"}` to copy this panel into your extension staging directory. Edit view.tsx (header, conversation presentation and composer); retain HostAgentModel and the existing dispatch routes for real actions.
Use Powermove design tokens for styles, not literal colors or dimensions. Keep `mount.tsx` as the entry and use the shipped `powermove/*` runtime modules; they provide the same exports as the original panel.
Do not edit `.forked-from/` (the rebase baseline). Call `publish_extensions` with `{"extensions":[{"id":"agent-fork","action":"created","summary":"Customize panel"}]}` to replace the built-in, or action `updated` for later edits. The panel ID and host data remain the same.
