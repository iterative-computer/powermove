#!/bin/bash
# Builds, bundles, signs, archives and writes the feeds of a Powermove V2
# release. The release workflow and a local dry run use the same steps.
# Nothing here notarizes, tags, uploads or publishes (package.py notarize and
# the workflow's publish job do, after approval).
#
#   release.sh build                 dist binaries (thin-LTO, stripped, packed .dSYM; app with
#                                    telemetry and the real Aero core, Store helper, shader compiler)
#                                    in $CARGO_TARGET_DIR/${PM_RELEASE_PROFILE:-dist}
#   release.sh app <new-folder>      <folder>/Powermove.app with Sparkle, signed; on a Developer ID
#                                    signature it must pass V1's Squirrel.Mac requirement
#   release.sh archive <app> <new-folder>   Powermove-<v>-mac-arm64.zip (both updaters) and .dmg
#   release.sh feeds <zip> <new-folder>     latest-mac.yml, beta-mac.yml (V1) and appcast.xml (V2)
#   release.sh linux <Powermove.tar.xz> <new-folder>   the Linux package (linux/package.py --release) as
#                                    Powermove-<v>-linux-x86_64.tar.xz, and its feed appcast-linux.xml
#
# Inputs (environment):
#   PM_RELEASE_VERSION   x.y.z, newer than every V1 release (1.3.2 is the last)
#   PM_RELEASE_CHANNEL   cutover (default, com.zellzoi.powermove), preview (Powermove Preview,
#                        com.powermove.native.preview, no Sparkle), staging (Powermove Staging, made by
#                        scripts/staging alone: it needs PM_STAGING_ORIGIN, PM_STAGING_UPDATE_KEY and
#                        PM_RELEASE_CHANGES) or dev (local proofs only)
#   PM_RELEASE_BUILD     CFBundleVersion, for a channel that numbers its builds (default: the version)
#   PM_CODESIGN_IDENTITY Developer ID Application identity; or PM_RELEASE_ADHOC=1 (dev bundles only)
#   SPARKLE_DIR          verified, unpacked Sparkle archive (release-inputs.sh)
#   PM_SPARKLE_FEED      appcast URL baked into Info.plist (default: the GitHub latest release)
#   PM_SPARKLE_PUBLIC_KEY   SUPublicEDKey (base64 Ed25519 public key)
#   PM_SPARKLE_KEY_FILE  feeds and linux only: the EdDSA private key file (never in the repo); or
#                        PM_RELEASE_EPHEMERAL_KEY=1 (dry runs): a throwaway key signs feeds that
#                        are never published, since the real key lives only in the release environment
#   PM_FFMPEG_DIR PM_TRANSCRIBE_RUNTIME OIDN_DIR   bundled media, speech and Metal OIDN runtimes
#   PM_CODEX_VENDOR PM_CLAUDE_RUNTIME     optional: agent runtimes download on demand on first sign-in
#   PM_RELEASE_REPO (default iterative-computer/powermove), PM_RELEASE_NOTES (Markdown file)
#   PM_CARGO             the cargo command (default cargo; a shared Mac passes its slot wrapper)
#   Local proofs only: PM_RELEASE_BUNDLE_ID (a dev bundle's own com.powermove.native.dev.<name>)
#   and PM_RELEASE_PROFILE=debug (bundle debug binaries; the lane fakes need debug assertions)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
native=$(dirname "$here")
package() { python3 "$here/package.py" "$@"; }
need() { for name; do [ -n "${!name:-}" ] || { echo "release: set $name" >&2; exit 1; }; done; }
version() {
  need PM_RELEASE_VERSION
  [[ $PM_RELEASE_VERSION =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "release: version must be x.y.z" >&2; exit 1; }
  # V1's updater only moves forward: V2 must be newer than every V1 release.
  python3 -c 'import sys; v=tuple(map(int,sys.argv[1].split("."))); sys.exit(v <= (1,3,2))' "$PM_RELEASE_VERSION" \
    || { echo "release: $PM_RELEASE_VERSION is not newer than V1 1.3.2" >&2; exit 1; }
}
# The key that signs the feeds of an app that trusts `baked`; needs $scratch.
feed_key() {
  local baked=$1 openssl
  if [ "${PM_RELEASE_EPHEMERAL_KEY:-}" = 1 ]; then
    openssl=$(python3 -c "import importlib.util as u,sys; s=u.spec_from_file_location('p',sys.argv[1]); m=u.module_from_spec(s); s.loader.exec_module(m); print(m.openssl())" "$here/package.py")
    "$openssl" genpkey -algorithm ed25519 -outform DER -out "$scratch/key.der"
    (umask 077; tail -c 32 "$scratch/key.der" | base64 > "$scratch/key")
    PM_SPARKLE_KEY_FILE="$scratch/key"
    PM_SPARKLE_PUBLIC_KEY=$("$openssl" pkey -inform DER -in "$scratch/key.der" -pubout -outform DER | tail -c 32 | base64)
    echo "release: dry run, feeds signed with a throwaway key (the app trusts $baked)" >&2
  else
    need PM_SPARKLE_PUBLIC_KEY PM_SPARKLE_KEY_FILE
    # The key that signs must be the key the app trusts.
    [ "$baked" = "$PM_SPARKLE_PUBLIC_KEY" ] || { echo "release: the app embeds another Sparkle key" >&2; exit 1; }
  fi
}
repo=${PM_RELEASE_REPO:-iterative-computer/powermove}
feed=${PM_SPARKLE_FEED:-https://github.com/$repo/releases/latest/download/appcast.xml}
channel=${PM_RELEASE_CHANNEL:-cutover}
features=telemetry
if [ "$channel" = staging ]; then
  # Compiled in: this app reaches its own cloud and no other, and reports to nobody.
  need PM_STAGING_ORIGIN PM_STAGING_UPDATE_KEY
  export PM_STAGING_ORIGIN PM_STAGING_UPDATE_KEY
  feed=$PM_STAGING_ORIGIN/v1/updates/appcast.xml
  features=staging
fi

case ${1:?command} in
build)
  need CARGO_TARGET_DIR
  cd "$native"
  export PM_BUILD_COMMIT=${PM_BUILD_COMMIT:-$(git rev-parse --short=10 HEAD)}
  profile=${PM_RELEASE_PROFILE:-dist}
  cargo_profile=$profile
  [ "$profile" = debug ] && cargo_profile=dev
  export CARGO_PROFILE_RELEASE_DEBUG=line-tables-only
  # kache (RUSTC_WRAPPER) caching an executable leaves its packed .dSYM with no
  # DWARF (2.0.9's crash report could not symbolicate): libraries stay cached.
  export KACHE_CACHE_EXECUTABLES=0
  # require-core: the build fails rather than ship a stub Aero core.
  # studio-oidn: bundles Metal + CPU OpenImageDenoise via OIDN_DIR.
  need OIDN_DIR
  read -r -a cargo <<< "${PM_CARGO:-cargo}"
  "${cargo[@]}" +1.96.1 build --timings --locked --profile "$cargo_profile" -p pm-native-app --features "$features,pm-agents/require-core,pm-engine-service/studio-oidn"
  "${cargo[@]}" +1.96.1 build --timings --locked --profile "$cargo_profile" -p pm-runtime-v8 --features macos-sandbox --bin pm-store-helper
  "${cargo[@]}" +1.96.1 build --timings --locked --profile "$cargo_profile" -p pm-glsl --bin pm-glsl-compiler
  ;;
app)
  version
  need CARGO_TARGET_DIR PM_FFMPEG_DIR PM_TRANSCRIBE_RUNTIME
  release=${CARGO_TARGET_DIR}/${PM_RELEASE_PROFILE:-dist}
  out=${2:?new folder}
  [ -e "$out" ] && { echo "release: $out exists" >&2; exit 1; }
  mkdir -p "$out"
  app="$out/Powermove.app"
  # Powermove Preview (PM_RELEASE_CHANNEL=preview) is installed by hand: no Sparkle.
  sparkle=()
  [ "$channel" = staging ] && { need PM_RELEASE_BUILD PM_RELEASE_CHANGES; app="$out/Powermove Staging.app"; }
  if [ "$channel" = preview ]; then
    app="$out/Powermove Preview.app"
  else
    need SPARKLE_DIR PM_SPARKLE_PUBLIC_KEY
    sparkle=(--sparkle-framework "$SPARKLE_DIR/Sparkle.framework" --sparkle-feed "$feed" --sparkle-key "$PM_SPARKLE_PUBLIC_KEY")
  fi
  if [ -f "$release/powermove-native" ] && otool -L "$release/powermove-native" | grep -Fq libOpenImageDenoise; then
    need OIDN_DIR
  fi
  package bundle --executable "$release/powermove-native" --destination "$app" \
    --channel "$channel" --version "$PM_RELEASE_VERSION" --build "${PM_RELEASE_BUILD:-$PM_RELEASE_VERSION}" \
    ${PM_RELEASE_CHANGES:+--changes "$PM_RELEASE_CHANGES"} \
    ${sparkle[@]+"${sparkle[@]}"} \
    --transcribe-runtime "$PM_TRANSCRIBE_RUNTIME" \
    ${OIDN_DIR:+--oidn-dir "$OIDN_DIR"} \
    ${PM_CLAUDE_RUNTIME:+--claude-runtime "$PM_CLAUDE_RUNTIME"} \
    ${PM_CODEX_VENDOR:+--codex-vendor "$PM_CODEX_VENDOR"} \
    ${PM_RELEASE_BUNDLE_ID:+--bundle-id "$PM_RELEASE_BUNDLE_ID"}
  if [ "${PM_RELEASE_ADHOC:-}" = 1 ]; then
    [ "$channel" = dev ] || { echo "release: ad-hoc signing is for dev bundles only" >&2; exit 1; }
    package sign --adhoc "$app"
  else
    need PM_CODESIGN_IDENTITY
    package sign "$app"
    # The exact check Squirrel.Mac makes before it swaps V1 for this app.
    [ "$channel" = cutover ] && package continuity "$app"
  fi
  # A shipped bundle holds nothing of staging's, and staging's nothing of theirs.
  [ "$channel" = dev ] || package environment "$app"
  package verify-helpers "$app"
  package symbols --executable "$release/powermove-native" --destination "$out/symbols" \
    --version "$PM_RELEASE_VERSION" --build "$PM_RELEASE_VERSION" \
    $([ "${PM_RELEASE_PROFILE:-dist}" = debug ] && echo --no-line-tables)
  echo "$app"
  ;;
