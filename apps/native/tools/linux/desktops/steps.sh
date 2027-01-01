# Steps that are looked at, for a script that run.sh starts. Each says what it
# is and then asks the screen or the windows for what should be there. What
# doesn't come in time ends the script with a picture, BROKEN.png.
#
# PM_APP is the unpacked package, PM_OUT the folder for pictures and the app's
# log. Everything here is in points; places are in the app's front window,
# negative from its far side.
OUT=${PM_OUT:?a folder for the pictures}
LOG=$OUT/app.log WAIT=${WAIT:-25} APP=com.zellzoi.powermove
# What the window manager counts in, and a picture's dots to a point.
UNIT=1 DOTS=${PM_SCALE:-1}
[[ $desktop != x11 ]] || UNIT=$DOTS
wide_points=$(python3 -c "print(round($wide / $DOTS))") high_points=$(python3 -c "print(round($high / $DOTS))")
mkdir -p "$OUT"
rm -f "${OUT:?}"/[0-9][0-9]-*.png "${OUT:?}/BROKEN.png"
: >"$LOG"
doing="" count=0 program="" place="" X=0 Y=0 W=0 H=0 STATE=""
set +e

step() {
  [[ -z $doing ]] || echo "works:  $doing"
  doing=$1
}
pic() { count=$((count + 1)); shot "$OUT/$(printf %02d $count)-$1.png"; }
broken() {
  shot "$OUT/BROKEN.png"
  echo "BROKEN: $doing: $1"
  windows
  grep -v "shell command" "$LOG" | grep -v "^\[" | tail -3
  kill -KILL "$program" 2>/dev/null
  exit 1
}
math() { python3 -c "print(round($1))"; }
# A test until it holds.
until_so() { # <what is missing> <command...>
  local until=$((SECONDS + WAIT)) what=$1
  until "${@:2}"; do
    kill -0 "$program" 2>/dev/null || broken "the program is gone"
    ((SECONDS < until)) || broken "$what"
    sleep 0.3
  done
}

