#!/bin/bash
# Fetches the pinned public inputs a release bundles into a new folder and prints
# them as NAME=value lines (append to $GITHUB_ENV in CI, or `export` locally):
#   SPARKLE_DIR             Sparkle 2.10.1 (sparkle-pin.json), digest-checked, unpacked
#   PM_TRANSCRIBE_RUNTIME   transcribe.cpp contract.json + dylibs (release-inputs.json)
#   OIDN_DIR                Intel OpenImageDenoise 2.5.1 Metal+CPU+TBB (release-inputs.json)
#   Optional (only when PM_BUNDLE_AGENT_RUNTIMES=1; normally downloaded on demand):
#   PM_CODEX_VENDOR         Codex native vendor tree (runtime-pins.json)
#   PM_CLAUDE_RUNTIME       Claude Code native binary (runtime-pins.json)
# Downloads only public archives; never signs, installs or runs what it fetches.
#   apps/native/packaging/release-inputs.sh <new-folder> [sparkle|oidn]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
native=$(dirname "$here")
out=${1:?new folder}
[ -e "$out" ] && { echo "release-inputs: $out exists; choose a new folder" >&2; exit 1; }
mkdir -p "$out"
out=$(cd "$out" && pwd)

# npm <name> <spec> <sri>: pack the exact version, check its SHA-512, unpack.
npm_input() {
  local spec=$2 sri=$3 dir="$out/$1"
  mkdir -p "$dir"
  local tarball
  tarball=$(cd "$dir" && npm pack --silent --ignore-scripts "$spec" | tail -1)
  local actual
  actual="sha512-$(openssl dgst -sha512 -binary "$dir/$tarball" | base64)"
  [ "$actual" = "$sri" ] || { echo "release-inputs: $spec does not match its pinned digest" >&2; exit 1; }
  tar -xzf "$dir/$tarball" -C "$dir"
}
pin() { python3 -c 'import json,sys; d=json.load(open(sys.argv[1]))
for k in sys.argv[2].split("."): d=d[k] if isinstance(d,dict) else next(p for p in d if p["package"]==k)
print(d)' "$@"; }

sparkle() {
  # Sparkle: the reviewed upstream archive, digest first, then unpacked privately.
  curl -fsSL --proto =https -o "$out/Sparkle.tar.xz" "$(pin "$here/sparkle-pin.json" archiveURL)"
  python3 "$here/package.py" verify-sparkle-archive "$out/Sparkle.tar.xz"
  mkdir "$out/sparkle"
  tar -xJf "$out/Sparkle.tar.xz" -C "$out/sparkle"
  echo "SPARKLE_DIR=$out/sparkle"
}
oidn() {
  local inputs="$here/release-inputs.json"
  local url expected actual root
  url=$(pin "$inputs" oidn.archiveURL)
  expected=$(pin "$inputs" oidn.sha256)
  curl -fsSL --proto =https -o "$out/oidn.tar.gz" "$url"
  actual=$(shasum -a 256 "$out/oidn.tar.gz" | awk '{print $1}')
  [ "$actual" = "$expected" ] || { echo "release-inputs: OIDN archive does not match its pinned sha256" >&2; exit 1; }
  mkdir -p "$out/oidn"
  tar -xzf "$out/oidn.tar.gz" -C "$out/oidn"
  root=$(find "$out/oidn" -mindepth 1 -maxdepth 1 -type d -name 'oidn-*' | head -1)
  [ -n "$root" ] && [ -f "$root/lib/libOpenImageDenoise.dylib" ] || { echo "release-inputs: OIDN archive missing libOpenImageDenoise.dylib" >&2; exit 1; }
  echo "OIDN_DIR=$root"
}
if [ "${2:-}" = sparkle ]; then sparkle; exit 0; fi
if [ "${2:-}" = oidn ]; then oidn; exit 0; fi

inputs="$here/release-inputs.json"
npm_input transcribe "$(pin "$inputs" transcribe.spec)" "$(pin "$inputs" transcribe.integrity)"
contract=$(find "$out/transcribe/package" -name contract.json -print -quit)
[ -n "$contract" ] || { echo "release-inputs: transcribe runtime has no contract.json" >&2; exit 1; }

sparkle
oidn
echo "PM_TRANSCRIBE_RUNTIME=$(dirname "$contract")"

# Agent runtimes download on demand on first sign-in (`pm-agents::account`).
# Set PM_BUNDLE_AGENT_RUNTIMES=1 only for offline/custom bundles that explicitly
# want the ~590 MB Codex + Claude runtimes embedded inside Powermove.app.
if [ "${PM_BUNDLE_AGENT_RUNTIMES:-0}" = "1" ]; then
  pins="$native/crates/agents/fixtures/runtime-pins.json"
  codex=$(pin "$pins" codex)
  claude=$(pin "$pins" claude)
  npm_input codex "@openai/codex@$codex-darwin-arm64" "$(pin "$pins" pins.@openai/codex-darwin-arm64.integrity)"
  npm_input claude "@anthropic-ai/claude-code-darwin-arm64@$claude" \
    "$(pin "$pins" pins.@anthropic-ai/claude-code-darwin-arm64.integrity)"
  echo "PM_CODEX_VENDOR=$out/codex/package/vendor/aarch64-apple-darwin"
  echo "PM_CLAUDE_RUNTIME=$out/claude/package/claude"
fi
