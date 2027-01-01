# Claude Code and Codex updates

New Claude and ChatGPT models arrive with new versions of Claude Code and Codex.
Powermove installs exact versions, by their npm SHA-512, and never npm's `latest`.
Each build ships with one of each (`runtime-pins.json`). A newer one can take its
place without an app release once it has been tested and approved here.

An approval is for the Macs and for Linux (x86-64) at once. Each Linux pin stands
beside the Mac's in `runtime-pins.json`, with the archive's size. When a pin moves, move the Linux ones
of the same version too, and run `crates/agents/scripts/capture-runtime-layout.py`.

The two are apart: each has its own schedule, signing key, GitHub environment and
branch, so one can be approved, paused or taken back without the other.

| | Claude Code | Codex |
| --- | --- | --- |
| Environment and branch | `claude-runtime` | `codex-runtime` |
| Secret | `CLAUDE_APPROVAL_PRIVATE_KEY` | `CODEX_APPROVAL_PRIVATE_KEY` |
| Public key (`crates/agents/fixtures`) | `claude-approval-key.txt` | `codex-approval-key.txt` |
| Test (`crates/agents/tests`) | `claude_release.rs` | `codex_release.rs` |
| Signed by, on the Mac | Anthropic, `Q6L2SF6YDW` | OpenAI, `2DC432GLL2` |
| Signed by, on Linux | Anthropic's release key, over the checksums | OpenAI's release workflow, over the same files as a package |

## What happens each weekday

`.github/workflows/runtime-updates.yml` runs once for each, as four jobs:

1. **candidate** takes the newest release that has been on npm for a day, checks
   both archives against npm's SHA-512 and their maker's code signature, and lists
   the models it has with nobody signed in. It goes on when they differ from the
   approved version's, or when that approval is two weeks old. Every approval is a
   large download for everyone, so most releases are skipped.
2. **test** runs the real program through Powermove's own code against a local
   stand-in for Anthropic's or OpenAI's API: the sign-in page, then a whole turn in
   each access with a Powermove tool, the reply schema and the sandbox. It tests
   with `main` and with the latest released Powermove, if that has the test. It
   holds no secret.
3. **linux** does the same with the release's Linux archive. A Linux program carries no
   signature, so this first checks what its maker signed beside it: Anthropic's list of
   checksums, with the key named in `runtime_updates.py`, or OpenAI's package of the
   same files, with Cosign. It tests with `main` only.
4. **approve** never runs the program. It asks npm for the checksums again, signs
   exactly what was tested and pushes `approved.json` to the runtime's branch.

A failed test, on either system, approves nothing for both. Everyone stays on the
version they have, and GitHub emails whoever last changed the schedule.

Of the Mac's programs only the Apple silicon ones are run, because Powermove ships
only for Apple silicon. The Intel ones get the checksum and signature checks alone.

The tests have no account. They don't cover a finished sign-in or a real model's
answers. A signed-in Codex also gets its model list from OpenAI, which can add a
model before Codex's own list has it.

## What the app does

`crates/agents/src/approved.rs`. When it checks who is signed in to Claude or
ChatGPT, the app reads that runtime's `approved.json` from GitHub, at most about
once a day. A new version downloads while the old one keeps working, then the model
menu is read again.

- Only the runtime's own signing key in the build is believed, and only a newer
  approval than the last one.
- An approval never goes below the version the build shipped with.
- The download must match the approved SHA-512. On the Mac its maker must also have
  signed the program and every helper beside it. On Linux that was checked before the
  approval was signed.
- On Linux an approval without a Linux archive changes nothing.
- A version that is itself wrong (its checksum, signature or reported version) is
  left alone for a week. After a local failure, such as a full disk, it is tried again.
- With Settings › General › Download Updates Automatically off, nothing newer comes.
  An approved version whose download hadn't finished doesn't come either. An app
  already on an approved version still checks whether it was taken back.
  Development, lane and profile launches never check.

## Taking a version back

Actions → Approve runtime updates → Run workflow. Choose the runtime, then:

- **Version**: approve that version now if it passes, older or newer.
- **Withdraw**: send every app back to the version it shipped with, without tests.

Going back pauses that runtime's weekday run, or it would approve the same version
again. It starts again when you approve a version newer than the last one by hand.
Apps follow within about a day. That check doesn't depend on the bad version working:
an app whose runtime can't say who is signed in still asks, and still goes back.

## Setup, once for each

Until this is done a runtime's updates are off: the app has no key, so it never asks.

```sh
python3 apps/native/packaging/runtime_updates.py claude setup
python3 apps/native/packaging/runtime_updates.py codex setup
```

This creates the runtime's environment (only `main` can use it), puts a new private
key in it, and writes the public key to its file. Commit that file. The private key is
never written to disk or shown. These are not the Sparkle key: each can approve its
own runtime and nothing else.

To replace a key, empty its file, delete the runtime's branch, run setup again and
release. Apps with the old key keep the version they have.