ours() { windows | grep "$APP" | grep -v min=true; }
many() { [[ $(ours | wc -l) = "$1" ]]; }
# The desktop's own window to pick a file.
file_window() { windows | grep -v "$APP" | grep -qiE "open|portal"; }
# The window in front, or the one with that title, into X Y W H and STATE.
look() { # [title]
  local line
  line=$(ours | grep -- "${1:-}" | tail -1)
  [[ -n $line ]] || return 1
  read -r X Y W H STATE < <(awk -v u="$UNIT" '{ for (i = 1; i < 5; i++) printf "%d ", $i / u + 0.5; $1 = $2 = $3 = $4 = ""; print }' <<<"$line")
  # GNOME lists a window before it has a size.
  ((W > 0))
}
sized() { look && (($(math "abs($W - $1)") <= ${3:-3} && $(math "abs($H - $2)") <= ${3:-3})); }
rests() { look && local was="$X $Y $W $H" && sleep 1.5 && look && [[ $was = "$X $Y $W $H" ]]; }
stands() { look && (($(math "abs($X - $1)") <= 8 && $(math "abs($Y - $2)") <= 8)); }
# One window opened over the middle of another. GNOME leaves a third of the free
# height above it.
over() { # <title> <the title of the one under it>
  look "$2" || return 1
  local x=$((X + W / 2)) y=$((Y + H / 2)) h=$H
  look "$1" && ((X + W / 2 - x <= 20 && x - X - W / 2 <= 20 && Y + H / 2 - y <= 30 && y - Y - H / 2 <= (h - H) / 6 + 20))
}
# The app's words, each with its place.
find_words() { # <regex> [x0 y0 x1 y1]
  local box=""
  if (($# > 1)); then
    look || return 1
    box=$(python3 -c "
x0, y0, x1, y1 = $2, $3, $4, $5
def at(n, start, size): return max(0, start + n + (size if n < 0 else 0))
print(at(x0, $X, $W), at(y0, $Y, $H), at(x1, $X, $W) or $X + $W, at(y1, $Y, $H) or $Y + $H, sep=',')")
  fi
  shot /tmp/seen.png
  PM_SCALE=$DOTS python3 "$here/../walk/see.py" /tmp/seen.png "$1" "$box"
}
there() { place=$(find_words "$@"); }
want() { until_so "\"$1\" isn't there" there "$@"; } # <regex> [box]: and `place` is their middle
away() { ! find_words "$@" >/dev/null; }
gone() { until_so "\"$1\" is still there" away "$@"; }
# A quarter of that piece has a colour: the viewer's picture is painted.
has_colour() { # <x0> <y0> <x1> <y1>
  look && shot /tmp/seen.png && ffmpeg -v error -i /tmp/seen.png -vf \
    "crop=iw*($3-($1))/iw*$DOTS:($4-($2))*$DOTS:($X+$1)*$DOTS:($Y+$2)*$DOTS,scale=64:36:flags=area" \
    -f rawvideo -pix_fmt rgb24 - | python3 -c '
import sys
data = sys.stdin.buffer.read()
dots = [data[i : i + 3] for i in range(0, len(data), 3)]
sys.exit(not dots or sum(max(d) - min(d) > 60 for d in dots) * 4 < len(dots))'
}
# In software the first picture takes its time.
painted() { local WAIT=70; until_so "the viewer is empty" has_colour 400 110 1000 400; }

# The title bar's brightness, 0 to 255.
shade() { # <'<'|'>'> <limit>
  local light
  look && shot /tmp/seen.png || return 1
  light=$(ffmpeg -v error -i /tmp/seen.png -vf "crop=200*$DOTS:30*$DOTS:($X+300)*$DOTS:($Y+10)*$DOTS,scale=1:1:flags=area,format=gray" -f rawvideo - | od -An -tu1)
  ((light $1 $2))
}
if [[ $desktop = x11 ]]; then
  clipboard() { xclip -selection clipboard -o; }
  to_clipboard() { printf %s "$1" | xclip -selection clipboard -i; }
else
  clipboard() { timeout 3 wl-paste -n; }
  to_clipboard() { printf %s "$1" | wl-copy; }
fi
# Minimise, maximise and close on the left, or where they usually are.
if [[ $desktop = kde || ${PM_WM:-} = kwin_x11 ]]; then
  buttons_left() { buttons IAX ""; }
  buttons_right() { buttons M IAX; }
else
  buttons_left() { buttons minimize,maximize,close ""; }
  buttons_right() { buttons appmenu minimize,maximize,close; }
fi
# GNOME shows its first hints over the window.
quiet() { [[ $desktop != gnome ]] || evaluate "Main.messageTray.getSources().forEach(s => s.destroy())" >/dev/null; }

# Keys, down for as long as a slow answer takes: GNOME gives another window the
# keyboard only for the last thing a person did.
hold() {
  if [[ $desktop = x11 ]]; then key "$@"; return; fi
  say down "$1"
  say down "$2"
  sleep 1
  say up "$2"
  say up "$1"
}
go() { move "$(math "$1 * $UNIT")" "$(math "$2 * $UNIT")"; } # the screen's points
point() { # <x> <y> [button]: clicks there
  look
  PX=$((X + $1 + ($1 < 0 ? W : 0))) PY=$((Y + $2 + ($2 < 0 ? H : 0)))
  go $PX $PY
  sleep 0.2
  [[ ${3:-} = only ]] || click ${3:-}
}
twice() { point "$1" "$2"; sleep 0.06; click; } # a double click
on() { # <regex> [box]: clicks the words
  want "$@"
  # shellcheck disable=SC2086
  go $place
  sleep 0.2
  click
}
pull() { # <x> <y> <dx> <dy>: takes the window there and lets go that much further
  point "$1" "$2" only
  drag "$3" "$4"
}
drag() { # <dx> <dy>: from PX PY, where the pointer is
  local i
  press
  sleep 0.25
  # A window manager takes the window up after a few points, and from there.
  go $((PX + ($1 > 0) * 6 - ($1 < 0) * 6)) $((PY + ($2 > 0) * 6 - ($2 < 0) * 6))
  sleep 0.1
  for i in 1 2 3 4 5 6 7 8 9 10; do go $((PX + $1 * i / 10)) $((PY + $2 * i / 10)); sleep 0.06; done
  sleep 0.5
  release
  sleep 0.5
}
start() { # [project]
  "$PM_APP/bin/powermove-native" --profile "$HOME/profile" "$@" >>"$LOG" 2>&1 &
  program=$!
  running+=($program)
  until_so "no window" look
}
ended() { ! kill -0 "$program" 2>/dev/null; }
quits() { # it goes by itself, and ends well
  local until=$((SECONDS + WAIT)) code
  until ended; do
    ((SECONDS < until)) || broken "still runs"
    sleep 0.2
  done
  wait "$program"
  code=$?
  ((code == 0)) || broken "exit $code"
}
