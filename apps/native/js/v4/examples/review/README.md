# Powermove Aero local demo

Launch Film in the separate **Powermove Aero Studio** profile is connected to a local web review. Use **Comments** in the toolbar to toggle the right panel. Open **Main** next to the project name for **History** and **Share**. Select the smaller **Main** menu in History to see branches. Other compositions use private extension storage.

- **Comments** supports timecode jumps, frame comments, replies, search and resolution. Use **+** to attach files (up to six, 6 MB combined) or type **@** to tag layers or comments. The arrow or Return posts a comment at the current frame. **@ Add to prompt** adds the selected comment to an unsent Agent draft. Shift-Return starts a new line. In Agent, type **@** for layers and comments or **/** for commands. Both lists open above the prompt. References can be removed without changing your message.
- **Capture part of the window** opens the native selection tool. Click for the window or drag for a region. Draw on the frozen image, then clear, cancel or attach. The marked image attaches to your current comment draft. Web captures include only the review viewport.
- **Home → Recents** shows project sync. It copies the saved Launch Film project and its original media into two local folders for a simulated iPad and iPhone. Use the options menu on the project sync row to pause or resume sync and view its size. The demo supports up to 32 MB for the project and its media. Use the web device selector to try title changes. A saved web version is marked as missing on Mac until downloaded. An offline edit stays separate. Review the iPad example and choose a title size before merging.
- **History** compares, restores and branches title versions. Select a version by name for these actions. Switch between Side by Side, Swipe and Difference in the viewer. The right panel shows changes and the timeline highlights affected clips. Open a private branch from **Main** and edit it in the regular editor. Choose **Submit branch…** to check the changes and include frame comments. Submitted branches appear at the top of **History**. Private comments go with the submitted version. The owner can comment, request changes or merge. Only the submitted snapshot is reviewed. Native actions apply to the two sample text layers. Web changes wait for **Get latest** on Mac. Version history tracks the title, its vertical position and size, and the text above it.
- **Share** opens the review, access controls, and the link editor. Browse the Store grid or preview Beat Markers and Liquid Chrome. Use **Yours** for private extension sharing and **Shared** to see shared items. Invitations, access levels, installs and suggested agent edits are local demonstrations. The vote, countdown, frame download and comment changes work locally. The browser player animates the sample artwork. Use sample data only. There are no accounts, cloud sync or remote recipients.

## Revision preview

Every page of the local site shares `web/theme.css`: its colors, orange main button and slider.

Choose **Revision preview** on the local owner page or visit [Launch Film revisions](http://127.0.0.1:47833/launch-film/revisions). **View link** still opens the Mac-connected review at `/launch-film`.

- Select a revision to loop the affected section, compare the original with the proposed change, reply, deny or resolve. In the open list, use ↑ and ↓ to browse, R to resolve and D to deny.
- The box under the film takes both comments and requests. It reads the sentence and shows where it will go, **Comment at 0:06** or **Ask Powermove**. Select that label to switch, or press C to start a comment. A comment keeps the time at which you began typing. The choice follows wording rules in `panels/agent/intent.ts`, shared with the editor, not a model, and anything uncertain is a comment.
- The model and permission menus list the app’s choices and remember yours. Permissions start on Auto. The sample replies do not use them.
- Drawing tools sit in the box’s own row, off the film. After a click, Space plays or pauses the film. Tab still reaches every control.
- The film lights the page around it (`revisions/light.js`). The interface uses the website’s copy of Geist. Inter is only for titles in the film.
- Try “Make the title blue” and then “A little bigger”. The local demo interprets a limited set of edits to the sample film. It does not contact an agent or edit a PMV file.
- **Suggest revision** posts the resulting changes to this page. **Share → Save review copy** downloads a standalone HTML file with the sample film, posted revisions, attachments, comments and decisions. Unsubmitted prompts stay out of the copy. Save before closing or reloading. Changes made in one copy do not sync to another copy or to the Mac.

Run `node revisions/smoke.mjs` against the test server on port 47832 for the revision and offline-copy checks. Its sound checks need a Chromium build with AAC. Run `bun test apps/native/js/v4/panels/agent/intent.test.ts` for the wording rules. Restart the server after editing the preview sources.

## Running locally

Build the native app from this branch for its toolbar popover, viewer, Recents and Store integrations. The local launcher uses an isolated Launch Film profile with the sample composition, its artwork and the Agent fork. From the web directory, run `npm ci --ignore-scripts --workspaces=false` and `bun server.ts`. The server listens only on the Mac at http://127.0.0.1:47833/owner and http://127.0.0.1:47833/launch-film. Stop it to disconnect the web demo. State and posted captures stay under the preview profile’s review-demo folder. The server has no endpoint to operate the native editor.

For this sample, copy the native helper from the web directory into the profile’s review-demo folder. Stage the manifest, index.tsx, connection.ts, aero.ts and review.ts as the aero-review extension. Fork the built-in agent and copy the updated mount.tsx, view.tsx, review.ts, citations.ts and completions.tsx from panels/agent into that fork. Replace relative ../../src/ imports with powermove/ imports. Install the two extensions with the local publish_extensions tool.

Run `bun test ./apps/native/js/v4/{panels/agent,examples/review}/review.test.ts ./apps/native/js/v4/examples/review/{aero,web/project}.test.ts` from the repository root. For browser checks use a fresh test directory and port 47832 with `AERO_DEMO_PORT=47832 AERO_DEMO_DATA="$(mktemp -d)" bun server.ts` and run `node smoke.mjs` in the web folder. CHROMIUM can point to a local Chromium executable.
