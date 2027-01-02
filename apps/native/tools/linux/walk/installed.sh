# The app as a person has it who installs it: the packed file, unpacked in an
# empty place, registered with the desktop and started from a project file, with
# nothing of a build around it, and removed from it again. Then the whole walk
# with that program.
#
#   run.sh env PACKAGE=<the packed file> PROJECT=<.pmv> desktop.sh walk/installed.sh      (see walk.sh)
unset LD_LIBRARY_PATH PM_FFMPEG_DIR PM_MEDIA_NATIVE_DIR OIDN_DIR POWERMOVE_FFMPEG
place=$(mktemp -d)
tar -xf "$PACKAGE" -C "$place" || exit 1
export APP=$place/Powermove
source "$(dirname "${BASH_SOURCE[0]}")/steps.sh"

step "registered with the desktop"
env -u DISPLAY -u WAYLAND_DISPLAY "$APP/install-desktop" >>"$LOG" 2>&1 || broken "install-desktop"
cp "$PROJECT" "$HOME/Project.pmv"
kind=$(gio info -a standard::content-type "$HOME/Project.pmv")
[[ $kind == *powermove* ]] || broken "the file is a ${kind##*: }"
step "a project file opens it"
gio open "$HOME/Project.pmv" >>"$LOG" 2>&1
if ! wait_window 30; then
  # A debug build goes only with a profile it is given.
  grep -q 'only with --profile' "$LOG" || broken "no window"
  start "$HOME/Project.pmv"
fi
program=$(pgrep -f "$APP/bin/powermove-native.bin" | head -1)
want 'Project|[0-9]:00' 40,40,1500,600
sleep 2
shot "$OUT/installed.png"
step "its libraries are its own or the system's"
foreign=$(grep -oE '/[^ ]+\.so[.0-9]*$' "/proc/$program/maps" | sort -u | grep -v "^$APP/\|^/usr/lib/\|^/lib/")
[[ -z $foreign ]] || broken "it uses $foreign"
grep -q "$APP/.*libOpenImageDenoise" "/proc/$program/maps" || broken "no denoiser of its own"
kill "$program"
wait "$program" 2>/dev/null
while [[ -e /proc/$program ]]; do sleep 0.2; done
step "removed, it leaves projects and settings"
mkdir -p "$HOME/.cursor"
printf '{"mcpServers":{"other":{"command":"x"},"powermove":{"command":"%s","args":["--powermove-mcp"]}}}' \
  "$APP/bin/powermove-native" >"$HOME/.cursor/mcp.json"
kept=$HOME/.local/share/com.zellzoi.powermove.native-beta
"$APP/install-desktop" --remove >>"$LOG" 2>&1 || broken "install-desktop --remove"
[[ -s $kept/session.json && ! -e $kept/shader-cache ]] || broken "the wrong things stayed in $kept"
grep -q other "$HOME/.cursor/mcp.json" || broken "an agent app lost its own settings"
# What the other programs remember of a project is theirs.
left=$(find "$HOME" -path "$kept" -prune -o -path "$HOME/Videos" -prune -o -iname '*powermove*' ! -name '.powermove-archive-*' -print
  grep -rIil powermove "$HOME" --exclude-dir="${kept##*/}" --exclude='*.pmv' --exclude=recently-used.xbel --exclude='.powermove-archive-*')
[[ -z $left ]] || broken "it left $left"
step ""
rm -rf "${empty:?}"
source "$here/walk.sh"
