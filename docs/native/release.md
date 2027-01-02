# Releasing Powermove V2

**Prebuild Powermove V2** runs on pushes to `main`. It compiles unsigned binaries
on a GitHub-hosted Mac with read-only repository access. It has its own queue.
It takes a Mac only after `main` has had no push for an hour, because GitHub has few.
A newer push cancels the previous prebuild, waiting or compiling, and leaves
production releases alone. A release started before then compiles for itself.

**Release Powermove V2** runs only by hand. It uses the same compiler steps as
the prebuild. The app gets its version when it is bundled and signed. Only a
manual publication creates a tag, updates the feeds and marks a release Latest.

A release is one GitHub release `v<version>` marked **Latest**, with these assets:

| Asset | Read by |
| --- | --- |
| `Powermove-<v>-mac-arm64.dmg` | people downloading V2 |
| `Powermove-<v>-mac-arm64.zip` | both updaters (one signed, notarized, stapled app) |
| `latest-mac.yml`, `beta-mac.yml` | V1's electron-updater 6.8.3 (stable and beta V1 users) |
| `Powermove-<v>-linux-x86_64.tar.xz`, `appcast-linux.xml` | the Linux app, once it is given out ([Linux](#linux)) |
| `appcast.xml` | V2's Sparkle 2.10.1, at `https://github.com/iterative-computer/powermove/releases/latest/download/appcast.xml` |

The appcast lives on the GitHub release because the same publish step that ships the ZIP
ships the feed, with no second host to deploy or keep in step. Its download links point at
the tagged release, so they never change.

**V1 → V2.** V1 checks 30 seconds after launch and every 4 hours, downloads the ZIP in the
background (SHA-512 checked) and Squirrel.Mac swaps the app in place when the person quits.
Squirrel only accepts a bundle with the same identifier (`com.zellzoi.powermove`) that
satisfies V1's designated requirement (Developer ID, Team `8JTS5XWJJN`;
`packaging/v1-designated-requirement.txt`, read from the signed V1 1.3.2). The workflow runs
that exact check (`package.py continuity`) before and after notarization. V1 users on
macOS 13 are not offered V2 (`minimumSystemVersion: 23.0.0`, the Darwin version of macOS 14).
On its first launch V2 finds `~/Library/Application Support/Powermove` and no library of its
own, so it runs the migration (Bring It In) into its own profile before the editor opens.

**V2 → V2.** Sparkle checks once a day, shows its update window with the notes, verifies the
EdDSA signature of the appcast and of the archive against `SUPublicEDKey` in Info.plist, and
replaces the app through the app's normal quit (unsaved projects still ask). Development,
lane and profile launches never use the public feed (`crates/app/src/updates.rs`
`feed_allowed`, and `package.py feed_url` for dev bundles).

## One-time setup

1. **Sparkle keys** (on the owner's Mac, once). Download Sparkle 2.10.1, check it, generate:

   ```sh
   curl -LO https://github.com/sparkle-project/Sparkle/releases/download/2.10.1/Sparkle-2.10.1.tar.xz
   shasum -a 256 Sparkle-2.10.1.tar.xz   # 1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27
   mkdir Sparkle && tar -xJf Sparkle-2.10.1.tar.xz -C Sparkle
   ./Sparkle/bin/generate_keys --account powermove-v2             # prints the public key
   ./Sparkle/bin/generate_keys --account powermove-v2 -x sparkle-private.txt
   ```

   `generate_keys` keeps the private key in your login Keychain. Put the public key in the
   repository **variable** `SPARKLE_ED_PUBLIC_KEY`, the contents of `sparkle-private.txt` in
   the `release` environment **secret** `SPARKLE_ED_PRIVATE_KEY`, keep one offline backup,
   then delete the file. Without this key no V2 can ever update itself again.
2. **Environment** `release` (Settings › Environments): required reviewer: the owner;
   deployment branches: the release branch only. Environment secrets:
   `APPLE_API_KEY_P8`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID` (the App Store Connect key
   V1 uses) and `SPARKLE_ED_PRIVATE_KEY`.
3. **Repository secrets** (V1's, reused as they are): `APPLE_CERTIFICATE_P12` (base64 of the
   Developer ID Application .p12) and `APPLE_CERTIFICATE_PASSWORD`. For crash symbols, set
   `POSTHOG_CLI_API_KEY`, a PostHog personal API key that may write error tracking
   symbols (see [Crash symbols](#crash-symbols)).
4. Actions enabled for the repository.

## Cutting a release

Open Actions → Release Powermove V2 → Run workflow. Choose the release branch
and a version newer than the latest public version. The default is a dry run.

| Goal | Dry run | Prepare only | Build run ID |
| --- | --- | --- | --- |
| Check the build and feeds | On | Off | Empty |
| Prepare a signed, notarized version for later | Off | On | Empty or a successful dry run ID |
| Publish a prepared version | Off | Off | Successful preparation run ID |
| Build and publish now | Off | Off | Empty or a successful dry run ID |

A dry run checks signing, the V1 update requirements and both feeds with a
throwaway feed key. It keeps the signed app, symbols and a test DMG. The DMG
has not gone through Apple notarization.

To minimize the wait at publication, prepare once the version and commit are
fixed. Approve the release environment if prompted. This step notarizes and
staples the app and DMG. It saves the final ZIP and DMG together for seven days
as `prepared-<version>`. This is a public repository, so treat workflow artifacts
as public. Test the prepared DMG on a spare account and check Powermove →
Check for Updates… before publishing.

To publish, enter the number at the end of the preparation run URL as the build
run ID. Use the same branch, commit and version. Supply the final notes now.
The workflow checks both tickets, the app signature and update settings, signs
and tests both feeds, then uploads all five assets to a draft before publishing.
If you use a dry run ID instead, the workflow also notarizes the app and DMG.
A changed commit needs a new build. A signed app is retained for 14 days.

### What the workflow reuses

- With an empty build run ID, the workflow looks for a successful push prebuild
  of the exact `main` commit. The unsigned app binaries, matching crash symbols
  and FFmpeg build stay together for three days. Missing or expired prebuilds
  trigger a normal compile. An explicit run ID must match the workflow,
  repository, branch, commit and version. Downloads from another run must
  match GitHub's recorded SHA-256 before extraction.
- The shared compile action reuses V8, Zig, FFmpeg, native media libraries,
  Bun packages and Rust compiler outputs. FFmpeg verification runs on restore.
  Rust compilation keeps the distribution profile and packed crash symbols.
  Look at the cache steps and sccache statistics to distinguish a warm build
  from a full compile. Signing credentials stay out of these caches.

## Linux

The Linux app updates itself from `appcast-linux.xml` on the release that is
**Latest**, signed with the same key as the Mac's feed. **No release makes a Linux
app today.** The workflow has no job yet that builds the package on a Linux runner,
runs the two steps below and adds both files to the draft. By hand, on Linux, make
the package
([packaging/linux/README.md](../../apps/native/packaging/linux/README.md)) with

```sh
python3 apps/native/packaging/linux/package.py --release --version "$PM_RELEASE_VERSION" \
  --feed https://github.com/iterative-computer/powermove/releases/latest/download/appcast-linux.xml \
  --key "$PM_SPARKLE_PUBLIC_KEY" <app> <compiler> <helper> out
```

and where the release's feeds are signed, with the same variables as for them,

```sh
apps/native/packaging/release.sh linux out/Powermove.tar.xz "$RUNNER_TEMP/linux"
python3 apps/native/packaging/release_artifacts.py verify-linux
```

The first checks that the package holds the version and the key, and leaves the
archive under its released name with its feed beside it. The second checks the
identifier and the feed's address too. Both files go on the draft with the others.
`PM_RELEASE_EPHEMERAL_KEY=1` signs with a throwaway key, for a dry run.

## Crash symbols

The build job saves `powermove-native.dSYM` as the `symbols-<version>` artifact for
90 days. After preparation or direct publication, **Upload crash symbols to PostHog**
sends it to the Powermove project using `POSTHOG_CLI_API_KEY`. Reusing a signed
dry run takes symbols from that run. Publishing an already prepared archive skips
the duplicate upload. A missing key or failed upload leaves the release intact.

To retry, set `POSTHOG_CLI_API_KEY` in the environment and use the artifact from
the exact build. For example, set `RUN_ID` and `VERSION` to the build run ID and
version number, then run the following from the repository root.

```sh
gh run download "$RUN_ID" -n "symbols-$VERSION" -D symbols
dwarfdump --uuid symbols/powermove-native.dSYM
npm exec --package=@posthog/cli@0.20.2 -- python3 apps/native/packaging/package.py upload-symbols \
  --directory symbols --version "$VERSION"
```

The UUID must match the event's `debug_id`. A rebuild of the same version may
have a different UUID. PostHog uses these symbols for native `$exception` frames.
For `hang` events the app resolves function names locally. To look up a fallback
offset such as `powermove+0x1a40`, use the matching arm64 dSYM.

```sh
offset=0x1a40
atos -arch arm64 -o symbols/powermove-native.dSYM/Contents/Resources/DWARF/powermove-native \
  -l 0x100000000 "$(printf '0x%x' $((0x100000000 + offset)))"
```

## Cautions

- A later V1 1.x release must not be marked Latest: it would take over both feeds.
- V1's `release.yml` (on `main`) builds Electron for any pushed `v*` tag. This workflow tags
  through the GitHub API, which starts no workflow; never push a V2 tag by hand while `main`
  carries `release.yml`, and retire it when V2 lands on `main`.
- The feeds are read from the release that is Latest. One without a new Linux
  package must carry the `appcast-linux.xml` of the release before it, or the Linux
  app finds no feed. Its links name the tagged release, so the file stays true.
- Versions only go up: both updaters ignore an older or equal version.

## Local dry run

Ad-hoc signing on a dev bundle with a loopback feed, a throwaway key in a temporary folder:

```sh
source engine/env.sh
eval "$(apps/native/packaging/release-inputs.sh /private/tmp/pm-release/inputs | sed 's/^/export /')"
apps/native/packaging/release.sh build
export PM_RELEASE_VERSION=2.0.0 PM_RELEASE_CHANNEL=dev PM_RELEASE_ADHOC=1 \
  PM_SPARKLE_FEED=http://127.0.0.1:8765/appcast.xml PM_SPARKLE_PUBLIC_KEY=<throwaway public key>
apps/native/packaging/release.sh app /private/tmp/pm-release/app.noindex
apps/native/packaging/release.sh archive /private/tmp/pm-release/app.noindex/Powermove.app /private/tmp/pm-release/out
PM_RELEASE_EPHEMERAL_KEY=1 apps/native/packaging/release.sh feeds /private/tmp/pm-release/out/Powermove-2.0.0-mac-arm64.zip /private/tmp/pm-release/out/feeds
python3 -m unittest discover -s apps/native/packaging/tests -p 'test_*.py'
```

## What is proven, and what is not yet

Proven locally (2026-11-27, ad-hoc, loopback, throwaway key): the release binary bundles,
signs, archives and gets feeds; electron-updater 6.8.3's GitHub provider offers the ZIP to
stable and beta V1 on macOS 14+, skips macOS 13, and its SHA-512 check rejects a tampered ZIP;
V1 1.3.2's own app satisfies the recorded requirement; Sparkle updated a V2 build 2.0.0 to
2.0.1 in place on a normal quit and refused an edited (unsigned) appcast.

Not proven here: the Squirrel.Mac swap from a running V1 (a production-id bundle on the owner's
Mac would register `powermove://` and `.pmv` with LaunchServices), Developer ID signing,
notarization and the hardened runtime (the first dry run and step 2 above prove those), and
the first V2 launch migrating a real V1 profile after the swap (the code path is
`first_run::Plan::resolve` → `pm_first_launch::detect` → `Launch::Migrate`). V1 builds older
than electron-updater 6.8.3 may not honour `minimumSystemVersion`. Keychain items V1 created
are readable by V2 only if their access control trusts V1's requirement, which V2 satisfies;
not checked (Keychain rule). What's New has no release-notes source in shipped builds.