archive)
  version
  app=${2:?app}; out=${3:?new folder}
  [ -e "$out" ] && { echo "release: $out exists" >&2; exit 1; }
  mkdir -p "$out"
  package transition-zip "$app" "$out/Powermove-$PM_RELEASE_VERSION-mac-arm64.zip"
  package dmg "$app" "$out/Powermove-$PM_RELEASE_VERSION-mac-arm64.dmg"
  ;;
feeds)
  version
  need SPARKLE_DIR
  zip=${2:?zip}; out=${3:?new folder}
  scratch=$(mktemp -d)
  trap 'rm -rf "$scratch"' EXIT
  unzip -p "$zip" Powermove.app/Contents/Info.plist > "$scratch/Info.plist"
  baked=$(/usr/libexec/PlistBuddy -c "Print :SUPublicEDKey" "$scratch/Info.plist")
  feed_key "$baked"
  notes=()
  [ -n "${PM_RELEASE_NOTES:-}" ] && notes=(--notes "$PM_RELEASE_NOTES")
  [ -n "${PM_RELEASE_DOWNLOAD_BASE:-}" ] && notes+=(--download-base "$PM_RELEASE_DOWNLOAD_BASE")
  package feeds --zip "$zip" --destination "$out" --version "$PM_RELEASE_VERSION" \
    --build "$PM_RELEASE_VERSION" --tag "v$PM_RELEASE_VERSION" --repo "$repo" \
    --sign-update "$SPARKLE_DIR/bin/sign_update" --ed-key-file "$PM_SPARKLE_KEY_FILE" \
    --public-key "$PM_SPARKLE_PUBLIC_KEY" ${notes[@]+"${notes[@]}"}
  ;;
linux)
  version
  need SPARKLE_DIR
  archive=${2:?archive}; out=${3:?new folder}
  scratch=$(mktemp -d)
  trap 'rm -rf "$scratch"' EXIT
  baked=$(tar -xJOf "$archive" Powermove/share/powermove/info.json \
    | python3 -c 'import json, sys; print(json.load(sys.stdin)["SUPublicEDKey"])')
  feed_key "$baked"
  package linux-feed --archive "$archive" --destination "$out" --version "$PM_RELEASE_VERSION" \
    --tag "v$PM_RELEASE_VERSION" --repo "$repo" \
    --sign-update "$SPARKLE_DIR/bin/sign_update" --ed-key-file "$PM_SPARKLE_KEY_FILE" \
    --public-key "$PM_SPARKLE_PUBLIC_KEY" ${PM_RELEASE_NOTES:+--notes "$PM_RELEASE_NOTES"} \
    ${PM_RELEASE_DOWNLOAD_BASE:+--download-base "$PM_RELEASE_DOWNLOAD_BASE"}
  ;;
*) echo "release: unknown command $1" >&2; exit 1 ;;
esac
