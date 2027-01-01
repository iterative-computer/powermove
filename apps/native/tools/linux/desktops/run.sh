#!/usr/bin/env bash
# GNOME, KDE and X11 without a screen, to try the app on what most people have.
#
#   run.sh make <ubuntu|fedora> [package...]         installs the desktops
#   run.sh <ubuntu|fedora> <gnome|kde|x11> <script>  runs the script in one
#
# everywhere.sh is what to run before a release: check.sh, which goes through the
# window, its menus and its tabs step by step and looks at each, and screens.sh,
# on every desktop. session.sh says what a script has at hand, steps.sh how it
# looks. PM_DESKTOPS is the folder the desktops live in, several gigabytes each:
# only Docker's small base images go where Docker keeps its own. PM_LINUX_MOUNT
# names more folders to hand in (separated by colons), PM_ENV more variables
# (separated by spaces). PM_SCREEN is the screen's size, PM_SCALE its scale,
# PM_SCREENS=2 makes two (not on X11), PM_WM the window manager on X11 (xfwm4,
# kwin_x11, mutter or openbox), PM_TIME the seconds it may take (90). Everything is drawn in software, off the net. Only KWin 6 wants a
# graphics card, or it quits: PM_CARD=1 hands in NVIDIA's.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
: "${PM_DESKTOPS:?the folder for the desktops}"
making=; [[ $1 != make ]] || { making=1; shift; }
system=$1; shift
root=$PM_DESKTOPS/$system
case $system in ubuntu) base=ubuntu:24.04 ;; fedora) base=fedora:latest ;; *) echo "no such system: $system" >&2; exit 2 ;; esac
args=(--rm -v "$root/usr:/usr" -v "$root/etc:/etc" -v "$root/var:/var")
if [[ -n $making ]]; then
  mkdir -p "$root"
  [[ -d $root/usr ]] || docker run --rm -v "$root:/out" "$base" cp -a /usr /etc /var /out/
  exec docker run "${args[@]}" -v "$here:/here:ro" "$base" sh "/here/$system.sh" "$@"
fi
args+=(--network none --shm-size 1g --tmpfs /run --tmpfs /tmp:exec --tmpfs /home -v "$here:$here:ro" -v "${here%/*}/walk:${here%/*}/walk:ro"
  --memory "${PM_MEM:-5g}" --cpus "${PM_CPUS:-8}" -e "PM_UID=$(id -u)")
if [[ -n ${PM_CARD:-} ]]; then
  for device in /dev/nvidia* /dev/dri/*[0-9]; do [[ -d $device ]] || args+=(--device "$device"); done
  from=/usr/lib/x86_64-linux-gnu to=$from; [[ $system = ubuntu ]] || to=/usr/lib64
  for file in "$from"/lib*nvidia*.so* "$from"/lib{cuda,nvcuvid}.so* "$from"/gbm/nvidia-drm_gbm.so; do
    [[ ! -e $file ]] || args+=(-v "$(readlink -f "$file"):$to${file#"$from"}:ro")
  done
  for file in /usr/share/vulkan/icd.d/nvidia_icd.json /usr/share/glvnd/egl_vendor.d/10_nvidia.json /usr/share/egl/egl_external_platform.d/*nvidia*; do
    [[ ! -e $file ]] || args+=(-v "$file:$file:ro")
  done
fi
for name in PM_CARD PM_SCREEN PM_SCREENS PM_SCALE PM_WM PM_LOG PM_TIME PM_DESKTOP_NAME ${PM_ENV:-}; do args+=(-e "$name"); done
IFS=: read -ra mounts <<<"${PM_LINUX_MOUNT:-}"
for folder in "${mounts[@]}"; do args+=(-v "$folder:$folder"); done
exec docker run "${args[@]}" "$base" "$here/session.sh" "$1" "$2"
