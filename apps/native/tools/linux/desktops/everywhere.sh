#!/usr/bin/env bash
# What to run before a release: check.sh in its parts on every desktop,
# at 1, 1.25 and 2, and screens.sh on two screens. Ends with a table and with 1
# when a step broke; the picture of it is BROKEN.png in that run's folder.
#
#   PM_DESKTOPS=<folder> everywhere.sh <package> <project> <folder for pictures> [<only these, a regex>]
#
# PM_BESIDE runs at a time (2), each with up to 4 GB of memory and 6 cores.
set -uo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
export PM_APP=$1 PM_PROJECT=$2 only=${4:-.} here
out=$3
export out PM_LINUX_MOUNT="$PM_APP:$PM_PROJECT:$out${PM_LINUX_MOUNT:+:$PM_LINUX_MOUNT}"
export PM_MEM=4g PM_CPUS=6 PM_TIME=420
export PM_ENV="PM_APP PM_PROJECT PM_OUT PM_PART"
mkdir -p "$out"

one() { # <system> <desktop[-window manager]> <scale> <part>
  local name="$1-$2-$3-$4" card
  [[ $name =~ $only ]] || return 0
  export PM_OUT=$out/$name PM_LOG=$out/$name PM_SCALE=$3
  [[ $2 != *-* ]] || export PM_WM=${2#*-}
  PM_SCREEN=$(python3 -c "print(f'{round(1800 * $3)}x{round(1120 * $3)}')")
  export PM_SCREEN
  # KWin 6 draws on a card or not at all.
  [[ $1-$2 != fedora-kde ]] || export PM_CARD=1
  mkdir -p "$PM_OUT"
  if [[ $4 = screens ]]; then
    export PM_SCREENS=2 PM_SCREEN=1920x1200
    unset PM_SCALE
    "$here/run.sh" "$1" "${2%%-*}" "$here/screens.sh"
  else
    PM_PART=$4 "$here/run.sh" "$1" "${2%%-*}" "$here/check.sh"
  fi >"$PM_OUT/steps.txt" 2>&1
  if grep -qx WHOLE "$PM_OUT/steps.txt"; then echo "$name whole"; else
    echo "$name $(grep -m1 BROKEN "$PM_OUT/steps.txt" || echo "BROKEN: it didn't come to an end")"
  fi
}
export -f one
for desktop in "ubuntu gnome" "ubuntu kde" "ubuntu x11-xfwm4" "ubuntu x11-kwin_x11" "fedora gnome" "fedora kde"; do
  for part in window edges menus projects beside; do
    for scale in 1 1.25 2; do echo "$desktop $scale $part"; done
  done
  [[ $desktop = *x11* ]] || echo "$desktop 1 screens"
done | xargs -P "${PM_BESIDE:-2}" -L 1 bash -c 'one "$@"' - | tee "$out/table.txt"
! grep -q BROKEN "$out/table.txt"
