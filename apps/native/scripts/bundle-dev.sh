#!/bin/bash
# Wraps a built powermove-native binary in a dev Powermove.app so AppKit reads
# the bundle's name and AccentColor (Powermove orange) the way a release does.
#   apps/native/scripts/bundle-dev.sh <binary> <out-dir>   → <out-dir>/Powermove.app
set -euo pipefail
binary=$1
out=$2
here=$(cd "$(dirname "$0")/../bundle" && pwd)
app="$out/Powermove.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$app/Contents/Helpers"
cp "$here/Info.plist" "$app/Contents/Info.plist"
# Not the released product: it runs only on a profile it is given and never
# on the product's own (main.rs `profile_refusal`). A bare start (macOS
# reopening it, an activation by bundle id) exits before opening anything.
/usr/libexec/PlistBuddy -c "Add :PMRequireProfile bool true" "$app/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Add :LSEnvironment dict" "$app/Contents/Info.plist" 2>/dev/null || true
/usr/libexec/PlistBuddy -c "Add :LSEnvironment:PM_NATIVE_REQUIRE_PROFILE string 1" "$app/Contents/Info.plist"
cp "$binary" "$app/Contents/MacOS/powermove-native"
# Match package.py's windowless MCP entry point and sibling tool layout.
ln -s ../MacOS/powermove-native "$app/Contents/Helpers/pm-mcp"
# Agent notifications play this as their own sound (S114).
cp "$here/little-victory-deep.wav" "$app/Contents/Resources/"
# The About window's notices, and the licence text of the icons it names.
cp "$here/Credits.rtf" "$app/Contents/Resources/"
cp "$here/icon.icns" "$here/document.icns" "$app/Contents/Resources/"
cp "$here/Distortion Waves License.txt" "$app/Contents/Resources/"
cp "$here/../crates/shell/icons/pierre/LICENSE" "$app/Contents/Resources/Pierre Icons License.txt"
cp "$here/../crates/shell/assets/avatars/LICENSE" "$app/Contents/Resources/Winkfold Avatars License.txt"
# The app starts these by path; without the shader compiler no effect draws.
for helper in pm-glsl-compiler pm-store-helper; do
  if [ -x "$(dirname "$binary")/$helper" ]; then
    cp "$(dirname "$binary")/$helper" "$app/Contents/MacOS/"
    ln -s "../MacOS/$helper" "$app/Contents/Helpers/$helper"
  else
    echo "warning: $helper is missing next to $binary; effects or Store extensions won't work." >&2
    case $helper in
      pm-glsl-compiler) echo "  build it: (cd engine && cargo +1.96.1 build --locked -p pm-glsl --bin pm-glsl-compiler) with the same CARGO_TARGET_DIR and profile" >&2 ;;
      pm-store-helper) echo "  build it: (cd apps/native && cargo +1.96.1 build --locked -p pm-runtime-v8 --features macos-sandbox --bin pm-store-helper)" >&2 ;;
    esac
  fi
done
# Speech to text (Captions, Transcription): the transcribe.cpp runtime folder
# (contract.json, libtranscribe and ggml). A release ships it in
# Resources/transcribe; a dev bundle copies it from PM_TRANSCRIBE_RUNTIME.
if [ -n "${PM_TRANSCRIBE_RUNTIME:-}" ] && [ -f "$PM_TRANSCRIBE_RUNTIME/contract.json" ]; then
  mkdir -p "$app/Contents/Resources/transcribe"
  cp -c "$PM_TRANSCRIBE_RUNTIME"/contract.json "$PM_TRANSCRIBE_RUNTIME"/*.dylib "$app/Contents/Resources/transcribe/" 2>/dev/null \
    || cp "$PM_TRANSCRIBE_RUNTIME"/contract.json "$PM_TRANSCRIBE_RUNTIME"/*.dylib "$app/Contents/Resources/transcribe/"
else
  echo "warning: PM_TRANSCRIBE_RUNTIME is unset; Generate Captions will say its runtime is missing." >&2
fi
# Agent runtimes download on demand on first sign-in (`pm-agents::account`).
# Set PM_BUNDLE_AGENT_RUNTIMES=1 to pre-bundle local `codex`/`claude` binaries
# into a dev app for offline testing.
if [ "${PM_BUNDLE_AGENT_RUNTIMES:-0}" = "1" ]; then
  for name in codex claude; do
    if exe=$(command -v "$name" 2>/dev/null); then
      mkdir -p "$app/Contents/Resources/$name/bin"
      cp -cL "$exe" "$app/Contents/Resources/$name/bin/$name" 2>/dev/null \
        || cp -L "$exe" "$app/Contents/Resources/$name/bin/$name"
    else
      echo "warning: no $name on PATH; set $(echo "$name" | tr a-z A-Z)_BINARY or sign in to download on demand." >&2
    fi
  done
fi
# Review launches can hand the app environment, which LaunchServices does not
# pass from the launcher: PM_DEV_BUNDLE_ENV="PM_NATIVE_APPEARANCE=light ..."
# becomes the bundle's LSEnvironment. Unset, the bundle has none.
for pair in ${PM_DEV_BUNDLE_ENV:-}; do
  /usr/libexec/PlistBuddy -c "Add :LSEnvironment dict" "$app/Contents/Info.plist" 2>/dev/null || true
  /usr/libexec/PlistBuddy -c "Add :LSEnvironment:${pair%%=*} string ${pair#*=}" "$app/Contents/Info.plist"
done
# A linked OIDN runtime is required at launch, including in export children.
# Bundle both device backends and refuse incompatible deployment targets.
if otool -L "$binary" | grep -Fq libOpenImageDenoise; then
  : "${OIDN_DIR:?Set OIDN_DIR to a Metal-enabled OIDN install with CPU fallback}"
  python3 "$(dirname "$0")/bundle-oidn.py" "$app" --oidn-dir "$OIDN_DIR"
fi
xcrun actool "$here/Assets.xcassets" "$here/Powermove.icon" --compile "$app/Contents/Resources" \
  --platform macosx --minimum-deployment-target 26.0 --accent-color AccentColor \
  --app-icon Powermove --output-partial-info-plist "$out/assets-info.plist" >/dev/null
echo "$app"
