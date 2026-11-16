#!/bin/sh
# Runs a game in a headless gamescope, out of the player's way: nothing shows on the desktop,
# keys go in through gamescope's own X display, frames come out of its PipeWire node (which
# Ferret reads with FERRET_PIPEWIRE_NODE, see live.sh). Run on the host.
#   hidden.sh start <name> [WxH] -- <command...>   start in the current folder (environment
#                                                   variables to pass: ENV="A=1 B=2")
#   hidden.sh node <name>            the PipeWire node with the game's picture
#   hidden.sh key <name> <key>...    xdotool keys (Return, Escape, Down, w, ctrl+s...)
#   hidden.sh hold <name> <key> <s>  hold a key for s seconds
#   hidden.sh click <name> <x> <y> [button] [s]   click at a spot of the game's picture
#                                                  (held down for s seconds)
#   hidden.sh drag <name> <x1> <y1> <x2> <y2>   drag with the left button (a window as big as
#                                                the picture)
#   hidden.sh shot <name> <out.png>  save the current frame
#   hidden.sh stop <name>
# The mouse works for Wine/Proton games (they take the X pointer's position); native games
# that read relative mouse motion (Lumencraft, Godot/SDL) ignore it: use their keyboard.
set -eu
unit="hidden-${2:-}"
gamescope_pid() { systemctl --user show -p MainPID --value "$unit"; }
display() {
    # Never the desktop's: with the unit gone MainPID is 0, and "pgrep -g 0" is this script's own
    # process group, whose DISPLAY is the desktop's (keys once went there); gamescope itself
    # also carries the desktop's DISPLAY, only its children have its own.
    gs=$(gamescope_pid)
    if [ -z "$gs" ] || [ "$gs" = 0 ]; then
        echo "$unit is not running" >&2
        exit 1
    fi
    for p in $(pgrep -P "$gs") $(pgrep -g "$gs"); do
        [ "$p" = "$gs" ] && continue
        d=$(tr '\0' '\n' < "/proc/$p/environ" 2>/dev/null | sed -n 's/^DISPLAY=//p')
        [ -n "$d" ] && [ "$d" != "${DISPLAY:-}" ] && [ "$d" != :0 ] && echo "$d" && return
    done
    echo "no display for $unit" >&2
    exit 1
}
node() { journalctl --user -u "$unit" --no-pager -o cat | sed -n 's/.*stream available on node ID: \([0-9]*\).*/\1/p' | tail -1; }
case ${1:-} in
start)
    size=1280x720
    shift 2
    [ "${1:-}" != "--" ] && size=$1 && shift
    shift
    w=${size%x*} h=${size#*x}
    set -- $(for e in ${ENV:-}; do printf -- '-E %s ' "$e"; done) gamescope --backend headless -W "$w" -H "$h" -w "$w" -h "$h" -- "$@"
    systemctl --user stop "$unit" 2>/dev/null || true
    systemd-run --user --quiet --collect -p NoNewPrivileges=yes --unit="$unit" --working-directory="$PWD" "$@"
    for _ in $(seq 1 40); do
        sleep 0.5
        [ -n "$(node)" ] && break
    done
    echo "started $unit: PipeWire node $(node)"
    ;;
node) node ;;
key)
    d=$(display)
    shift 2
    for k in "$@"; do
        DISPLAY=$d xdotool key "$k"
        sleep 0.3
    done
    ;;
hold)
    d=$(display)
    DISPLAY=$d xdotool keydown "$3"
    sleep "$4"
    DISPLAY=$d xdotool keyup "$3"
    ;;
click)
    d=$(display)
    # gamescope scales a smaller window up to fit the picture (Ruffle's 650x474): find the spot
    # in the window's own coordinates.
    screen=$(DISPLAY=$d xdotool getdisplaygeometry)
    win=$(for w in $(DISPLAY=$d xdotool search --onlyvisible --name .); do
        DISPLAY=$d xdotool getwindowgeometry --shell "$w" | sed -n 's/^WIDTH=//p; s/^HEIGHT=//p' | tr '\n' ' '; echo
    done | sort -n | tail -1)
    x=$(echo "$3 $4 $screen $win" | awk '{ W = $3; H = $4; w = $5 ? $5 : W; h = $6 ? $6 : H
        s = W / w < H / h ? W / w : H / h; printf "%d %d", ($1 - (W - w * s) / 2) / s, ($2 - (H - h * s) / 2) / s }')
    DISPLAY=$d xdotool mousemove ${x% *} ${x#* }
    sleep 0.2
    if [ -n "${6:-}" ]; then
        DISPLAY=$d xdotool mousedown "${5:-1}"
        sleep "$6"
        DISPLAY=$d xdotool mouseup "${5:-1}"
    else
        DISPLAY=$d xdotool click "${5:-1}"
    fi
    ;;
drag)
    # A drag in the window's own coordinates (a window as big as the picture), in small steps:
    # GTK starts a drag only after the pointer has moved a little with the button down.
    d=$(display)
    DISPLAY=$d xdotool mousemove "$3" "$4"
    sleep 0.3
    DISPLAY=$d xdotool mousedown 1
    for i in 1 2 3 4 5 6 7 8 9 10; do
        DISPLAY=$d xdotool mousemove $(( $3 + ($5 - $3) * i / 10 )) $(( $4 + ($6 - $4) * i / 10 ))
        sleep 0.15
    done
    sleep 0.3
    DISPLAY=$d xdotool mouseup 1
    ;;
shot)
    out=$(realpath -m "$3")
    timeout 10 gst-launch-1.0 -q pipewiresrc path="$(node)" num-buffers=2 keepalive-time=250 ! videoconvert ! pngenc snapshot=false ! multifilesink location="$out.%d" >/dev/null
    mv "$out.1" "$out" && rm -f "$out.0"
    echo "saved $out"
    ;;
stop)
    systemctl --user stop "$unit"
    echo "stopped $unit"
    ;;
*)
    sed -n '2,15p' "$0"
    exit 1
    ;;
esac
