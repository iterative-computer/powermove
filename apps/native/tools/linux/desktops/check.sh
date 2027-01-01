# The app on one desktop, step by step: steps.sh looks at each.
#
#   PM_APP=<package> PM_PROJECT=<a project> PM_OUT=<folder> run.sh ubuntu kde check.sh
#
# PM_PART is the part to do, window, menus or projects, a minute or two each:
# they don't need each other and can run side by side. Without it, all three.
# PM_PROJECT has a picture with colours in its first frame.
source "$here/steps.sh"
"$PM_APP/install-desktop" >"$OUT/install.log" 2>&1
cp "${PM_PROJECT:?}" "$HOME/Documents/Promo.pmv"
# Settings > General > Open Projects In: Tabs.
mkdir -p "$HOME/profile/store"
echo '"tabs"' >"$HOME/profile/store/openProjectsIn.json"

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

step "start with a project"
start "$HOME/Documents/Promo.pmv"
want Promo 60 0 400 50
painted
quiet
pic start

for part in ${PM_PART:-window menus projects}; do "part_$part"; done

step "the × closes it, with no question"
point -26 26
quits
step ""
echo WHOLE
