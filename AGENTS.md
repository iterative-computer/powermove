# Public repository safety

This repository is public. Never commit credentials, authentication/session
cookies or tokens, private keys, production database URLs, user data dumps,
private deployment reports, screenshots, or local operational notes.
Keep sensitive configuration outside Git; use Worker/GitHub secrets as appropriate.
Public API origins and public client/site keys are not authentication secrets.

Before every commit, inspect the staged file list and diff and run
`gitleaks git --pre-commit --staged --redact --ignore-gitleaks-allow`.
Set up the local hook with `git config core.hooksPath .githooks`.
Do not disable the hook or weaken secret scanning to make a check pass.
Historical `.gitleaksignore` entries are reviewed synthetic fixtures and
code false positives, scoped to exact commit fingerprints—not whole files.
If a real secret is exposed, stop propagating it and revoke/rotate it;
deleting the current file does not remove it from history.

Do not create a release tag, publish an app update, or dispatch the release
workflow without explicit user authorization. The secret-scan workflow is
security validation only and does not build or publish software.

## Building on a shared Mac

Several agents and worktrees often build on one Mac, and its memory and disk run
out before its processor does.

- Start heavy Cargo and Xcode builds with `tools/heavy-build <command>`. It runs
  one at a time across worktrees, waits out memory pressure, and refuses to
  start on a nearly full disk.
- Hold it for compiling only: build tests with `--no-run` through it, then run
  them without it, so a long test run doesn't block everyone else's build. Run
  GPU and timing tests one at a time.
- Check with the narrowest command: `cargo check -p <crate>` while editing, then
  `cargo test -p <crate> --test <file>`. Build the app once, at the end.
- Save long output to a file and search that, rather than running a build again
  to see a different part of it.
- Use the worktree's own `target`. A new `CARGO_TARGET_DIR` compiles everything
  again and takes gigabytes.

## AI terminology

Aerolite is the Powermove subscription tier that includes access to ChatGPT
and Anthropic models. Neither Aero nor Aerolite is an agent or model name.
Use **Powermove** for the account option and the selected model's name for
the model. Claude Code and Codex use the user's own accounts.

Keep `aero` identifiers for the in-process runtime, API routes, saved threads
and billing records. Never turn those identifiers into an assistant identity
in prompts, UI, documentation or examples.

## UI Geometry: Concentric Corner Radii

Keep corners concentric on closely nested surfaces using
`Outer R = Inner R + Padding`. Use `Radii::nested` or the corresponding
`pm-design` tokens so the inner radius follows
`Inner R = max(Outer R - Padding, min_radius)`.
