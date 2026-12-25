#!/bin/sh
# Capture the niri screen via wlr-screencopy (grim) and print the PNG as
# base64 through the service's captured log. Used because QEMU's screendump
# cannot read a virtio-gpu-gl (virgl) scanout.
export XDG_RUNTIME_DIR=/run/user/0
export WAYLAND_DISPLAY=wayland-1
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

sleep 4
echo "NIRI_CAPTURE: outputs:"
/usr/sbin/niri msg --json outputs 2>&1 | head -c 600
echo
echo "NIRI_CAPTURE: windows:"
/usr/sbin/niri msg --json windows 2>&1 | head -c 600
echo
rm -f /run/niri-screen.png
/usr/sbin/grim /run/niri-screen.png 2>&1
rc=$?
echo "NIRI_CAPTURE: grim_rc=$rc"
if [ -s /run/niri-screen.png ]; then
    echo "NIRI_CAPTURE: png_bytes=$(wc -c < /run/niri-screen.png)"
    echo "NIRI_CAPTURE_BASE64_BEGIN"
    /usr/bin/base64 /run/niri-screen.png
    echo "NIRI_CAPTURE_BASE64_END"
else
    echo "NIRI_CAPTURE: no screenshot file"
fi
