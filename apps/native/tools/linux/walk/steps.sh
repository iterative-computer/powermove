# Steps that are looked at, for a script that runs in desktop.sh. Each says what
# it is, then `want`s words on the screen. One that doesn't show them in time ends
# the walk with a picture, BROKEN.png.
here=$(dirname "${BASH_SOURCE[0]}")
OUT=${OUT:-${TMPDIR:-/tmp}/walk}
LOG=$OUT/app.log
mkdir -p "$OUT"
# The pictures of the walk before.
rm -f "${OUT:?}"/[0-9][0-9]-*.png "${OUT:?}/BROKEN.png"
: >"$LOG"
# A person who has never started it: nothing in the home folder.
empty=$(mktemp -d)
trap 'rm -rf "${empty:?}" "${place:-$empty}"; swaymsg -q exit' EXIT
export HOME=$empty/home XDG_CURRENT_DESKTOP=gtk GTK_A11Y=none RUST_BACKTRACE=1
mkdir "$HOME"
# The bus starts the file chooser's programs: they have to find this desktop.
dbus-update-activation-environment --all 2>/dev/null
PROGRAM=$APP/powermove-native
[[ -x $PROGRAM ]] || PROGRAM=$APP/bin/powermove-native
WAIT=${WAIT:-15}
doing="" count=0 program="" at=""
set +e

step() {
  [[ -z $doing ]] || echo "works:  $doing"
  doing=$1
}
pic() {
  count=$((count + 1))
  shot "$OUT/$(printf %02d $count)-$1.png"
}
broken() {
  shot "$OUT/BROKEN.png"
  echo "BROKEN: $doing: $1"
  tail -5 "$LOG"
  kill -KILL "$program" 2>/dev/null
  exit 1
}
runs() { kill -0 "$program" 2>/dev/null; }
# In the window's own points at any scale, as `move` and `grab` are.
find_words() { # <regex> [x0,y0,x1,y1]
  grim "$empty/seen.png"
  "$here/see.py" "$empty/seen.png" "$1" "${2:-}"
}
want() { # <regex> [box]: until the words are there, and `at` is their middle
  local until=$((SECONDS + WAIT))
  until at=$(find_words "$@"); do
    runs || broken "the program is gone"
    ((SECONDS < until)) || broken "\"$1\" isn't there${2:+ in $2}"
    sleep 0.3
  done
}
gone() { # <regex> [box]
  local until=$((SECONDS + WAIT))
  while find_words "$@" >/dev/null; do
    ((SECONDS < until)) || broken "\"$1\" is still there"
    sleep 0.3
  done
}
point() { # <x> <y>: clicks there
  move "$1" "$2"
  sleep 0.15
  click
  sleep 0.3
}
on() { # <regex> [box]: clicks the words
  want "$@"
  # shellcheck disable=SC2086
  point $at
}
enter() { # <x> <y> <value>: into a field
  point "$1" "$2"
  key -M ctrl a -m ctrl
  type "$3"
  sleep 0.2
  key Return
  sleep 0.3
}
undo() { key -M ctrl z -m ctrl; sleep 0.5; }
redo() { key -M ctrl -M shift z -m shift -m ctrl; sleep 0.5; }
grab() { grim -t ppm -g "$1" - | md5sum; } # <"x,y wxh">
turns() { # is|not <grab> <"x,y wxh">: until that piece of the screen is, or isn't, as it was
  local until=$((SECONDS + WAIT)) now
  while :; do
    now=not
    [[ $(grab "$3") != "$2" ]] || now=is
    [[ $now != "$1" ]] || return 0
    ((SECONDS < until)) || broken "the screen at $3 didn't change as it should"
    sleep 0.2
  done
}
coloured() { # <"x,y wxh">: until a quarter of it has a colour
  local until=$((SECONDS + WAIT))
  until grim -s 1 -t ppm -g "$1" - | python3 -c '
import sys
data = sys.stdin.buffer.read().split(b"\n", 3)[3]
dots = [data[i : i + 3] for i in range(0, len(data) - 2, 3)]
sys.exit(sum(max(d) - min(d) > 60 for d in dots) * 4 < len(dots))'; do
    ((SECONDS < until)) || broken "no colour at $1"
    sleep 0.3
  done
}
start() { # [project]
  "$PROGRAM" --profile "$empty/profile" "$@" >>"$LOG" 2>&1 &
  program=$!
  wait_window 30 || broken "no window"
}
quits() { # it goes by itself, and ends well
  local until=$((SECONDS + WAIT + 5)) code
  while runs; do
    ((SECONDS < until)) || broken "still runs"
    sleep 0.2
  done
  wait "$program"
  code=$?
  ((code == 0)) || broken "exit $code"
}
killed() {
  kill -KILL "$program"
  wait "$program" 2>/dev/null
}
# GTK's file chooser doesn't take Return from a virtual keyboard: its button does.
choose() { point 1194 62; }
import() { # <file>
  key -M ctrl i -m ctrl
  want 'Choose files or a folder'
  sleep 0.3
  key Return
  want 'Open File'
  sleep 0.5
  key -M ctrl l -m ctrl
  sleep 0.6
  # The first letter opens the line for the path and the rest would be lost.
  type /
  sleep 1
  type "${1#/}"
  sleep 1
  want 'Enter location'
  choose
  want "Imported ${1##*/}" "$STATUS"
}
