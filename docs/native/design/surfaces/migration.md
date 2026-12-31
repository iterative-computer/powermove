# Native first launch, consent and outcomes

Rows N001 N002 N003. Grammar: [README](README.md) §1–5. Contract:
[first-launch.md](../../first-launch.md), model `pm-first-launch::{run, Event, Outcome,
Step, secrets}`. These surfaces exist only in native. Everything here is written for a
person who is anxious about their work, so every screen says what's safe.

Naming: the existing app is **the original app**; this app is `Powermove` (never
`Powermove Native` in user-facing copy).

No new tokens. Reuses the Welcome window frame (S107).

## The gate

The first-launch gate is the Welcome window frame, shown before any library opens,
because the shell keeps the library closed until the coordinator returns. Layout: mark,
`t.display` title, `t.reading` `c.secondary` line, status block, footer buttons trailing,
with a leading `Quit Powermove` wherever waiting is possible. Closing the window
quits the app. Quitting at any point is safe, and the next launch resumes.

## N001 Waiting and copying

| `Event` / state | Title | Line | Status block | Buttons |
|---|---|---|---|---|
| `WaitingForElectron`, local | `Quit the original app to continue` | `Powermove copies your library while the original app is closed. Save your work there and quit it.` | spinner + `Waiting for the original app to quit…` | none; continues by itself |
| Owner unknown or on another Mac | `The original app might still be open` | `It looks like the original app is using this library, possibly on another Mac. Close it there, then check again.` | | `Check Again` (default) |
| Checkpoint | `Copying your library` | `Your original app stays unchanged, and this copy never replaces it.` | step status + step card | `Pause` |
| `NeedsFolderAccess` | `Allow access to your media` | `Some of your original media is in {folders}, which macOS protects. When you continue, macOS asks whether Powermove can open them. Choose Allow.` | card: folder, file count | `Skip These Files`, `Continue` (default) |
| Folder prompt unanswered | `Waiting for macOS` | `macOS is asking whether Powermove can open your files in {folder}. Choose Allow in its dialog. If you don’t see it, it may be behind this window.` | spinner + `Waiting for your answer…` | `Skip These Files` (no default) |
| Interrupted, resumed | same | same | `Picking up where it stopped…` then the step | `Pause` |
| Paused | `Copying is paused` | `It picks up where it stopped. You can quit and come back.` | step, frozen `ProgressRow` | `Resume` (default) |
| Low disk | `Not enough space` | `Powermove needs {needed} free to copy your library, and this Mac has {available}. Nothing was deleted.` | | `Check Again` (default) |
| Failed | `Copying stopped` | `Your original app and library weren’t changed. {ServiceErrorCode informative}` | `Details` disclosure | `Try Again` (default) |
| Profile refused | `Powermove can’t start` | `Its library folder isn’t usable. Your original app wasn’t changed.` | `Details` disclosure | `Quit Powermove` |

**Steps**, from `Event::Started`/`Progress`, as a Settings-style card (title left, value
right, inset hairlines, the running row's bar under it): `Library snapshot` (bytes),
`Media check` (`{done} of {total} projects`), `Projects` (counts), `Media` (counts · bytes),
`Settings and extensions`. Earlier rows read `Done`; later rows are empty. Bytes come from
`source_access::Activity`, never invented; a step with no total slides an indeterminate
bar. The status line says what's happening (`Taking a snapshot of your library…`,
`Checking your media…`, `Copying projects…`, `Copying media…`, …).

Names and paths never appear here: the event carries counts only.

`Pause` shows `Pausing…` with Pause disabled until the copy reaches a safe stop, then
`Copying is paused`.

`Details` shows selectable `MONO_FONT` text and goes to the Error Log. No secret or user
path is included. There is no editor during the gate, so its copy points at Details, never
at a menu.

