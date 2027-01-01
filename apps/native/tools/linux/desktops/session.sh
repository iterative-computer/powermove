#!/usr/bin/env bash
# Runs inside the container that run.sh starts: first as root for the system's
# own services, then as a person for the desktop, then the script in it.
#
# The script has, besides what input.py does (move, press, release, wheel, swipe):
#   click [left|right|middle], key [Modifier_L ...] <keysym>, type <text>
#   shot <file.png>, scale <factor>, screens <factor> <factor|off> (two, side by side), setting <dark|light>, buttons <left> <right>
#   windows (x y width height class title and states, a line each, front last),
#   wait_window [class], front <class>, place <class> <x> <y>, at <x> <y> (the
#   pointer in the app's window, negative from its far side)
set -euo pipefail
here=$(dirname "$(readlink -f "$0")")
IFS=x read -r wide high <<<"${PM_SCREEN:-1600x1000}"

if ((EUID == 0)); then
  # The sound's session manager ends without the folders of logind.
  mkdir -p /run/dbus /run/systemd/{seats,sessions,users,machines} "/run/user/$PM_UID" /tmp/.X11-unix /home/person
  chmod 1777 /tmp/.X11-unix
  chown "$PM_UID:$PM_UID" "/run/user/$PM_UID" /home/person
  chmod 700 "/run/user/$PM_UID"
  grep -q "^person:" /etc/passwd || echo "person:x:$PM_UID:$PM_UID::/home/person:/bin/bash" >> /etc/passwd
  grep -q "^person:" /etc/group || echo "person:x:$PM_UID:" >> /etc/group
  dbus-daemon --system --fork
  python3 -m dbusmock --system --template logind >/tmp/logind.log 2>&1 &
  export HOME=/home/person USER=person XDG_RUNTIME_DIR="/run/user/$PM_UID"
  # What the desktop's services start with, the portals above all.
  export VK_DRIVER_FILES=$(ls /usr/share/vulkan/icd.d/lvp_icd*.json) LIBGL_ALWAYS_SOFTWARE=1
  case $1 in
    gnome) export XDG_CURRENT_DESKTOP=${PM_DESKTOP_NAME:-GNOME} XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY=wayland-0 ;;
    kde)
      export XDG_CURRENT_DESKTOP=KDE XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY=wayland-0 KDE_FULL_SESSION=true QT_QPA_PLATFORM=wayland
      export KDE_SESSION_VERSION=$([[ -e /usr/bin/kwriteconfig6 ]] && echo 6 || echo 5)
      export KWIN_SCREENSHOT_NO_PERMISSION_CHECKS=1 ;;
    x11)
      export XDG_SESSION_TYPE=x11 DISPLAY=:9 GDK_BACKEND=x11 QT_QPA_PLATFORM=xcb
      case ${PM_WM:=xfwm4} in
        kwin_x11) export XDG_CURRENT_DESKTOP=KDE KDE_FULL_SESSION=true KDE_SESSION_VERSION=5 ;;
        mutter) export XDG_CURRENT_DESKTOP=GNOME ;;
        *) export XDG_CURRENT_DESKTOP=XFCE ;;
      esac ;;
  esac
  [[ -z ${PM_CARD:-} ]] || { chmod 666 /dev/nvidia* /dev/dri/*[0-9] 2>/dev/null || true; ldconfig 2>/dev/null; }
  cd "$HOME"
  exec timeout -k 5 "${PM_TIME:-90}" setpriv --reuid "$PM_UID" --regid "$PM_UID" --clear-groups dbus-run-session -- "$0" "$@" 2> >(tee "${PM_LOG:-/tmp}/session.log" | grep -vE "portal|dbus-daemon|^$" >&2)
fi

desktop=$1 script=$2 log=${PM_LOG:-/tmp}
mkdir -p "$HOME"/{Documents,Videos,Desktop,.config,.local/share}
running=()
trap 'kill "${running[@]}" 2>/dev/null || true' EXIT
until_there() { local u=$((SECONDS + 40)); until "$@" >/dev/null 2>&1; do ((SECONDS < u)) || { echo "waited in vain for: $*" >&2; return 1; }; sleep 0.2; done; }

# As KDE's settings do it: written, then told to who reads that file.
kde_buttons() {
  write --file kwinrc --group org.kde.kdecoration2 --key ButtonsOnLeft "$1"
  write --file kwinrc --group org.kde.kdecoration2 --key ButtonsOnRight "$2"
  python3 - <<'PY'
import dbus
from dbus.lowlevel import SignalMessage
told = SignalMessage("/kwinrc", "org.kde.kconfig.notify", "ConfigChanged")
told.append({"org.kde.kdecoration2": [b"ButtonsOnLeft", b"ButtonsOnRight"]}, signature="a{saay}")
bus = dbus.SessionBus()
bus.send_message(told)
bus.flush()
PY
  plain /KWin org.kde.KWin.reconfigure >/dev/null
}
write() { "kwriteconfig$KDE_SESSION_VERSION" "$@"; }
plain() { gdbus call --session -d org.kde.KWin -o "$1" -m "$2" "${@:3}"; }

case $desktop in
gnome)
  # Mutter takes made-up input only where it could show its screen elsewhere.
  for service in pipewire wireplumber; do "$service" >"$log/$service.log" 2>&1 & running+=($!); done
  until_there test -S "$XDG_RUNTIME_DIR/pipewire-0"
  # Fractional scales are still to be asked for up to GNOME 48.
  gsettings set org.gnome.mutter experimental-features "['scale-monitor-framebuffer']" 2>/dev/null || true
  gsettings set org.gnome.desktop.interface enable-animations false
  gsettings set org.gnome.desktop.interface enable-hot-corners false
  gsettings set org.gnome.shell welcome-dialog-last-shown-version 999
  monitors=(); for ((i = 0; i < ${PM_SCREENS:-1}; i++)); do monitors+=(--virtual-monitor "${wide}x$high"); done
  card=(); [[ -z ${PM_CARD:-} ]] || card=(env -u LIBGL_ALWAYS_SOFTWARE)
  "${card[@]}" gnome-shell --wayland --headless --unsafe-mode "${monitors[@]}" --wayland-display wayland-0 >"$log/shell.log" 2>&1 &
  running+=($!)
  until_there test -S "$XDG_RUNTIME_DIR/wayland-0"
  evaluate() { gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.gnome.Shell.Eval "$1"; }
  until_there evaluate 1
  shot() { gdbus call --session -d org.gnome.Shell.Screenshot -o /org/gnome/Shell/Screenshot -m org.gnome.Shell.Screenshot.Screenshot true false "$1" >/dev/null; }
  windows() { evaluate "global.get_window_actors().map(a => { const w = a.meta_window, r = w.get_frame_rect(); return [r.x, r.y, r.width, r.height, w.get_wm_class(), w.get_title(), 'max=' + (w.is_maximized ? w.is_maximized() : w.get_maximized() == 3), 'full=' + w.is_fullscreen(), 'min=' + w.minimized, 'focus=' + w.has_focus()].join(' ') }).join(';')" | sed "s/^(true, '\"//; s/\"')$//" | tr ';' '\n'; }
  front() { evaluate "global.get_window_actors().map(a => a.meta_window).filter(w => w.get_wm_class() == '$1').forEach(w => w.activate(global.get_current_time()))" >/dev/null; }
  place() { evaluate "global.get_window_actors().map(a => a.meta_window).filter(w => w.get_wm_class() == '$1').forEach(w => w.move_frame(true, $2, $3))" >/dev/null; }
  setting() { gsettings set org.gnome.desktop.interface color-scheme "$([[ $1 = dark ]] && echo prefer-dark || echo default)"; }
  buttons() { gsettings set org.gnome.desktop.wm.preferences button-layout "$1:$2"; }
  # The made-up mouse and keyboard end with the screens they were made for.
  scale() { python3 "$here/scale.py" "$@" 2>&1 || return 1; sleep 1; [[ -z ${hands_up:-} ]] || until_there hands; }
  screens() { scale "$@"; }
  # Starts in the overview when it has no window.
  says() { evaluate "$1" | grep -q "true, .$2"; }
  until_there says Main.layoutManager._startingUp false
  evaluate "Main.overview.hide()" >/dev/null
  until_there says Main.overview.visible false
  [[ -z ${PM_SCALE:-} ]] || scale "$PM_SCALE"
  ;;
kde)
  for service in pipewire wireplumber; do "$service" >"$log/$service.log" 2>&1 & running+=($!); done
  # What may make up input says so in a file, as any program must. (To switch
  # KWin 5's asking off makes it read each program whole, seconds for ours.)
  mkdir -p "$HOME/.local/share/applications"
  # It goes by the program, and Python has a file of its own, so this is a copy.
  hand=/tmp/hands
  install "$(readlink -f "$(command -v python3)")" "$hand"
  printf '[Desktop Entry]\nType=Application\nName=Hands\nNoDisplay=true\nExec=%s\nX-KDE-Wayland-Interfaces=org_kde_kwin_fake_input\n' \
    "$hand" >"$HOME/.local/share/applications/hands.desktop"
  "kbuildsycoca$KDE_SESSION_VERSION" >"$log/sycoca.log" 2>&1 || true
  # Nothing that moves by itself or blurs: it is all drawn in software.
  write --file kdeglobals --group KDE --key AnimationDurationFactor 0
  for effect in blur contrast; do write --file kwinrc --group Plugins --key "${effect}Enabled" false; done
  card=(); [[ -z ${PM_CARD:-} ]] || card=(env -u LIBGL_ALWAYS_SOFTWARE)
  QT_FORCE_STDERR_LOGGING=1 "${card[@]}" kwin_wayland --virtual --no-lockscreen --width "$wide" --height "$high" --output-count "${PM_SCREENS:-1}" --socket wayland-0 >"$log/shell.log" 2>&1 &
  running+=($!)
  until_there test -S "$XDG_RUNTIME_DIR/wayland-0"
  until_there gdbus call --session -d org.kde.KWin -o /KWin -m org.freedesktop.DBus.Peer.Ping
  for service in "kded$KDE_SESSION_VERSION" plasmashell; do "$service" >"$log/$service.log" 2>&1 & running+=($!); done
  shot() { python3 "$here/kwin_shot.py" "$1"; }
  windows() { python3 "$here/kwin_windows.py" 2>/dev/null; }
  front() { python3 "$here/kwin_windows.py" "$1" >/dev/null 2>&1; }
  place() { python3 "$here/kwin_windows.py" "$@" >/dev/null 2>&1; }
  setting() { "plasma-apply-colorscheme" "$([[ $1 = dark ]] && echo BreezeDark || echo BreezeLight)" >/dev/null; }
  buttons() { kde_buttons "$@"; }
  # Asked until KWin says it has it: its services may still be starting.
  scaled() { timeout 5 kscreen-doctor "output.1.scale.$1"; timeout 5 kscreen-doctor -o | sed 's/\x1b\[[0-9;]*m//g' | grep -m1 "Scale:" | grep -qE "Scale: $1( |$)"; }
  scale() { until_there scaled "$1"; sleep 1; }
  screens() {
    local left
    left=$(python3 -c "print(round($wide / $1))")
    if [[ $2 = off ]]; then kscreen-doctor output.2.disable; else
      kscreen-doctor output.2.enable "output.1.scale.$1" output.1.position.0,0 "output.2.scale.$2" "output.2.position.$left,0"
    fi >/dev/null 2>&1
    sleep 1
  }
  # KWin 6 takes none at its start.
  [[ -z ${PM_SCALE:-} ]] || scale "$PM_SCALE"
  ;;
x11)
  Xvfb :9 -screen 0 "${wide}x${high}x24" -dpi 96 >"$log/x.log" 2>&1 &
  running+=($!)
  until_there xdpyinfo
  xsetroot -solid '#c2683a'
  case ${PM_WM:=xfwm4} in
    xfwm4) xfsettingsd >"$log/settings.log" 2>&1 & xfwm4 --compositor=on >"$log/shell.log" 2>&1 & ;;
    kwin_x11) kwin_x11 >"$log/shell.log" 2>&1 & ;;
    mutter) mutter --x11 >"$log/shell.log" 2>&1 & ;;
    *) "$PM_WM" >"$log/shell.log" 2>&1 & ;;
  esac
  running+=($!)
  until_there wmctrl -m
  # Plasma's services tell its dark and light and its buttons here too.
  if [[ $PM_WM = kwin_x11 ]]; then
    for service in kded5 plasmashell; do "$service" >"$log/$service.log" 2>&1 & running+=($!); done
  fi
  # As the desktops do it: the text's size, for who reads it as the scale.
  if [[ -n ${PM_SCALE:-} ]]; then
    dpi=$(python3 -c "print(round(96 * $PM_SCALE))")
    [[ $PM_WM != xfwm4 ]] || xfconf-query -c xsettings -np /Xft/DPI -t int -s "$dpi"
    echo "Xft.dpi: $dpi" | xrdb -merge
  fi
  shot() { import -window root "$1"; }
  windows() { python3 "$here/x_windows.py"; }
  front() { wmctrl -xa "$1"; }
  place() { wmctrl -xr "$1" -e "0,$2,$3,-1,-1"; }
  setting() { xfconf-query -c xsettings -np /Net/ThemeName -t string -s "$([[ $1 = dark ]] && echo Adwaita-dark || echo Adwaita)"; gsettings set org.gnome.desktop.interface color-scheme "$([[ $1 = dark ]] && echo prefer-dark || echo default)"; }
  buttons() {
    case $PM_WM in
      kwin_x11) kde_buttons "$@" ;;
      xfwm4) xfconf-query -c xsettings -np /Gtk/DecorationLayout -t string -s "$1:$2" ;;
      *) gsettings set org.gnome.desktop.wm.preferences button-layout "$1:$2" ;;
    esac
  }
  ;;
esac

if [[ $desktop = x11 ]]; then
  move() { xdotool mousemove "$1" "$2"; sleep 0.03; }
  declare -A number=([left]=1 [middle]=2 [right]=3)
  press() { xdotool mousedown "${number[${1:-left}]}"; }
  release() { xdotool mouseup "${number[${1:-left}]}"; }
  wheel() { xdotool click --repeat "${1#-}" --delay 30 "$([[ $1 = -* ]] && echo 4 || echo 5)"; }
  key() { local IFS=+; xdotool key "$*"; }
  type() { xdotool type --delay 20 -- "$1"; }
else
  mkfifo "$XDG_RUNTIME_DIR/hands"
  exec 9<>"$XDG_RUNTIME_DIR/hands"
  # KWin takes a moment to know who may make up input.
  hands() {
    [[ -z ${hands_up:-} ]] || kill "$hands_up" 2>/dev/null
    PYTHONHOME=/usr "${hand:-python3}" "$here/input.py" "$desktop" "$XDG_RUNTIME_DIR/hands" >"$log/input.log" 2>&1 &
    hands_up=$!
    running+=("$hands_up")
    sleep 1
    kill -0 "$hands_up"
  }
  until_there hands || { cat "$log/input.log" >&2; exit 1; }
  say() { echo "$*" >&9; sleep 0.03; }
  for what in move press release wheel swipe; do eval "$what() { say $what \"\$@\"; }"; done
  key() { local k; for k; do say down "$k"; done; for ((k = $#; k > 0; k--)); do say up "${!k}"; done; }
  type() {
    local i c name
    for ((i = 0; i < ${#1}; i++)); do
      c=${1:i:1} name=$c
      case $c in ' ') name=space ;; .) name=period ;; /) name=slash ;; -) name=minus ;; ,) name=comma ;; _) name=minus ;; esac
      if [[ $c = [A-Z_] ]]; then key Shift_L "${name,,}"; else key "$name"; fi
    done
  }
fi
click() { press "$@"; sleep 0.05; release "$@"; }
wait_window() { local what=${1:-com.zellzoi.powermove}; until_there eval 'windows | grep -q "$what"'; }
# The pointer, in the app's front window: negative counts from its far side.
at() {
  local x y w h rest
  read -r x y w h rest < <(windows | grep com.zellzoi.powermove | grep -v min=true | tail -1)
  move $((x + $1 + ($1 < 0 ? w : 0))) $((y + $2 + ($2 < 0 ? h : 0)))
}
# shellcheck disable=SC1090
set +eu
source "$script"
