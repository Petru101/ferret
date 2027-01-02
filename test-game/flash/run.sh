#!/bin/sh
# A Flash movie in Adobe's player, hidden and muted, in a Wine prefix of its own (Flashpoint's
# own prefixes share the player's Flash saves), with the program renamed so that Ferret's saved
# values for the player's games stay apart. Run on the host.
#   run.sh start <name> <movie.swf> [player.exe] [WxH]   prints the process ID
#   run.sh stop <name>
FP=${FLASHPOINT:-$HOME/.local/share/lobby/flashpoint}; W=$FP/FPSoftware/Wine
P=${FLASH_PREFIX:-$HOME/.cache/ferret-flash-test}; here=$(cd "$(dirname "$0")/.." && pwd); HS=$here/hidden.sh
export WINEPREFIX=$P/prefix WINEDEBUG=-all WINEDLLOVERRIDES='winemenubuilder.exe,mscoree,mshtml=d'
case $1 in
start)
    name=$2 movie=$3 player=${4:-flashplayer_32_sa.exe} size=${5:-800x600}
    mkdir -p "$P/$name"; exe=fp-$name.exe
    cp "$FP/FPSoftware/Flash/$player" "$P/$name/$exe"; cp "$FP/FPSoftware/Flash/FlashpointProxy.exe" "$P/$name/"; [ "$movie" -ef "$P/$name/movie.swf" ] || cp "$movie" "$P/$name/movie.swf"
    pactl list short sinks | grep -q ferret-null || pactl load-module module-null-sink sink_name=ferret-null >/dev/null
    [ -d "$WINEPREFIX/drive_c/windows/system32" ] || env -u DISPLAY -u WAYLAND_DISPLAY LD_LIBRARY_PATH="$FP/Libraries/lib/x86_64-linux-gnu" sh -c '"$0/wine" wineboot -i; "$0/wineserver" -w' "$W/bin" >/dev/null 2>&1
    # One each: two players in one prefix on two displays crash each other.
    [ -d "$P/$name/prefix" ] || cp -a --reflink=auto "$WINEPREFIX" "$P/$name/prefix"; WINEPREFIX=$P/$name/prefix
    cd "$P/$name"
    ENV="WINEPREFIX=$WINEPREFIX WINEDEBUG=-all WINEDLLOVERRIDES=winemenubuilder.exe=d PULSE_SINK=ferret-null" \
        "$HS" start "flash-$name" "$size" -- env "LD_LIBRARY_PATH=$FP/Libraries/lib/x86_64-linux-gnu" "$W/bin/wine" "$exe" movie.swf >/dev/null
    i=0; until pid=$(pgrep -x "$(printf %.15s "$exe")"); do sleep 0.3; i=$((i + 1)); [ $i -lt 60 ] || { echo "not started" >&2; exit 1; }; done
    echo "$pid" | tail -n1 | tee "$P/$name/pid" ;;
stop) "$HS" stop "flash-$2" ;;
esac
