#!/usr/bin/env bash
# Runs a command in the image of this folder, on the machine's NVIDIA card.
# The driver's own libraries come from the machine: they have to be the ones
# of the kernel module that is loaded.
#
#   docker build -t powermove-linux apps/native/tools/linux
#   apps/native/tools/linux/run.sh <command> [argument...]
#
# CARGO_HOME is needed; it, CARGO_TARGET_DIR and TMPDIR are the machine's own
# folders, at their own paths, and so are those named in PM_LINUX_MOUNT
# (separated by colons). PM_LINUX_IMAGE is another image to run in.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../../.." && pwd)"
LIB=/usr/lib/x86_64-linux-gnu
: "${CARGO_HOME:?the folder for the downloads of cargo}"

args=(--rm --init -u "$(id -u):$(id -g)"
  -e HOME=/tmp -e "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6}" -v "$ROOT:$ROOT" -w "$PWD")
for name in CARGO_HOME CARGO_TARGET_DIR TMPDIR; do
  [[ -z "${!name:-}" ]] || { mkdir -p "${!name}"; args+=(-e "$name" -v "${!name}:${!name}"); }
done
IFS=: read -ra mounts <<<"${PM_LINUX_MOUNT:-}"
for folder in "${mounts[@]}"; do args+=(-v "$folder:$folder"); done
if [[ -e /dev/nvidiactl ]]; then
  for device in /dev/nvidia* /dev/dri; do
    [[ -d "$device" && "$device" != /dev/dri ]] || args+=(--device "$device")
  done
  for node in /dev/dri/card* /dev/dri/renderD*; do
    args+=(--group-add "$(stat -c %g "$node")")
  done
  for file in "$LIB"/lib*nvidia*.so* "$LIB"/gbm/nvidia-drm_gbm.so \
    /usr/share/vulkan/icd.d/nvidia_icd.json /usr/share/glvnd/egl_vendor.d/10_nvidia.json \
    /usr/share/egl/egl_external_platform.d/*nvidia*; do
    [[ ! -e "$file" ]] || args+=(-v "$(readlink -f "$file"):$file:ro")
  done
  args+=(-e VK_DRIVER_FILES=/usr/share/vulkan/icd.d/nvidia_icd.json)
fi
[[ ! -t 0 ]] || args+=(-it)
exec docker run "${args[@]}" "${PM_LINUX_IMAGE:-powermove-linux}" "$@"
