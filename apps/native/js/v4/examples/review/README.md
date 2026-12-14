# Comments preview

Open **Comments** in the native editor. The preview is local and works with any provider.

- Click a timecode to move the playhead. **+ New** captures the current frame and selected layer, if any. The panel saves comments and replies in extension storage for the current project and composition.
- Choose **@ Add to prompt**, type **@** in the draft or use **@ Mention**. Choose an item to attach it and click its × to remove it. **Open in Agent** appends the selected references to the current draft without sending it.
- With the Agent fork installed and Comments visible, a trailing **@** in Agent opens the same picker in Comments. Choosing a result there inserts its text directly into Agent.
- In the Launch Film sample, **View Sky title** switches from Main to a separate, editable composition. **View Main** switches back. **Propose edits** previews a note and the owner's view. The sample web threads are fixtures. There is no network sync, remote delivery or merge.

## Local development

On a separate profile, stage this directory's manifest, index.tsx and review.ts as the aero-review extension. Fork the built-in agent and copy panels/agent/mount.tsx and panels/agent/review.ts into that fork, changing the relative builtin import to powermove/builtin. Install both with the local publish_extensions tool. The built-in's regular draft and submit paths stay intact. The sample-specific comparison requires the preloaded Launch Film project.

From the repository root, run the focused tests with `bun test ./apps/native/js/v4/{panels/agent,examples/review}/review.test.ts`.
