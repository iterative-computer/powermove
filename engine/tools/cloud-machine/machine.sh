#!/usr/bin/env bash
# Makes the folder of a machine that renders in the cloud (docs/engine/walls.md)
# from a build of this source, in the image of engine/tools/linux.
#
#   machine.sh base   <folder>             the walls and the fetcher: one for all
#                                          versions, always the newest
#   machine.sh engine <folder> <version>   the renderer of one version of the app
#   machine.sh card   <folder>             what the card's driver is made of; on
#                                          the machine, before its first job
#
# The folder is /opt/powermove there. The machine starts `pm-machine` in it as
# root, with POWERMOVE_TICKET and POWERMOVE_ORIGIN, and has `cryptsetup` and
# `mkfs.ext4`. PM_LIBS is where tools/linux/libs.sh built its libraries.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WHAT="${1:?base, engine or card}" OUT="${2:?the folder}"
PROFILE="${PM_PROFILE:-release}"
BUILT="${CARGO_TARGET_DIR:-$HERE/../../target}"

# with_libraries <folder> <file>...: every library the files are linked with.
with_libraries() {
  local to="$1" file
  shift
  mkdir -p "$to"
  # One at a time: of several, ldd says each one's own name too.
  for file; do ldd "$file" | grep -o '/[^ ]*\.so[^ ]*' || true; done | sort -u | while read -r file; do
    cp -Ln "$file" "$to/$(basename "$file")"
  done
}

case "$WHAT" in
base)
  # Static, so that they need nothing of the machine they are on.
  target="$(uname -m)-unknown-linux-musl"
  (cd "$HERE/../.." && cargo build --locked --profile "$PROFILE" --target "$target" -p pm-box -p pm-fetch --bins)
  install -D -t "$OUT" "$BUILT/$target/$PROFILE/pm-machine" "$BUILT/$target/$PROFILE/pm-fetch"
  install -D -t "$OUT/try" "$BUILT/$target/$PROFILE/pm-try-out"
  ;;
engine)
  VERSION="${3:?the version of the app}"
  LIBS="${PM_LIBS:?where the libraries are}"
  export PM_ENGINE_BUILD="$VERSION"
  FEATURES=(--features pm-frames/oidn)
  if [[ -n "${PM_LOSSLESS:-}" ]]; then
    # Encodes without a card, and draws what a build of the source packed. No
    # server asks for this version.
    [[ "$VERSION" == trial ]] || { echo "a build for tests is called trial" >&2; exit 1; }
    unset PM_ENGINE_BUILD
    FEATURES+=(--features pm-frames/lossless)
  fi
  "$HERE/../linux/libs.sh" "$LIBS" "$LIBS.work"
  export PM_FFMPEG_DIR="$LIBS/ffmpeg" PM_MEDIA_NATIVE_DIR="$LIBS/media" OIDN_DIR="$LIBS/oidn" \
    LD_LIBRARY_PATH="$LIBS/ffmpeg/lib:$LIBS/oidn/lib"
  (cd "$HERE/../.." && cargo build --locked --profile "$PROFILE" -p pm-frames -p pm-glsl --bins "${FEATURES[@]}")
  engine="$OUT/engines/$VERSION"
  for name in pm-movie pm-open pm-glsl-compiler; do
    install -D -t "$engine/bin" "$BUILT/$PROFILE/$name"
  done
  with_libraries "$engine/lib" "$engine"/bin/*
  # The denoiser of 3D opens its part for the card, or for the processor, by
  # name. Its licence and notices go where it goes.
  cp -L "$LIBS"/oidn/lib/libOpenImageDenoise_device_*.so.* "$engine/lib/"
  with_libraries "$engine/lib" "$engine"/lib/libOpenImageDenoise_device_*
  mkdir -p "$engine/notices"
  cp -R "$LIBS/oidn/share/doc/oidn" "$engine/notices/"
  # Opened by name when a card is asked for, and what its driver is linked with.
  for name in libvulkan.so.1 libdl.so.2 libpthread.so.0 librt.so.1; do
    cp -L "$(ldconfig -p | awk -v name="$name" '$1 == name { print $NF; exit }')" "$engine/lib/"
  done
  ;;
card)
  # Vulkan's own note of where the driver is, one card's: NVIDIA's before
  # anything that came with the system. One of the two folders may be missing.
  notes="$(ls ${VK_DRIVER_FILES:-/etc/vulkan/icd.d/*.json /usr/share/vulkan/icd.d/*.json} 2>/dev/null || true)"
  note="$({ grep -i nvidia <<<"$notes" || echo "$notes"; } | head -1)"
  [[ -n "$note" ]] || { echo "Vulkan knows no driver here" >&2; exit 1; }
  driver="$(python3 -Ic 'import json, sys; print(json.load(open(sys.argv[1]))["ICD"]["library_path"])' "$note")"
  [[ "$driver" == /* ]] || driver="$(ldconfig -p | awk -v name="$driver" '$1 == name { print $NF; exit }')"
  rm -rf "$OUT/card"
  mkdir -p "$OUT/card/lib"
  cp -L "$driver" "$OUT/card/lib/"
  # Its parts open each other by name: all of the same version, and the encoder.
  version="$(basename "$(readlink -f "$driver")" | sed -n 's/.*\.so\.\([0-9]*\.[0-9.]*\)$/\1/p')"
  if [[ -n "$version" ]]; then
    ldconfig -p | awk '{ print $NF }' | while read -r file; do
      [[ "$(readlink -f "$file")" != *".so.$version" ]] || cp -Ln "$file" "$OUT/card/lib/"
    done
  fi
  with_libraries "$OUT/card/lib" "$OUT"/card/lib/*
  # The system's own come with the engine, in the version it was built with.
  rm -f "$OUT"/card/lib/{ld-linux*,libc.so.6,libm.so.6,libdl.so.2,libpthread.so.0,librt.so.1}
  python3 -Ic '
import json, os, sys
note = json.load(open(sys.argv[1]))
note["ICD"]["library_path"] = "/card/lib/" + os.path.basename(sys.argv[2])
json.dump(note, open(sys.argv[3], "w"))' "$note" "$driver" "$OUT/card/icd.json"
  ls -d /dev/nvidia[0-9]* /dev/nvidiactl /dev/nvidia-uvm /dev/nvidia-modeset 2>/dev/null >"$OUT/card/devices" || true
  ;;
*)
  echo "base, engine or card" >&2
  exit 2
  ;;
esac
