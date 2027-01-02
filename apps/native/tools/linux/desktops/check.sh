# The app on one desktop, step by step: steps.sh looks at each.
#
#   PM_APP=<package> PM_PROJECT=<a project> PM_OUT=<folder> run.sh ubuntu kde check.sh
#
# PM_PART is the part to do, window, edges, menus, projects or beside, a minute or
# two each: they don't need each other and can run side by side. Without it, all.
# PM_PROJECT has a picture with colours in its first frame.
source "$here/steps.sh"
env -u DISPLAY -u WAYLAND_DISPLAY "$PM_APP/install-desktop" >"$OUT/install.log" 2>&1
cp "${PM_PROJECT:?}" "$HOME/Documents/Promo.pmv"
# Settings > General > Open Projects In: Tabs.
mkdir -p "$HOME/profile/store"
[[ ${PM_PART:-} =~ ^(beside|edges)$ ]] || echo '"tabs"' >"$HOME/profile/store/openProjectsIn.json"

part_window() {
  step "move it by its title"
  look; x=$X y=$Y
  pull 300 26 60 40
  until_so "it didn't come along" stands $((x + 60)) $((y + 40))

  step "make it smaller at its corner"
  look; w=$W h=$H
  pull -1 -1 -60 -40
  # Not to the point: a busy window manager begins late.
  until_so "it has another size" sized $((w - 60)) $((h - 40)) 20
  until_so "it doesn't come to rest" rests
  w=$W h=$H
  painted

  step "double click on its title, and again"
  twice 300 26
  until_so "it doesn't fill the screen" eval 'look && ((W >= wide_points - 90 && H >= high_points - 90))'
  painted
  pic filled
  twice 300 26
  until_so "it isn't as it was" sized $w $h

  step "the whole screen, and back"
  key F11
  until_so "it isn't on the whole screen" sized $wide_points $high_points
  key F11
  until_so "it isn't as it was" sized $w $h

  # Xfce and Openbox put no window to the side.
  if [[ ! ${PM_WM:-} =~ ^(xfwm4|openbox)$ ]]; then
    step "to the left side, and off it"
    # To the middle of it: KDE gives a quarter near a corner.
    look
    pull 300 26 $((-X - 300)) $((high_points / 2 - Y - 26))
    until_so "it isn't half the screen" eval 'look && ((X <= 80 && W < wide_points * 6 / 10 && H >= high_points - 90))'
    pull 300 26 200 120
    until_so "it isn't as it was" sized $w $h
  fi


  step "dark and light follow the desktop"
  setting dark
  until_so "it isn't dark" shade '<' 90
  pic dark
  setting light
  until_so "it isn't light" shade '>' 180

  step "the desktop's place for the buttons"
  buttons_left
  sleep 2
  point 20 26
  until_so "the first place isn't minimise" many 0
  front "$APP"
  until_so "it doesn't come back" many 1
  buttons_right
  sleep 2
}

part_menus() {
  step "the menu and one inside it"
  point 26 26
  want Playback 0 30 250 400
  point 50 88 only
  want "New Window" 200 30 600 700
  pic menu
  key Escape
  key Escape
  gone Playback 0 30 250 400

  step "a menu of the timeline"
  point 700 -100 right
  want "Set Work Area Start"
  pic context
  key Escape
  gone "Set Work Area Start"

  step "a menu of the tab"
  point 104 26 right
  want "Close Tab"
  pic tab
  key Escape
  gone "Close Tab"

  step "Settings, and a search there"
  key Control_L comma
  until_so "no Settings window" look Settings
  want General 0 0 220 -1
  want "Open Projects In"
  pic settings
  point 90 24
  sleep 0.5
  type "interface motion"
  want "Interface Motion" 180 0 -1 -1
  gone "Open Projects In"
  pic search
  key Control_L w
  until_so "Settings is still there" many 1

  step "the desktop's own window to open a file"
  key Control_L o
  until_so "no file window" file_window
  want "Cancel|Open"
  pic open
  key Escape
  until_so "the file window is still there" eval '! file_window'

  step "the clipboard, out and in"
  front "$APP"
  on "Search project" 0 60 300 140
  type dusk
  want "Dusk plate" 0 130 300 300
  gone Compositions 0 130 300 300
  key Control_L a
  key Control_L c
  until_so "the clipboard has other words" eval '[[ $(clipboard) = dusk ]]'
  key BackSpace
  want Compositions 0 130 300 300
  to_clipboard Promo
  key Control_L v
  gone Dusk 0 130 300 300
  key Control_L a
  key BackSpace
  want Compositions 0 130 300 300
}

