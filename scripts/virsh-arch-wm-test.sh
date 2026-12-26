#!/usr/bin/env bash
# Tier 3 graphical test on Arch Linux: boot the Arch desktop rootfs as PID 1
# under runix and verify an unprivileged Wayland compositor renders.
#
#   COMPOSITOR=sway (default):
#     sway + wlroots pixman renderer on a 2D virtio-gpu; screenshot taken from
#     QEMU via `virsh screenshot` (OCR-checked for RUNIX_WM_OK).
#
#   COMPOSITOR=niri:
#     niri + virgl renderer on virtio-vga-gl; QEMU screendump cannot read a GL
#     scanout, so niri-capture.service runs `grim` inside the session and the
#     PNG is base64-decoded from the captured log.
#
#   COMPOSITOR=xfce:
#     Xorg (modesetting + software glamor) on 2D virtio-gpu + XFCE session
#     started as the unprivileged arch user, with Artix elogind + polkit.
#     Screenshot taken via `virsh screenshot`.
#
# Requires:
#   WM_COMPOSITOR=sway scripts/build-arch-desktop.sh target/arch/runix-desktop-sway.qcow2
#   WM_COMPOSITOR=niri scripts/build-arch-desktop.sh target/arch/runix-desktop-niri.qcow2
#   WM_COMPOSITOR=xfce scripts/build-arch-desktop.sh target/arch/runix-desktop-xfce.qcow2
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KERNEL="${KERNEL:-/boot/vmlinuz-$(uname -r)}"
COMPOSITOR="${COMPOSITOR:-sway}"

case "$COMPOSITOR" in
    sway)
        DEFAULT_IMAGE="$ROOT_DIR/target/arch/runix-desktop-sway.qcow2"
        DEFAULT_OVERLAY="$ROOT_DIR/target/arch/runix-desktop-sway-overlay.qcow2"
        DEFAULT_SERIAL_LOG="$ROOT_DIR/target/runix-arch-wm-serial.log"
        DEFAULT_SCREENSHOT="$ROOT_DIR/target/runix-arch-wm.png"
        EXPECTED_UNITS=10
        ;;
    niri)
        DEFAULT_IMAGE="$ROOT_DIR/target/arch/runix-desktop-niri.qcow2"
        DEFAULT_OVERLAY="$ROOT_DIR/target/arch/runix-desktop-niri-overlay.qcow2"
        DEFAULT_SERIAL_LOG="$ROOT_DIR/target/runix-arch-niri-serial.log"
        DEFAULT_SCREENSHOT="$ROOT_DIR/target/runix-arch-niri.png"
        EXPECTED_UNITS=11
        ;;
    xfce)
        DEFAULT_IMAGE="$ROOT_DIR/target/arch/runix-desktop-xfce.qcow2"
        DEFAULT_OVERLAY="$ROOT_DIR/target/arch/runix-desktop-xfce-overlay.qcow2"
        DEFAULT_SERIAL_LOG="$ROOT_DIR/target/runix-arch-xfce-serial.log"
        DEFAULT_SCREENSHOT="$ROOT_DIR/target/runix-arch-xfce.png"
        EXPECTED_UNITS=11
        ;;
    *)
        echo "error: COMPOSITOR must be 'sway', 'niri' or 'xfce'" >&2
        exit 2
        ;;
esac

ROOTFS_IMAGE="${ROOTFS_IMAGE:-$DEFAULT_IMAGE}"
OVERLAY="${OVERLAY:-$DEFAULT_OVERLAY}"
DOMAIN="${DOMAIN:-runix-arch-${COMPOSITOR}-test}"
SERIAL_LOG="${SERIAL_LOG:-$DEFAULT_SERIAL_LOG}"
SCREENSHOT="${SCREENSHOT:-$DEFAULT_SCREENSHOT}"
TIMEOUT="${TIMEOUT:-60}"

if [ ! -r "$KERNEL" ]; then
    echo "error: kernel image not readable: $KERNEL" >&2
    exit 1
fi
if [ ! -f "$ROOTFS_IMAGE" ]; then
    echo "error: desktop rootfs image not found: $ROOTFS_IMAGE" >&2
    echo "hint:  WM_COMPOSITOR=$COMPOSITOR scripts/build-arch-desktop.sh $ROOTFS_IMAGE" >&2
    exit 1
fi
if virsh dominfo "$DOMAIN" >/dev/null 2>&1; then
    echo "error: libvirt domain '$DOMAIN' already exists" >&2
    exit 1
fi

rm -f "$OVERLAY"
qemu-img create -q -f qcow2 -F qcow2 -b "$(realpath "$ROOTFS_IMAGE")" "$OVERLAY"

