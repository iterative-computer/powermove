# Powermove Aero local demo

Launch Film in the separate **Powermove Aero Preview** profile is connected to a local web review. Click the history icon next to search to open History, Devices and Share. The **Main** toolbar item is a second entry point. Other compositions use private extension storage.

- **Comments** supports timecode jumps, frame comments, replies, search and resolution. Use **+** or type **@** to tag layers or comments. The arrow or Return appends text to an unsent Agent draft. Shift-Return starts a new line. The same picker works across providers while Comments is open.
- **Capture Window** uses the existing native Agent picker. Click for the window or drag for a region. Draw on the frozen image, then clear, cancel or attach. The desktop image goes to Agent. Web captures include only the review viewport and attach to the comment. They are saved locally when posted.
- **Devices** resumes a shared playhead. The web device selector simulates Mac, iPad and iPhone. A saved web version is marked as missing on Mac until downloaded. An offline edit stays separate. Review the iPad example and choose a title size before merging.
- **History** compares, restores and branches title versions. **Edit branch** opens the private editor. Suggest changes, request revisions, send an update or merge. Only the submitted snapshot is reviewed. Native actions apply to the two sample text layers. Web changes wait for **Get latest** on Mac. The demo tracks headline text, vertical position, size and kicker text, not whole-project revisions.
- **Share** opens the review, access controls, link editor and extension previews. Invitations, access levels, installs and suggested agent edits are local demonstrations. The vote, countdown, frame download and comment changes work locally. The browser player animates the sample artwork; it is not a video render. Use sample data only. There are no accounts, cloud sync or remote recipients.

## Running locally

The local launcher uses an isolated Launch Film profile with the sample composition, its artwork and the Agent fork. From the web directory, run `npm ci --ignore-scripts --workspaces=false` and `bun server.ts`. The server listens only on the Mac at http://127.0.0.1:47831/owner and http://127.0.0.1:47831/launch-film. Stop it to disconnect the web demo. State and posted captures stay under the preview profile’s review-demo folder. The server has no endpoint to operate the native editor.

For this sample, copy the native helper from the web directory into the profile’s review-demo folder. Stage the manifest, index.tsx, connection.ts, aero.ts and review.ts as the aero-review extension. Fork the built-in agent and copy panels/agent/mount.tsx and panels/agent/review.ts into that fork, changing the relative builtin import to powermove/builtin. Install the two extensions with the local publish_extensions tool.

Run `bun test ./apps/native/js/v4/{panels/agent,examples/review}/review.test.ts ./apps/native/js/v4/examples/review/aero.test.ts` from the repository root. For browser checks use a fresh test directory and port 47832 with `AERO_DEMO_PORT=47832 AERO_DEMO_DATA="$(mktemp -d)" bun server.ts` and run `node smoke.mjs` in the web folder. CHROMIUM can point to a local Chromium executable.