part_projects() {
  step "two more files, opened as the desktop does it, as tabs"
  for name in Trailer Teaser; do
    cp "$PM_PROJECT" "$HOME/Documents/$name.pmv"
    "$PM_APP/bin/powermove-native" --profile "$HOME/profile" "$HOME/Documents/$name.pmv" >>"$LOG" 2>&1
    want $name 60 0 600 50
  done
  until_so "the desktop lists more than one window" many 1
  painted
  pic tabs

  step "a new project, and closed again"
  key Control_L Alt_L n
  want "Frame Rate"
  key Control_L a
  type Sketch
  sleep 0.5
  key Return
  want Sketch 60 0 600 50
  sleep 1
  key Control_L w
  gone Sketch 60 0 600 50

  step "a tab pulled off is a window of its own"
  want Teaser 60 0 600 50
  look
  pull $((${place% *} - X)) 26 -40 260
  until_so "there aren't two windows" many 2
  pic torn
  key Control_L w
  until_so "there aren't two tabs" many 1

  step "open it again, quit, and start: the three are tabs again"
  "$PM_APP/bin/powermove-native" --profile "$HOME/profile" "$HOME/Documents/Teaser.pmv" >>"$LOG" 2>&1
  want Teaser 60 0 600 50
  key Control_L q
  quits
  start
  for name in Promo Trailer Teaser; do want $name 60 0 600 50; done
  until_so "the desktop lists more than one window" many 1
  painted
  pic again
}

raise() { look "$1"; go $((X + 300)) $((Y + 26)); sleep 0.2; click; sleep 0.8; } # by its title bar
# The windows beside the editors, with each project in a window of its own.
part_beside() {
  rm -f "$HOME/profile/store/openProjectsIn.json"
  place "$APP" 300 150
  until_so "it isn't off the screen's middle" eval 'look && ((X >= 290 && Y >= 140))'

  step "Settings opens over the middle of the editor, which stays usable"
  key Control_L comma
  until_so "no Settings window" look Settings
  want "Open Projects In"
  until_so "it isn't over the editor" over Settings Promo
  pic settings
  look Promo
  go $((X + 26)) $((Y + 26))
  sleep 0.2
  click
  sleep 1
  go $((X + 50)) $((Y + 88))
  want "New Window"
  want "Open Projects In"
  pic usable
  key Escape
  key Escape
  hold Control_L comma
  until_so "it doesn't get the keyboard" eval 'look Settings && [[ $STATE = *focus=true* ]]'
  until_so "there aren't the editor and one Settings window" many 2

  step "asked for from a second window, it opens over that one"
  raise Promo
  key Control_L Shift_L n
  until_so "no second window" look Home
  sleep 1
  raise Home
  pull 300 26 -200 40
  key Control_L comma
  until_so "it isn't over the second" over Settings Home
  want "Open Projects In"
  until_so "there aren't two editors and one Settings window" many 3
  pic second

  step "it goes with the window it belongs to"
  raise Home
  key Control_L Shift_L w
  until_so "there is more than the first editor" many 1

  step "Background Tasks opens over the middle, and there is one"
  key Control_L 9
  until_so "no Background Tasks" look "Background Tasks"
  want "No Background Tasks"
  until_so "it isn't over the editor" over "Background Tasks" Promo
  pic tasks
  key Control_L w
  until_so "it is still there" many 1
}

