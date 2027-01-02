# The whole way a person goes through the editor, in an empty home folder: a new
# project, a video with sound and a picture, edits with undo, play, save, open
# again, export, two crashes, and every answer to "Save changes?". It ends with
# WHOLE, or at the first step that doesn't show what it should.
#
#   run.sh env APP=<folder> desktop.sh walk/walk.sh      (PM_LINUX_IMAGE=powermove-linux-walk)
#
#   APP      the folder with the built programs, or an unpacked package
#   OUT      the folder for its pictures, the export and the app's log
#   PROJECT  a project to open in place of the new one, with
#   LAYER    a layer in it that begins at 0,
#   GRAB     a point of the viewer where that layer can be pulled, and
#   SIZE     its width and height, 1280,720, and
#   PICTURE  a piece of the viewer where it has a colour, "660,360 160x40"
#   SILENT=1 where the app runs there is no sound device: it says so and plays
#   QUICK=1  without video, sound and export: what software drawing can do
#
# PM_SCREEN and PM_SCALE are desktop.sh's: 2400x1500 at 1.5 is the same walk.
source "$(dirname "${BASH_SOURCE[0]}")/steps.sh"
PANEL=50,200,335,500 ROWS=50,600,430,700 STATUS=40,910,700,940 TITLE=40,45,400,80 TABS=90,45,620,85
LAYER_NAME=1150,120,1400,160 LABELS=1150,160,1275,460 ASKED=400,300,1150,700 SHEET=440,90,1080,760
LAYER=${LAYER:-card} GRAB=${GRAB:-700 320} SIZE=${SIZE:-1920,1080}

figure() { # <label>: the box of its first field, and `row` is its height
  want "$1" "$LABELS"
  row=${at#* }
  box=1275,$((row - 10)),1370,$((row + 10))
}
rotate() {
  figure Rotation
  enter 1330 "$row" "$1"
  want "^$1\\b" "$box"
}
turned() { # the layer's rotation is this
  # The pointer may stand on the words.
  move 740 800
  on "$LAYER" "$ROWS"
  figure Rotation
  want "^$1\\b" "$box"
}
ask() {
  point 1454 66
  want "Don.?t Save" "$ASKED"
}

# The words on the coloured button aren't always read: the other two stand in a
# row with Don't Save.
answer() { # dont|cancel|save
  want "Don.?t Save" "$ASKED"
  local x=${at% *} y=${at#* }
  case $1 in
    cancel) x=$((x + 94)) ;;
    save) x=$((x + 182)) ;;
  esac
  point "$x" "$y"
  gone "Don.?t Save" "$ASKED"
}

step "start"
if [[ -z ${QUICK:-} && -z ${PROJECT:-} ]]; then
  # A sound server of its own, whose only output is recorded.
  pipewire >"$OUT/sound.log" 2>&1 &
  sleep 0.4
  wireplumber >>"$OUT/sound.log" 2>&1 &
  pipewire-pulse >>"$OUT/sound.log" 2>&1 &
  sleep 1.2
  pactl load-module module-null-sink sink_name=Walk rate=48000 channels=2 >/dev/null
  pactl set-default-sink Walk
