#!/usr/bin/env bash
# A desktop without a screen, for looking at a window: a Wayland compositor
# (sway) on the NVIDIA card. Runs inside the image, so through run.sh:
#
#   run.sh desktop.sh <script>
#
# The script runs in the desktop, with these at hand:
#   shot <file.png>          a picture of the whole screen
#   move <x> <y>             the pointer, in the screen's pixels
#   click [left|right|middle], and press, release: what is moved between is a pull
#   wheel <notches>          down, or up when negative
#   pull <dx> <dy>           from where the pointer is, with the button down
#   type <text>, key <name>  wtype: `key Return`, `key -M ctrl z -m ctrl`
#   resize <w> <h>           the focused window, which floats
#   wait_window [seconds]    until a window is there
#
# PM_SCREEN is the screen's size (1600x1000), PM_SCALE its scale (1).
set -euo pipefail

if [[ -z "${SWAYSOCK:-}" ]]; then
  XDG_RUNTIME_DIR="$(mktemp -d)"
  export XDG_RUNTIME_DIR
  chmod 700 "$XDG_RUNTIME_DIR"
  cat > "$XDG_RUNTIME_DIR/sway" <<CONF
xwayland disable
output HEADLESS-1 resolution ${PM_SCREEN:-1600x1000} scale ${PM_SCALE:-1} bg #c2683a solid_color
default_border none
for_window [app_id=".*"] floating enable, move position 40 40
exec "$0" "$1"
CONF
  export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER="${WLR_RENDERER:-gles2}"
  WLR_RENDER_DRM_DEVICE="$(printf '%s\n' /dev/dri/renderD* | head -1)"
  export WLR_RENDER_DRM_DEVICE
  exec dbus-run-session -- sway --unsupported-gpu -c "$XDG_RUNTIME_DIR/sway"
fi

shot() { grim "$1"; }
move() { "$(dirname "$0")/pointer.py" move "$1" "$2"; }
button() {
  local button=button1
  [[ "${2:-left}" != right ]] || button=button3
  [[ "${2:-left}" != middle ]] || button=button2
  swaymsg -q "seat - cursor $1 $button"
}
press() { button press "$@"; }
release() { button release "$@"; }
click() { press "$@"; release "$@"; }
wheel() { "$(dirname "$0")/pointer.py" wheel "$1"; }
pull() { "$(dirname "$0")/pointer.py" pull "$1" "$2"; }
type() { wtype -- "$1"; }
key() { if (($# == 1)); then wtype -k "$1"; else wtype "$@"; fi; }
resize() { swaymsg -q "resize set width $1 px height $2 px"; }
wait_window() {
  local until=$((SECONDS + ${1:-20}))
  until swaymsg -t get_tree | grep -q '"app_id": "'; do
    ((SECONDS < until)) || { echo "no window came" >&2; return 1; }
    sleep 0.2
  done
}
# Without a device of each kind the desktop has no pointer and no keyboard, and
# wtype's own is gone before a window has noticed it.
"$(dirname "$0")/pointer.py" hold &
wtype -k Shift_L -s 100000000 &
trap 'swaymsg -q exit' EXIT
# shellcheck disable=SC1090
source "$1"
