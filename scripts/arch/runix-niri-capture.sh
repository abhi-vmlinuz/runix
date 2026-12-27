#!/bin/sh
# Capture the niri screen on Arch (unprivileged arch user, uid 1000) via
# wlr-screencopy (grim) and print the PNG as base64 through the captured hook log.
export XDG_RUNTIME_DIR=/run/user/1000
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
WAYLAND_SOCK="$(ls "$XDG_RUNTIME_DIR"/wayland-* 2>/dev/null | head -1)"
if [ -n "$WAYLAND_SOCK" ]; then
    export WAYLAND_DISPLAY="$(basename "$WAYLAND_SOCK")"
else
    export WAYLAND_DISPLAY=wayland-1
fi
NIRI_SOCKET="$(ls /run/user/1000/niri.wayland-*.sock 2>/dev/null | head -1)"
if [ -n "$NIRI_SOCKET" ]; then
    export NIRI_SOCKET
fi
SHOT="$XDG_RUNTIME_DIR/niri-screen.png"

sleep 7
echo "NIRI_CAPTURE: wayland_display=$WAYLAND_DISPLAY"
for name in pipewire wireplumber oo7-daemon xdg-desktop-portal xdg-desktop-portal-gtk; do
    if pgrep -f "$name" >/dev/null 2>&1; then
        echo "NIRI_CAPTURE: process $name=yes"
    else
        echo "NIRI_CAPTURE: process $name=no"
    fi
done
echo "NIRI_CAPTURE: outputs:"
/usr/sbin/niri msg --json outputs 2>&1 | head -c 600
echo
echo "NIRI_CAPTURE: windows:"
/usr/sbin/niri msg --json windows 2>&1 | head -c 600
echo
rm -f "$SHOT"
/usr/bin/grim "$SHOT" 2>&1
rc=$?
echo "NIRI_CAPTURE: grim_rc=$rc"
if [ -s "$SHOT" ]; then
    echo "NIRI_CAPTURE: png_bytes=$(wc -c < "$SHOT")"
    echo "NIRI_CAPTURE_BASE64_BEGIN"
    /usr/bin/base64 "$SHOT"
    echo "NIRI_CAPTURE_BASE64_END"
else
    echo "NIRI_CAPTURE: no screenshot file"
fi