XML="$(mktemp "${TMPDIR:-/tmp}/runix-arch-wm-domain.XXXXXX.xml")"
cleanup() {
    virsh destroy "$DOMAIN" >/dev/null 2>&1 || true
    for _ in $(seq 1 30); do
        virsh dominfo "$DOMAIN" >/dev/null 2>&1 || break
        sleep 0.1
    done
    rm -f "$OVERLAY"
}
trap 'cleanup; rm -f "$XML"' EXIT

if [ "$COMPOSITOR" = "niri" ]; then
    GRAPHICS_XML="<graphics type='spice' autoport='yes' listen='127.0.0.1'><gl enable='yes'/></graphics>"
    VIDEO_XML="<video><model type='virtio' heads='1' primary='yes'><acceleration accel3d='yes'/></model></video>"
else
    GRAPHICS_XML="<graphics type='spice' autoport='yes' listen='127.0.0.1'/>"
    VIDEO_XML="<video><model type='virtio' heads='1' primary='yes'/></video>"
fi

cat > "$XML" <<EOF
<domain type='kvm'>
  <name>$DOMAIN</name>
  <memory unit='MiB'>1536</memory>
  <vcpu>2</vcpu>
  <os>
    <type arch='x86_64' machine='q35'>hvm</type>
    <kernel>$KERNEL</kernel>
    <cmdline>root=/dev/vda rw init=/sbin/runix console=ttyS0 quiet loglevel=0 panic=1</cmdline>
  </os>
  <features>
    <acpi/>
  </features>
  <on_poweroff>destroy</on_poweroff>
  <on_reboot>destroy</on_reboot>
  <on_crash>destroy</on_crash>
  <devices>
    <disk type='file' device='disk'>
      <driver name='qemu' type='qcow2'/>
      <source file='$OVERLAY'/>
      <target dev='vda' bus='virtio'/>
    </disk>
    <serial type='pty'>
      <log file='$SERIAL_LOG' append='off'/>
      <target type='isa-serial' port='0'/>
    </serial>
    <console type='pty'>
      <target type='serial' port='0'/>
    </console>
    $GRAPHICS_XML
    $VIDEO_XML
    <input type='tablet' bus='usb'/>
  </devices>
</domain>
EOF

rm -f "$SERIAL_LOG" "$SCREENSHOT"
echo "== booting $DOMAIN (Arch desktop rootfs, compositor=$COMPOSITOR)"
virsh create "$XML"

deadline=$((SECONDS + TIMEOUT))
until grep -qa "started ${COMPOSITOR}.service (pid " "$SERIAL_LOG" 2>/dev/null; do
    if [ "$SECONDS" -ge "$deadline" ]; then
        echo "error: ${COMPOSITOR}.service did not start within ${TIMEOUT}s" >&2
        grep -aE '^runix:' "$SERIAL_LOG" >&2 || true
        exit 1
    fi
    sleep 0.2
done

if [ "$COMPOSITOR" = "niri" ]; then
    echo "== niri started; waiting for in-guest grim capture"
    deadline=$((SECONDS + TIMEOUT))
    until grep -qa "NIRI_CAPTURE_BASE64_END" "$SERIAL_LOG" 2>/dev/null; do
        if [ "$SECONDS" -ge "$deadline" ]; then
            echo "error: niri capture did not finish within ${TIMEOUT}s" >&2
            grep -aE '^runix:' "$SERIAL_LOG" >&2 || true
            exit 1
        fi
        sleep 0.2
    done
    cleanup
    trap 'rm -f "$XML"' EXIT
    python3 - "$SERIAL_LOG" "$SCREENSHOT" <<'PY'
import base64, sys
from pathlib import Path
log_path, out_path = sys.argv[1], sys.argv[2]
chunks = []
in_b64 = False
for line in Path(log_path).read_bytes().decode("utf-8", "replace").splitlines():
    if "NIRI_CAPTURE_BASE64_BEGIN" in line:
        in_b64 = True
        continue
    if "NIRI_CAPTURE_BASE64_END" in line:
        in_b64 = False
        continue
    if in_b64:
        marker = "niri-capture.service: "
        idx = line.find(marker)
        if idx >= 0:
            chunks.append(line[idx + len(marker):].strip())
data = base64.b64decode("".join(chunks))
if data[:8] != b"\x89PNG\r\n\x1a\n":
    raise SystemExit("decoded data is not a PNG")
Path(out_path).write_bytes(data)
print(f"decoded niri screenshot: {len(data)} bytes from {len(chunks)} base64 lines")
PY
else
    echo "== ${COMPOSITOR} started; waiting for the first frame"
    if [ "$COMPOSITOR" = "xfce" ]; then
        sleep 10
    else
        sleep 6
    fi
    echo "== taking screenshot"
    virsh screenshot "$DOMAIN" "$SCREENSHOT"
    cleanup
    trap 'rm -f "$XML"' EXIT
fi

echo "screenshot saved: $SCREENSHOT ($(stat -c%s "$SCREENSHOT" 2>/dev/null || echo 0) bytes)"