fi
if [[ -n ${PROJECT:-} ]]; then
  file=$HOME/${PROJECT##*/}
  cp "$PROJECT" "$file"
  chmod 600 "$file"
  start "$file"
  want "$LAYER" "$ROWS"
  sleep 1
  pic opened
else
  start
  want 'Recents'
  pic home
  step "New Project"
  on 'New Project'
  want 'Frame Rate'
  pic new
  key -M ctrl a -m ctrl
  type "First walk"
  sleep 0.3
  key Return
  want 'This composition is empty'
  want 'First walk' "$TITLE"
  if [[ -z ${QUICK:-} ]]; then
    step "import a video with sound"
    ffmpeg -v error -f lavfi -i testsrc2=size=1280x720:rate=30 -f lavfi -i 'aevalsrc=0.4*sin(2*PI*440*t)|0.4*sin(2*PI*880*t):s=48000' \
      -t 5 -c:v libx264 -pix_fmt yuv420p -c:a aac "$HOME/tones.mp4"
    import "$HOME/tones.mp4"
    want 'tones' "$PANEL"
    want 'tones' "$ROWS"
  fi
  step "import a picture"
  ffmpeg -v error -f lavfi -i testsrc2=size=640x360 -frames:v 1 "$HOME/card.png"
  import "$HOME/card.png"
  want 'card.png' "$PANEL"
  want 'card' "$ROWS"
  pic imported
  if [[ -z ${QUICK:-} && (-n ${POWERMOVE_FFMPEG:-} || -x ${PROGRAM%/*}/ffmpeg) ]]; then
    step "both have their thumbnail"
    for name in tones card; do
      want "$name" "$PANEL"
      coloured "82,$((${at#* } - 10)) 36x20"
    done
    pic thumbnails
  fi
fi

step "the picture is there"
# A first start makes the programs that draw it: in software that takes a while.
WAIT=90 coloured "${PICTURE:-660,360 160x40}"
pic picture

step "a selected layer fills Properties"
on "$LAYER" "$ROWS"
want "$LAYER" "$LAYER_NAME"
figure Position
was=$("$here/see.py" "$empty/seen.png" "" "$box" | grep -oE '[0-9.]+' | tail -1)
pic selected
step "move a layer in the viewer"
# shellcheck disable=SC2086
move $GRAB
sleep 0.3
pull 80 40
move 740 800
gone "\\b$was\\b" "$box"
pic viewer
step "undo and redo it"
undo
want "\\b$was\\b" "$box"
redo
gone "\\b$was\\b" "$box"
step "move a layer in the timeline"
want "$LAYER" "$ROWS"
line=${at#* }
left="445,$((line - 6)) 60x12"
stood=$(grab "$left")
move 600 "$line"
sleep 0.3
pull 135 0
move 740 800
turns not "$stood" "$left"
sleep 0.5
moved=$(grab "$left")
pic timeline
step "undo and redo it there"
undo
turns is "$stood" "$left"
redo
turns is "$moved" "$left"
step "change a property"
rotate 25
pic property
step "undo and redo that"
undo
gone "^25\\b" "$box"
redo
want "^25\\b" "$box"

if [[ -z ${QUICK:-} ]]; then
  step "play"
  move 740 800
  key Home
  want '00:00:00:00' 90,570,190,592
  sleep 0.5
  seen="600,250 300x150"
  first=$(grab "$seen")
  if [[ -z ${PROJECT:-} ]]; then
    parec --latency-msec=50 -d Walk.monitor --format=s16le --rate=48000 --channels=2 >"$OUT/played.raw" 2>/dev/null &
    recorder=$!
    sleep 0.5
  fi
  key space
  sleep 1
  [[ -z ${SILENT:-} ]] || want 'No sound device' "$STATUS"
  sleep 1
  second=$(grab "$seen")
  pic playing
  sleep 4
  key space
  sleep 0.5
  [[ $first != "$second" ]] || broken "the picture stands still"
  ! find_words '00:00:00:00' 90,570,190,592 >/dev/null || broken "the time stands still"
  if [[ -n ${SILENT:-} ]]; then
    step "no sound device: it says so and plays in silence"
  elif [[ -z ${PROJECT:-} ]]; then
    step "the sound of it"
    kill "$recorder"
    heard=$("$here/hear.py" "$OUT/played.raw")
    echo "$heard"
    [[ $heard == 5*" 0 silent"*"left 440 Hz, right 880 Hz" ]] || broken "that isn't the clip's"
  fi
fi

step "save"
key -M ctrl s -m ctrl
if [[ -z ${PROJECT:-} ]]; then
  want 'Name'
  sleep 0.5
  pic save
  choose
fi
want 'Saved' "$STATUS"
gone 'Edited' "$TITLE"
file=$(find "$HOME" -name '*.pmv' -size +0)
[[ -n $file ]] || broken "no file"
step "quit, without a question"
key -M ctrl q -m ctrl
quits
step "open it again"
start "$file"
turned 25
pic again

if [[ -z ${QUICK:-} ]]; then
  step "the Export sheet"
  point 1340 66
  want 'H.264' "$SHEET"
  # Until the encoder is checked, Return does nothing.
  want '[0-9]+ frames' "$SHEET"
  pic sheet
  step "export"
  key Return
  want 'Name'
  sleep 0.5
  choose
  # It writes a hidden file first and names it when it is whole.
  until=$((SECONDS + 90))
  until film=$(find "$HOME" -name '[!.]*.mp4' ! -name tones.mp4 -size +0) && [[ -n $film ]]; do
    ((SECONDS < until)) || broken "no file"
    sleep 0.3
  done
  sleep 1.5
  pic exported
  mv "$film" "$OUT/export.mp4"
  step "the exported file"
  ffprobe -v error -show_entries format=duration:stream=codec_name,profile,width,height,pix_fmt,r_frame_rate,nb_frames,color_space,sample_rate,channels \
    -of compact "$OUT/export.mp4"
  ffprobe -v error -show_entries stream=codec_name,width,height -of csv=p=0 "$OUT/export.mp4" | grep -q "h264,$SIZE" || broken "not H.264 in $SIZE"
  ffmpeg -v error -i "$OUT/export.mp4" -f null - 2>&1 | grep . && broken "it doesn't decode whole"
  ffmpeg -v error -y -ss 2.5 -i "$OUT/export.mp4" -frames:v 1 "$OUT/export-2.5.png"
  if [[ -z ${PROJECT:-} ]]; then
    ffmpeg -v error -y -i "$OUT/export.mp4" -vn -f s16le -ar 48000 -ac 2 "$OUT/export.raw"
    heard=$("$here/hear.py" "$OUT/export.raw")
    echo "$heard"
    [[ $heard == *"left 440 Hz, right 880 Hz" ]] || broken "its sound isn't the clip's"
  fi
  key Escape
  sleep 1
fi

step "a crash keeps what wasn't saved"
saved=$(md5sum <"$file")
turned 25
rotate 20
sleep 3
killed
start "$file"
want 'Powermove quit'
pic crash
key Return
want 'Edited' "$TITLE"
turned 20
pic recovered

# The file named at the start is the last of three tabs, and another was in
# front: its tab is still to come back when the file wants to open.
step "a crash with three tabs, and the last one's file named at the start"
key -M ctrl s -m ctrl
want 'Saved' "$STATUS"
saved=$(md5sum <"$file")
key -M ctrl q -m ctrl
quits
for name in One Two; do
  first=$("$here/renamed.py" "$file" "${file%/*}/$name.pmv") || broken "no copy called $name"
done
tabs_are() { # <name...>: these in this order, and one window
  pic "$1"
  shift
  local seen
  seen=$("$here/see.py" "$OUT/$(printf %02d $count)-"*.png "" "$TABS" | sort -n | grep -oE "One|Two|$first" | paste -sd,)
  [[ $seen == "$(IFS=,; echo "$*")" ]] || broken "the tabs are $seen"
  [[ $(swaymsg -t get_tree | grep -c '"pid": '"$program,") == 1 ]] || broken "more than one window"
}
mkdir -p "$empty/profile/store"
echo '"tabs"' >"$empty/profile/store/openProjectsIn.json"
start "${file%/*}/One.pmv"
want One "$TABS"
sleep 2
"$PROGRAM" --profile "$empty/profile" "${file%/*}/Two.pmv" >>"$LOG" 2>&1
want Two "$TABS"
sleep 2
turned 20
rotate 15
on One "$TABS"
sleep 2
turned 20
sleep 3
tabs_are three-tabs "$first" One Two
killed
start "${file%/*}/Two.pmv"
want 'Powermove quit'
pic crash-tabs
key Return
gone 'Powermove quit'
sleep 5
want One "$TABS"
turned 15
tabs_are recovered-tabs "$first" One Two
key -M ctrl s -m ctrl
want 'Saved' "$STATUS"
for name in Two One; do
  on "$name" "$TABS"
  sleep 1
  key -M ctrl w -m ctrl
  gone "$name" "$TABS"
done
turned 20
rotate 15

step "the last window's close button asks"
ask
pic asked
step "Cancel stays"
answer cancel
sleep 2
runs || broken "it went"
turned 15
step "a save that fails stays"
folder=$(dirname "$file")
chmod 500 "$folder"
chmod 400 "$file"
ask
answer save
sleep 3
pic failed
runs || broken "it went"
[[ $(md5sum <"$file") == "$saved" ]] || broken "the file changed"
chmod 700 "$folder"
chmod 600 "$file"
key Escape
sleep 0.5
turned 15
step "Save quits, with the change in the file"
ask
answer save
quits
[[ $(md5sum <"$file") != "$saved" ]] || broken "the file is as it was"
saved=$(md5sum <"$file")
start "$file"
turned 15
step "Don't Save quits, and the file stays as it was"
rotate 33
ask
answer dont
quits
[[ $(md5sum <"$file") == "$saved" ]] || broken "the file changed"
start "$file"
turned 15
pic last
key -M ctrl q -m ctrl
quits
step ""
echo WHOLE
