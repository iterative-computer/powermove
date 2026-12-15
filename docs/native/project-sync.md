# Project sync

Status: design, 2026-12-14. Nothing here is built. The Aero demo only copies a
project one way into two local folders.

The goal: a project behaves like a Figma file, and its media like files in
Google Drive. You never save, send or fetch anything. Open the project on any
device and it is as you left it. Two people can edit it together.

## What people get

- **It is always saved.** Edits appear at once on your screen and reach everyone
  else in under a second. There is no Save, Sync or Get Latest.
- **It opens anywhere.** The timeline opens first. Previews follow, then the
  original media as it is needed.
- **It works offline.** Keep editing, quit, restart. Your edits are sent when you
  reconnect.
- **Undo is yours.** It reverses your last edit, never someone else's.
- **History keeps itself.** Restoring an old version adds a new one on top, so
  nothing is lost.
- **Sharing is by person or link,** as viewer, commenter or editor. Projects are
  private until shared.

A `.pmv` file is still a separate copy, like downloading from Drive. Editing a
copy does not change the synced project.

## When two people edit at once

The server puts every edit in one order, and everyone ends with that result.
These are Figma's rules, plus the cases only a video editor has.

| Both people | Result |
|---|---|
| Change different things, even on one layer | Both are kept |
| Change the same setting | The last one to reach the server wins |
| Edit the same text | The last one wins whole; the words are not mixed |
| One deletes a layer, one edits it | The layer is deleted. The person who deleted it can undo |
| Reorder layers | Each move is kept as "after this layer" |
| Parent two layers to each other, or nest compositions in a loop | The second is refused and reverts on that screen |
| Trim and move the same clip | Start, length and source offset count as one setting, so a clip is never half of each |
| Add keyframes to one property | Both are kept, unless they are at the same time; then the last wins |
| Ripple edit while someone trims | Each edit lands whole or not at all. Clips can overlap, as they would if one person did both |

While your own edit is on its way, an older value from the server never replaces
it, so a slider does not jump under your hand. A drag sends its progress live and
counts as one Undo step.

An agent run is another editor, under the name of the person who started it. Its
edits follow the same rules and can be undone as one step.

### Offline

On reconnecting, the app gets the current project and applies your waiting edits
on top, in order, with the rules above. A long offline session can win over newer
work, so the app saves a version just before applying it and, if an edit replaced
someone else's, says so once with a link to that version.

## Media

- Files are stored by the fingerprint of their contents, as they are on disk
  today. The same file is uploaded once per project owner, and a changed file is
  a new one.
- A small preview goes up first, so others can watch before the original arrives.
  The original follows in the background, in pieces that resume.
- Other devices download what they show and drop what they have not used when
  space runs low. A project can be kept on the device for offline work.
- Nothing is dropped from a device until the server has confirmed its copy.
- Export waits for the originals it needs and shows that progress. It never
  quietly exports previews.
- Media linked from an external drive uploads previews only, unless the person
  turns originals on.

## Where it shows

| Place | What appears |
|---|---|
| Beside the project name | Nothing when all is well. "Offline" or "Uploading 3 files" when it is not |
| Toolbar | The people in the project now, and Share |
| Viewer and timeline | Other people's selections, in their colour |
| Home | Synced and shared projects in the normal list |
| Version history | Automatic and named versions, in the menu that exists |
| A message | Only when a person must act: storage is full, access was removed, or the app must update |

The demo's sync row, Pause Sync, Get Latest, the Sync tab and the device list all
go. Pause becomes "Work offline" in the File menu.

## How it works

```
Editor ── kernel ── waiting edits (on disk) ══ WebSocket ══ project room ── SQLite
   └──── media store ───────────── HTTPS, in pieces ─────────────── R2
```

**Project room.** One Cloudflare Durable Object per project orders the edits and
passes them on. `apps/cloud` already runs Durable Objects, R2 and accounts.
Projects, members and roles go in Postgres. Every message is checked against the
person's role, and removing someone closes their connection.

The room stores the project as rows (settings, layers, properties) and changes
only the rows an edit touches. It must not load the whole project: our documents
reach 180 MB, and a room's memory is small. A SQLite row holds at most 8 MB, so a
long keyframe list needs several rows.

**Messages**

| Message | Holds |
|---|---|
| `hello` | Project, device, last edit number seen, app format |
| `edit` | The device's own edit number and a batch of operations |
| `ack` | That number and its place in the project's order |
| `change` | Someone else's batch and its place in the order |
| `snapshot` | The whole project, when a device is too far behind |
| `presence` | Selection and playhead; never stored |

The room ignores an edit number it already has, so a retry is harmless. It
acknowledges an edit only after storing it. Batches go at most 30 times a second.

**In the app.** The kernel stays the only writer. Its journal already records each
edit before confirming it; sync adds a marker for what the server has. Remote
changes enter as writes outside history, so they never join your Undo.

**Addresses must change.** `pm-model` operations already insert, delete and
reorder layers by ID, but they reach a layer's settings by its position in the
list. Position is unsafe once two people edit. On the wire:

- a layer is named by its ID;
- an insert or move says which layer it follows, or the nearest earlier one left;
- a keyframe is named by its property and time, because keyframes have no ID.
  Moving one is a delete and an add in the same batch.

The `.pmv` format does not change.

**Versions.** One every 30 minutes of editing, plus before a restore, before a
large offline merge, and whenever someone names one. Media in any kept version is
kept.

**Older apps.** If the project uses something an app does not know, that app opens
it for viewing and asks to update. It never writes the project back.

## Turning it on

Signed out, everything stays on the Mac as now. At first sign-in the app asks once
whether to sync existing projects. It never uploads them without that answer. New
projects then sync by default. A `.pmv` opened from iCloud Drive or Dropbox stays a
file. Deleted projects stay in Trash for 30 days.

Data is encrypted on the way and in storage. It is not end-to-end encrypted: the
server has to read edits to merge them.

## Build order

1. **The rules.** Merge and address translation as a module with no network.
   Random edits from several simulated devices, with drops, repeats and
   restarts, must always end the same everywhere.
2. **One person, two Macs.** Room, waiting edits, media and offline.
3. **Several people.** Share, roles and live selections.
4. **History, then web and iOS,** using the same module.

Before step 3 ships: an edit shows on a second device in 600 ms for 95% of
edits; killing the app or the room at any point loses no confirmed edit; a
removed person can neither read nor write.

## Decided, 2026-12-14

1. **Originals upload by default** and count against the plan's storage. Media
   linked from an external drive stays the exception above.
2. **The project's owner pays** for its storage, as in Drive.
3. **Version history lasts** 30 days on the free plan and has no limit on paid
   plans. Named versions always stay.

## Sources

- [How Figma's multiplayer works](https://www.figma.com/blog/how-figmas-multiplayer-technology-works/)
  and [making it more reliable](https://www.figma.com/blog/making-multiplayer-more-reliable/)
- [Figma version history](https://help.figma.com/hc/en-us/articles/360038006754)
- [Stream and mirror files in Drive](https://support.google.com/drive/answer/13401938)
- [Durable Object limits](https://developers.cloudflare.com/durable-objects/platform/limits/)
- [Kernel](kernel.md), [media store](../engine/media-store.md) and
  [document storage](../engine/document-memory.md)