echo "== runix log lines (selected)"
grep -aE '^runix:' "$SERIAL_LOG" \
    | grep -aE 'cgroups active|control socket|loaded|started|drm-perms|control-socket|dbus-broker|seatd|elogind|polkit|xorg|xfce|readiness|Created pixman|Virtual-1|NIRI_CAPTURE|forking|scheduling restart|render node' \
    | tail -70 || true

missing=0
require() {
    local text="$1"
    if grep -qa -- "$text" "$SERIAL_LOG"; then
        echo "PASS: found '$text'"
    else
        echo "FAIL: missing '$text'" >&2
        missing=1
    fi
}

echo "== assertions"
require "mounted /proc (proc)"
require "mounted /sys (sysfs)"
require "mounted /run (tmpfs)"
require "mounted /sys/fs/cgroup (cgroup2)"
require "mounted /dev/pts (devpts)"
require "mounted /dev/shm (tmpfs)"
require "cgroups active: /sys/fs/cgroup/runix"
require "control socket listening: /run/runix/control.sock"
require "loaded ${EXPECTED_UNITS} unit(s)"
require "started user-runtime-dir.service (pid "
require "started dbus-broker.service (pid "
require "started control-socket-perms.service (pid "
require "started journald.service (pid "
require "started ${COMPOSITOR}.service (pid "
require "started sshdgenkeys.service (pid "
require "started sshd.service (pid "
require "sshd.service: readiness received (READY=1)"

if [ "$COMPOSITOR" = "xfce" ]; then
    require "started elogind.service (pid "
    require "started polkit.service (pid "
    require "started xorg.service (pid "
else
    require "started seatd.service (pid "
    require "started drm.service (pid "
    require "started drm-perms.service (pid "
    require "drm-perms.service: crw"
    require "renderD128"
    require "seatd.service: "
    require "${COMPOSITOR}.service: state starting -> running"
fi

if [ "$COMPOSITOR" = "sway" ]; then
    require "Created pixman buffer"
elif [ "$COMPOSITOR" = "niri" ]; then
    require "niri-capture.service: NIRI_CAPTURE: grim_rc=0"
    require "niri-capture.service: NIRI_CAPTURE: png_bytes="
    require "niri-capture.service: NIRI_CAPTURE: process pipewire=yes"
    require "niri-capture.service: NIRI_CAPTURE: process wireplumber=yes"
    require "niri-capture.service: NIRI_CAPTURE: process oo7-daemon=yes"
    require "niri-capture.service: NIRI_CAPTURE: process xdg-desktop-portal=yes"
else
    # xfce: wait for the X server log and the XFCE session
    require "xorg.service: "
    require "org.freedesktop.login1"
    require "org.freedesktop.PolicyKit1"
fi

if grep -qa "scheduling restart of ${COMPOSITOR}.service" "$SERIAL_LOG"; then
    echo "FAIL: ${COMPOSITOR}.service was restarted (crash loop)" >&2
    missing=1
else
    echo "PASS: ${COMPOSITOR}.service did not crash-loop"
fi

if [ "$COMPOSITOR" = "xfce" ]; then
    require "elogind.service: readiness received (READY=1)"
    if grep -qaE "scheduling restart of (elogind|polkit|dbus-broker|journald|xorg)\.service" "$SERIAL_LOG"; then
        echo "FAIL: a core XFCE/session service was restarted (crash loop)" >&2
        grep -aE "scheduling restart of (elogind|polkit|dbus-broker|journald|xorg)\.service" "$SERIAL_LOG" >&2
        missing=1
    else
        echo "PASS: elogind/polkit/dbus-broker/journald/xorg did not crash-loop"
    fi
fi

if grep -qa "failed to open PTY" "$SERIAL_LOG"; then
    echo "FAIL: terminal failed to open a PTY" >&2
    missing=1
else
    echo "PASS: no PTY errors"
fi

if [ -s "$SCREENSHOT" ] && [ "$(stat -c%s "$SCREENSHOT")" -gt 10000 ] \
    && file "$SCREENSHOT" | grep -q "PNG image data"; then
    echo "PASS: screenshot $SCREENSHOT is a non-trivial PNG"
else
    echo "FAIL: screenshot missing, too small, or not a PNG" >&2
    missing=1
fi

if [ "$COMPOSITOR" != "niri" ] && command -v tesseract >/dev/null 2>&1; then
    if tesseract "$SCREENSHOT" - 2>/dev/null | grep -Eq "RUNIX.?WM.?OK|runix init on Arch Linux"; then
        echo "PASS: OCR found RUNIX_WM_OK in the screenshot"
    else
        echo "FAIL: OCR did not detect RUNIX_WM_OK" >&2
        missing=1
    fi
fi

if [ "$missing" -ne 0 ]; then
    echo "== ARCH WM TEST FAILED" >&2
    exit 1
fi
echo "== ARCH WM TEST PASSED ($COMPOSITOR)"
