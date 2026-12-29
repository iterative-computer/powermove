# Claude Code updates

New Claude models arrive with new versions of Claude Code. Powermove installs an
exact version, by its npm SHA-512, and never npm's `latest`. Each build ships with
one (`runtime-pins.json`). A newer one can take its place without an app release
once it has been tested and approved here.

## What happens each weekday

`.github/workflows/claude-runtime.yml` runs three jobs:

1. **candidate** takes the newest release that has been on npm for a day, checks
   both archives against npm's SHA-512 and Anthropic's code signature, and lists its
   models. It goes on when the models differ from the approved version's, or when
   that approval is two weeks old. Every approval is a large download for
   everyone, so most releases are skipped.
2. **test** runs the real Claude Code through Powermove's own code
   (`crates/agents/tests/claude_release.rs`) against a local stand-in for Anthropic's
   API: the sign-in page, then a whole turn in each access with a Powermove tool, the
   reply schema and the sandbox. It tests with `main` and with the latest released
   Powermove, if that has the test. It holds no secret.
3. **approve** never runs Claude Code. It asks npm for the checksums again, signs
   exactly what was tested and pushes `approved.json` to the `claude-runtime` branch.

A failed test approves nothing. Everyone stays on the version they have, and GitHub
emails whoever last changed the schedule.

Only the Apple silicon program is run, because Powermove ships only for Apple silicon.
The Intel one gets the checksum and signature checks alone.

The tests have no Claude account. They don't cover a finished sign-in or a real
model's answers.

## What the app does

`crates/agents/src/approved.rs`. When it checks who is signed in to Claude, the app
reads `approved.json` from GitHub, at most about once a day. A new version downloads
while the old one keeps working, then the model menu is read again.

- Only the signing key in the build is believed, and only a newer approval than the
  last one.
- An approval never goes below the version the build shipped with.
- The download must match the approved SHA-512 and carry Anthropic's signature.
- A version that is itself wrong (its checksum, signature or reported version) is
  left alone for a week. After a local failure, such as a full disk, it is tried again.
- With Settings › General › Download Updates Automatically off, nothing newer comes.
  An approved version whose download hadn't finished doesn't come either. An app
  already on an approved version still checks whether it was taken back.
  Development, lane and profile launches never check.

## Taking a version back

Actions → Approve Claude Code → Run workflow:

- **Version**: approve that version now if it passes, older or newer.
- **Withdraw**: send every app back to the version it shipped with, without tests.

Going back pauses the weekday run, or it would approve the same version again. It
starts again when you approve a version newer than the last one by hand. Apps follow
within about a day. That check doesn't depend on the bad version working: an app
whose Claude Code can't say who is signed in still asks, and still goes back.

## Setup, once

Until this is done the feature is off: the app has no key, so it never asks.

```sh
python3 apps/native/packaging/claude_runtime.py setup
```

This creates the `claude-runtime` environment (only `main` can use it), puts a new
private key in it as `CLAUDE_APPROVAL_PRIVATE_KEY`, and writes the public key to
`crates/agents/fixtures/claude-approval-key.txt`. Commit that file. The private key is
never written to disk or shown. This is not the Sparkle key: it can approve Claude
Code and nothing else.

To replace the key, empty that file, delete the `claude-runtime` branch, run setup
again and release. Apps with the old key keep the version they have.