# So many points outside the window in front: -1 is its left or top side, 1 the
# other, 0 the middle between them.
outside() { # <side across> <side down> <points>
  look
  PX=$((X + ($1 + 1) * W / 2 + $1 * $3)) PY=$((Y + ($2 + 1) * H / 2 + $2 * $3))
  go $PX $PY
  sleep 0.3
}
has_keyboard() { look "$1" && [[ $STATE = *focus=true* ]]; }
part_edges() {
  rm -f "$HOME/profile/store/openProjectsIn.json"
  local side across down x y w h by=-40
  place "$APP" 200 60
  until_so "it doesn't come to rest" rests
  for side in "-1 0" "1 0" "0 -1" "0 1" "-1 -1" "1 -1" "-1 1" "1 1"; do
    step "resize it from just outside, at $side"
    read -r across down <<<"$side"
    outside $across $down 7
    x=$X y=$Y w=$W h=$H
    drag $((across * by)) $((down * by))
    until_so "it has another size" sized $((w + by * across * across)) $((h + by * down * down)) 8
    until_so "another side moved" stands $((x - (across < 0) * by)) $((y - (down < 0) * by))
    by=$((-by))
  done

  step "further out a click is for the window behind"
  # Room beside it for the other.
  pull -1 -1 -300 0
  until_so "it doesn't come to rest" rests
  key Control_L Shift_L n
  until_so "no second window" look Home
  until_so "it doesn't come to rest" rests
  pull -1 -1 -500 -300
  until_so "it doesn't come to rest" rests
  for side in "1 0" "0 -1" "0 1" "-1 0"; do
    look Promo
    x=$X y=$Y w=$W
    # A piece of it stays beside the one behind, to get it back by.
    look Home
    if [[ $side = "-1 0" ]]; then across=$((x + w + 100 - X - W)); else across=$((x - 100 - X)); fi
    pull 300 26 $across $((y + 150 - Y))
    until_so "it doesn't come to rest" rests
    until_so "Home isn't in front" has_keyboard Home
    # shellcheck disable=SC2086
    outside $side 7
    click
    sleep 1
    has_keyboard Home || broken "at $side, the edge isn't the window's"
    pic "beside"
    # shellcheck disable=SC2086
    outside $side 16
    click
    until_so "at $side, the one behind doesn't come forward" has_keyboard Promo
    look Home
    if [[ $side = "-1 0" ]]; then go $((X + W - 50)) $((Y + H / 2)); else go $((X + 50)) $((Y + H / 2)); fi
    sleep 0.2
    click
    until_so "Home doesn't come back" has_keyboard Home
  done
  key Control_L Shift_L w
  until_so "there is more than the first" many 1

  step "nothing to take it by when it fills the screen"
  twice 300 26
  until_so "it doesn't fill the screen" eval 'look && ((W >= wide_points - 90 && H >= high_points - 90))'
  until_so "it doesn't come to rest" rests
  w=$W h=$H
  pull 1 400 80 0
  sleep 1
  sized $w $h || broken "it has another size"
  point 26 26
  want Playback 0 30 250 400
  key Escape
  twice 300 26
  until_so "it still fills the screen" eval 'look && ((H < high_points - 90))'

  if [[ ! ${PM_WM:-} =~ ^(xfwm4|openbox)$ ]]; then
    step "half the screen, resized at its free side"
    look
    pull 300 26 $((-X - 300)) $((high_points / 2 - Y - 26))
    until_so "it isn't half the screen" eval 'look && ((X <= 80 && W < wide_points * 6 / 10 && H >= high_points - 90))'
    until_so "it doesn't come to rest" rests
    w=$W h=$H
    outside 1 0 7
    drag 120 0
    until_so "it has another size" sized $((w + 120)) $h 12
    pic half
  fi
}

step "start with a project"
start "$HOME/Documents/Promo.pmv"
want Promo 60 0 400 50
painted
quiet
pic start

for part in ${PM_PART:-window menus projects beside edges}; do "part_$part"; done

step "the × closes it, with no question"
point -26 26
quits
step ""
echo WHOLE
