# Status Bar

This built-in owns the bottom strip of each editor window. Fork **status-bar**
to rearrange the state text, alerts, document facts, workspace switcher, and
contributed items. It is mounted by the shell, not added to the dock.

- `env.native("chrome.statusBar")` returns the window's latest snapshot:
  `visible`, `state`, `offline`, `dimensions`, `workspace`, `items` (ordered
  within each side), `chrome` (the status visibility overrides), `slots`
  (occupied extension slot ids), `leadingMount`, `trailingMount`, and
  `componentState` (the native component's live values), `statusStyle` and
  `workspaceStyle` (the resolved native style overrides).
- While playing, `dimensions` begins with `rate` ("Preview 24 fps"). Put that
  part in a text of its own with the id `status-rate`, and the app keeps it
  live there. Without one, the rate is as new as the last snapshot.
- `env.platform("chrome.statusBar.action", {kind, x, y, command})` routes
  `workspace` to the native workspace menu, `offline` to the offline-media
  dialog, and `command` to the editor's existing command dispatcher.
  Coordinates are relative to the surface and are optional.
- Preserve the semantic id `status-workspace` on the switcher to keep its
  native keyboard-focus position. Native host component mounts can be
  positioned with empty divs named `statusBar.leading`, `statusBar.trailing`,
  `statusBar.left`, `statusBar.center`, and `statusBar.right`. The first two
  carry the `replace`, `prepend`, or `append` mode in their snapshot; the
  last three refer to extension slot contributions.

The shell retains its native strip as a fallback while a replacement is
starting or if the extension fails. Native Settings, authentication, consent
and recovery windows are not owned by this surface. When a fork is selected
and media is offline, `protectedOffline` is true and the shell supplies a
native recovery button outside the fork, so the default source skips its
duplicate button.

## Customizing a fork

Edit the presentation in `mount.tsx`, keep the documented native bindings, and publish the fork.