**The library won't open.** Title `Your library couldn’t open`, line `Nothing was changed.
If Powermove is open in another window or on another account, quit it, then try
again.`, Details, `Quit Powermove` and `Try Again`. This also opens the window on a
launch that had none. The editor never opens without its library.

**An agent has the library.** Not a failure, so there is no Details. While its call or
export runs, title `Opening Powermove`, line `An agent is still working in your library.
Powermove opens when its current task finishes.`, spinner with `Waiting for the agent…`,
`Stop Agent and Open…` and, under it, `Quit Powermove`. The window appears only if the
wait passes a second, and the editor opens by itself afterwards. After 60 s, title `An agent is still working`, line `Powermove
can’t open your library until the agent’s task finishes. Try again when it’s done.`,
`Try Again` (default), `Stop Agent and Open…` and `Quit Powermove`, one to a line:
the accent button, a plain button as wide, a link.

`Stop Agent and Open…` asks first: title `Stop the agent’s task?`, line `Changes from its
unfinished task are undone, and an unfinished export is discarded.`, `Stop and Open` and
`Keep Waiting` (default). The question stays when the 60 s run out; `Keep Waiting` then
starts another wait. If the agent finishes meanwhile, the editor opens. After `Stop and
Open`: `Opening Powermove`, line `Powermove opens when the agent’s task has stopped.`,
spinner with `Stopping the agent’s task…`, `Quit Powermove`. It stays for one more
wait if the 60 s run out meanwhile. Stopping is never the
primary button, and Return never presses it.

**Normal path.** With nothing to review, `Your library is ready` is skipped and the editor
opens by itself. No click is needed unless encrypted values exist (N002) or a row below
has something to say.

**Later launches.** An unchanged original costs a metadata check. Otherwise its changes
come in before the library attaches, with no gate; if that passes one second, the Welcome
frame shows `Updating Your Library`, `Your original app stays unchanged.`, spinner +
`Bringing in your recent work…` and `Quit Powermove`. New media then lands behind
the open library. If the original app is running, the delta waits silently for a later
launch.

VoiceOver: the status block is a polite live region, throttled to one update per 5 s.
Title gets focus on each state change. Return activates the default.

## N002 Keychain consent

Appears only when encrypted values exist. The app never touches Keychain before the
person chooses to.

| State | Title | Line | Buttons |
|---|---|---|---|
| `NeedsSecretConsent{interrupted: false}` | `Keep your sign-ins` | `secrets::PROMPT` verbatim: `Powermove can keep your extension secrets and sign-ins. Continue to allow one macOS Keychain request for Powermove Safe Storage. Your original app stays unchanged.` | `Not Now`, `Continue` (default) |
| Waiting for the system | same | same; status `Waiting for macOS…` | disabled |
| Denied or cancelled | `Keychain access wasn’t allowed` | `Your sign-ins and extension values stay in the original app. You can sign in again here, or try again.` | `Continue Without Them` (default), `Try Again` |
| `interrupted: true` | `The Keychain request didn’t finish` | `Powermove stopped before macOS answered. Continuing asks macOS one more time. Your original app stays unchanged.` | `Not Now`, `Continue` (default) |
| Partly imported | no extra screen; N003 lists the rest | | |

`Continue` here is deliberately the default: it opens a system prompt, which is the
real decision, and the person answers there. The macOS Keychain alert is system-owned
and must not be imitated. Retries are always a fresh click, never automatic. `Not Now`
and `Continue Without Them` finish migration without secrets: S070 and S083 then show
signed-out states, and S011 shows *Needs re-entry*.

**Model gap for the lane:** `pm-first-launch` has `resume_with_secret_consent` but no
explicit decline. A lane needs one (`skip_secret_consent`) so `Not Now` can reach
`Complete`, and a later retry entry, Settings ▸ Accounts row `Bring Sign-Ins from the
Original App…`. Until it lands the lane stops at `DESIGN-TODO(opus)`: it may not hide
`Not Now`.

Never show a decrypted value, an item name beyond the prompt, or a count of secrets.

## N003 Outcomes

From `Outcome::Complete{projects, history_refusals, missing_projects, blocked_owners,
proxy_only, already_offline}`.

**Summary** — last gate screen. Title `Your library is ready`, line `{n} projects were
copied. Your original app stays unchanged.` If all counts but `projects` are zero there
are no rows. Otherwise a grouped card with one row per non-zero count, omitting others:

| Count | Symbol | Row |
|---|---|---|
| `history_refusals` | `exclamationmark.triangle.fill` `c.warning` | `{n} projects came across without their Undo history. Their current state is complete.` |
| `missing_projects` | `c.warning` | `{n} projects couldn’t be read. They’re kept safely and weren’t changed.` |
| `blocked_owners` | `xmark.octagon.fill` `c.danger` | `{n} projects need media that went missing. They’ll ask you to find it.` |
| `proxy_only` | `info.circle` `c.secondary` | `{n} media files came across as proxies only. Exports using them show a warning until you relink the originals.` |
| `already_offline` | `info.circle` `c.secondary` | `{n} media files were already offline.` |

Buttons: `Show Report…` (with rows), `Open Powermove` (default). Onboarding is
skipped if the source completed it.

**Migration Report** — `Window ▸ Migration Report`, a standard window like the Error Log
(S053), available any time after migration.

| Section | Rows | Action |
|---|---|---|
| `Projects Without Undo History` | project name | `Open` |
| `Projects That Couldn’t Be Read` | project name | `Show in Finder` |
| `Waiting for Media` | project, count | `Relink…` |
| `Proxy-Only Media` | file, project | `Relink…` |
| `Kept Aside` | quarantined item, reason `Powermove couldn’t recognise this.` | `Show in Finder` |
| `Conflicts` | key or file; `Both versions were kept.` | `Show in Finder` |
| `Sign-Ins Not Copied` | account or extension display name only | `Set Up…` |

Footer: `Copy Report` (no paths beyond the Mac's own, no secrets), `Show Library in
Finder`. Empty section: omitted. Everything empty: `EmptyState` `checkmark.circle`,
`Nothing to Review`, `Everything came across.`

**Opening a blocked project** — alert: `Media for “{project}” is missing.` / `Powermove
Native can’t open this copy until the media is found. The original project wasn’t
changed.` / `Relink…` (default) · `Cancel`. Offline projects aren't blocked: they open
with S006's offline treatment.

**Proxy-only export** — Export sheet warning line, `c.warning` with symbol: `This uses
proxy-only media, so quality may be lower. Relink the originals for full quality.` Export
stays enabled.

**Conflict review.** Three-way merge isn't built, so conflicts are reported and both
sides kept. No merge UI ships. The row's action stays `Show in Finder`.

**Going back.** There is no reverse migration (owner decision, 2026-11-04), and no copy
may suggest one. Native never touches the original library, so the original app keeps
everything as it was at the copy. Work done in Native doesn't move back. Native's external
`.pmv` saves stay rollback-compatible by default, but a file using something the original
app can't read (new 3D, for one) won't open there.

Report footer adds `About Going Back…`, an alert:

| Part | Copy |
|---|---|
| Message | `Your original app still has everything from before.` |
| Informative | `Work you do in Powermove doesn’t move back to it. It can open a .pmv saved here only if it can read everything in the file. If it can’t, it refuses the file, and the file isn’t changed.` |
| Button | `OK` |

**Refusal in the original app.** This alert belongs to the Electron transition release, not
to Native. The original app checks a `.pmv` before opening it and refuses a file it can't
read fully; it never opens part of one, never migrates it and never writes to it.

| Part | Copy |
|---|---|
| Message | `“{file}” needs a newer version of Powermove.` |
| Informative | `This version can’t read it, so it wasn’t opened. The file wasn’t changed.` |
| Button | `OK` |

Project-library rows are unaffected, because Native's library is a separate copy.

## Don't

- Don't use a percentage the model doesn't report.
- Don't imitate the Keychain alert, or read Keychain without a fresh click.
- Don't show names or paths on the gate.
- Don't describe the copy as a move.
- Don't promise that work can go back, or that every `.pmv` from Native opens in the
  original app.
