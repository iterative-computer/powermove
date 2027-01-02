# The app on two screens of different scales, step by step (GNOME and KDE):
#
#   PM_SCREENS=2 PM_APP=... PM_PROJECT=... PM_OUT=... run.sh ubuntu gnome screens.sh
#
# PM_FIRST and PM_SECOND are the scales, 1 and 1.5.
source "$here/steps.sh"
first=${PM_FIRST:-1} second=${PM_SECOND:-1.5}
env -u DISPLAY -u WAYLAND_DISPLAY "$PM_APP/install-desktop" >"$OUT/install.log" 2>&1
cp "${PM_PROJECT:?}" "$HOME/Documents/Promo.pmv"
edge=$(math "$wide / $first")
# A picture of both has the finer one's dots.
measure() { # <points across>
  local across=$1
  [[ $desktop != gnome ]] || across=$(evaluate global.screen_width | tr -dc 0-9)
  shot /tmp/seen.png
  DOTS=$(python3 -c "from struct import unpack; print(unpack('>I', open('/tmp/seen.png', 'rb').read(20)[16:])[0] / $across)")
}
both() { screens "$first" "$second"; measure $((edge + $(math "$wide / $second"))); }
to() { until_so "the window isn't at $1" eval "place '$APP' $1 40; sleep 0.3; stands $1 40"; }
menu() { # it opens where the window is, and one in it
  point 26 26
  want Playback 0 30 250 400
  point 50 88 only
  want "New Window" 200 30 600 700
  pic "$1"
  key Escape
  key Escape
  gone Playback 0 30 250 400
}

both
step "start on the first screen, at $first"
start "$HOME/Documents/Promo.pmv"
quiet
to 20
key F11; sleep 1; key F11; sleep 1 # settled
want "Effect Controls" 60 50 400 90
painted
pic first

step "pull it over to the second, at $second"
pull 300 26 $((edge - 200)) 0
until_so "it isn't on the second" eval 'look && ((X > edge - 300))'
to $((edge + 10))
want "Effect Controls" 60 50 400 90
painted
menu second

step "over to the first and back with a menu open"
point 26 26
want Playback 0 30 250 400
to 20
key Escape
key Escape
to $((edge + 10))
menu again

step "Settings goes to the first, the editor stays"
key Control_L comma
until_so "no Settings window" look Settings
want "Open Projects In"
until_so "it isn't over the editor, on the second" eval 'over Settings Promo && ((X >= edge))'
pull 300 24 -1100 60
until_so "Settings isn't on the first" eval 'look Settings && ((X < edge))'
want "Open Projects In"
pic settings

step "the second is unplugged, with Settings and the file window open"
look Promo
go $((X + 300)) $((Y + 26))
click
key Control_L o
until_so "no file window" file_window
pic before
screens "$first" off
measure "$edge"
until_so "a window stayed behind" eval '! windows | awk -v e="$edge" "\$3 > 0 && \$1 >= e { found = 1 } END { exit !found }"'
# A key pressed just after the screens changed can get lost on GNOME.
until_so "the file window is still there" eval 'key Escape; sleep 1; ! file_window'
pic unplugged
look Settings # partly behind the editor now: a click brings it forward
go $((X + W - 90)) $((Y + 28))
click
want "Open Projects In"
go $((X + W - 30)) $((Y + 28))
click
until_so "Settings is still there" many 1
to 20
want "Effect Controls" 60 50 400 90
painted
menu one

step "and plugged in again"
both
to $((edge + 10))
want "Effect Controls" 60 50 400 90
painted
menu both

key Control_L q
quits
step ""
echo WHOLE
