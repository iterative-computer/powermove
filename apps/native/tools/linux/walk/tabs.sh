# A window with three projects in tabs, two of them changed, beside a second
# window: Ctrl+W takes one tab; the close button and the desktop's own close
# (Alt+F4) take the window with all its tabs, a question for each changed
# project, and the second window stays. Then new projects nobody used, which a
# quit throws away: the next start doesn't show them. Software drawing can do it.
#
#   run.sh env APP=<folder> desktop.sh walk/tabs.sh      (see walk.sh)
source "$(dirname "${BASH_SOURCE[0]}")/steps.sh"
BAR=120,45,800,85 ASKED=400,300,1150,700

windows() { swaymsg -t get_tree | python3 -c '
import json, sys
def inside(node):
    if node.get("app_id"):
        print(node["id"])
    for one in node["nodes"] + node["floating_nodes"]:
        inside(one)
inside(json.load(sys.stdin))'; }
has() { # <number>: until so many windows are there
  local until=$((SECONDS + WAIT))
  until (($(windows | wc -l) == $1)); do
    ((SECONDS < until)) || broken "$(windows | wc -l) windows, not $1"
    sleep 0.3
  done
}
front() { swaymsg -q "[con_id=$1] focus"; sleep 0.5; }
project() { # <name> [changed]
  key -M ctrl -M alt n -m alt -m ctrl
  want 'Frame Rate'
  key -M ctrl a -m ctrl
  type "$1"
  sleep 0.3
  key Return
  want "$1" "$BAR"
  want 'This composition is empty'
  [[ -z ${2:-} ]] || { on 'Solid' 60,700,400,800; want 'Solid' 50,600,430,700; }
}
answer() { # dont|cancel|save, to the question about <name>
  want "changes to .$2" "$ASKED"
  want "Don.?t Save" "$ASKED"
  local x=${at% *} y=${at#* }
  case $1 in
    cancel) x=$((x + 94)) ;;
    save) x=$((x + 182)) ;;
  esac
  pic "asked-$2-$1"
  point "$x" "$y"
  gone "changes to .$2" "$ASKED"
}

step "projects open in tabs"
start
want 'Recents'
point 1410 66
want 'Open Projects In'
on '^Tabs'
sleep 1
pic setting
point 708 68
gone 'Open Projects In'
key -M ctrl q -m ctrl
quits
start
step "two windows"
want 'Recents'
other=$(windows)
key -M ctrl -M shift n -m shift -m ctrl
has 2
window=$(windows | grep -vx "$other")
front "$window"
want 'Recents'
for close in button desktop; do
  close() {
    front "$window"
    if [[ $close == button ]]; then point 1454 66; else swaymsg -q "[con_id=$window] kill"; fi
  }
  step "$close: three tabs, two changed"
  project Alder changed
  project Birch
  project Cedar changed
  project Dogwood
  pic "$close-tabs"
  step "$close: Ctrl+W closes one tab"
  key -M ctrl w -m ctrl
  gone 'Dogwood' "$BAR"
  for name in Alder Birch Cedar; do want "$name" "$BAR"; done
  has 2
  step "$close: Cancel keeps them all"
  close
  want "changes to .(Alder|Cedar)" "$ASKED"
  first=$(grep -oE 'Alder|Cedar' <("$here/see.py" "$empty/seen.png" "" "$ASKED") | head -1)
  second=Alder
  [[ $first == Cedar ]] || second=Cedar
  answer cancel "$first"
  sleep 1.5
  for name in Alder Birch Cedar; do want "$name" "$BAR"; done
  step "$close: Save and Don't Save, and the window goes"
  close
  answer save "$first"
  want 'PMV files' '' # it was never saved: where to
  key -M ctrl a -m ctrl
  type "$close"
  sleep 0.3
  choose
  answer dont "$second"
  has 1
  runs || broken "the program went with it"
  [[ $(windows) == "$other" ]] || broken "the wrong window went"
  front "$other"
  want 'Recents'
  pic "$close-left"
  [[ $close == desktop ]] || {
    key -M ctrl -M shift n -m shift -m ctrl
    has 2
    window=$(windows | grep -vx "$other")
    front "$window"
    want 'Recents'
  }
done
step "the last window's close quits"
window=$other
close
quits
step "new projects nobody used don't come back"
start "$(find "$HOME" -name 'desktop*.pmv' | head -1)"
want 'desktop|Alder|Cedar' "$BAR"
project Elder
project Fir
key -M ctrl q -m ctrl
quits
start
want 'desktop|Alder|Cedar' "$BAR"
sleep 2
pic again
! find_words 'Untitled|Elder|Fir' "$BAR" >/dev/null || broken "one is there again"
has 1
key -M ctrl q -m ctrl
quits
step ""
echo WHOLE
