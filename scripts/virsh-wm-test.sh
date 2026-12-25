#!/usr/bin/env bash
# Tier 3 graphical test: boot the Void rootfs with runix as PID 1, start a
# Wayland compositor, verify it renders, and tear the transient domain down.
#
# Compositors:
#   sway (default): software rendering (wlroots pixman renderer) on a 2D
#       virtio-gpu; the screenshot is taken from QEMU via `virsh screenshot`.
#   niri: GL rendering via virtio-gpu-gl + virgl. QEMU's screendump cannot
#       read a virgl scanout, so a oneshot service runs `grim` inside the
#       compositor session and prints the PNG as base64 to its captured log,
#       which this script decodes into the screenshot file.
#
# Requires:
#   scripts/build-musl.sh
#   ENABLE_WM=1 WM_COMPOSITOR=sway scripts/build-rootfs.sh target/rootfs-sway.qcow2
#   ENABLE_WM=1 WM_COMPOSITOR=niri scripts/build-rootfs.sh target/rootfs-wm.qcow2
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KERNEL="${KERNEL:-/boot/vmlinuz-$(uname -r)}"
COMPOSITOR="${COMPOSITOR:-sway}"

case "$COMPOSITOR" in
    sway)
        DEFAULT_IMAGE="$ROOT_DIR/target/rootfs-sway.qcow2"
        DEFAULT_SCREENSHOT="$ROOT_DIR/target/runix-wm-sway.png"
        EXPECTED_UNITS=8
        ;;
    niri)
        DEFAULT_IMAGE="$ROOT_DIR/target/rootfs-wm.qcow2"
        DEFAULT_SCREENSHOT="$ROOT_DIR/target/runix-wm-niri.png"
        EXPECTED_UNITS=9
        ;;
    *)
        echo "error: COMPOSITOR must be 'sway' or 'niri'" >&2
        exit 2
        ;;
esac

ROOTFS_IMAGE="${ROOTFS_IMAGE:-$DEFAULT_IMAGE}"
DOMAIN="${DOMAIN:-runix-wm-${COMPOSITOR}-test}"
SERIAL_LOG="${SERIAL_LOG:-$ROOT_DIR/target/runix-wm-${COMPOSITOR}-serial.log}"
SCREENSHOT="${SCREENSHOT:-$DEFAULT_SCREENSHOT}"
OVERLAY="${OVERLAY:-$ROOT_DIR/target/runix-wm-test-${COMPOSITOR}-overlay.qcow2}"
TIMEOUT="${TIMEOUT:-60}"

if [ ! -r "$KERNEL" ]; then
    echo "error: kernel image not readable: $KERNEL" >&2
    exit 1
fi
if [ ! -f "$ROOTFS_IMAGE" ]; then
    echo "error: rootfs image not found: $ROOTFS_IMAGE" >&2
    echo "hint:  ENABLE_WM=1 WM_COMPOSITOR=$COMPOSITOR scripts/build-rootfs.sh $ROOTFS_IMAGE" >&2
    exit 1
fi
if virsh dominfo "$DOMAIN" >/dev/null 2>&1; then
    echo "error: libvirt domain '$DOMAIN' already exists" >&2
    exit 1
fi

rm -f "$OVERLAY"
qemu-img create -q -f qcow2 -F qcow2 -b "$(realpath "$ROOTFS_IMAGE")" "$OVERLAY"

XML="$(mktemp "${TMPDIR:-/tmp}/runix-wm-domain.XXXXXX.xml")"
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
  <memory unit='MiB'>1024</memory>
  <vcpu>2</vcpu>
  <os>
    <type arch='x86_64' machine='q35'>hvm</type>
    <kernel>$KERNEL</kernel>
    <cmdline>root=/dev/vda rw init=/sbin/runix console=ttyS0 panic=1</cmdline>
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
echo "== booting $DOMAIN (compositor=$COMPOSITOR, kernel $KERNEL, rootfs $ROOTFS_IMAGE)"
virsh create "$XML"

# Wait until the compositor was started (or timeout).
deadline=$((SECONDS + TIMEOUT))
until grep -qa "started ${COMPOSITOR}.service (pid " "$SERIAL_LOG" 2>/dev/null; do
    if [ "$SECONDS" -ge "$deadline" ]; then
        echo "error: ${COMPOSITOR} did not start within ${TIMEOUT}s" >&2
        grep -aE '^(runix:|ROOTFS_TEST:)' "$SERIAL_LOG" >&2 || true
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
    echo "== sway started; waiting for it to render"
    sleep 5
    echo "== taking screenshot"
    virsh screenshot "$DOMAIN" "$SCREENSHOT"
    cleanup
    for _ in $(seq 1 30); do
        virsh dominfo "$DOMAIN" >/dev/null 2>&1 || break
        sleep 0.1
    done
fi
trap - EXIT
rm -f "$XML"

echo "screenshot saved: $SCREENSHOT ($(stat -c%s "$SCREENSHOT" 2>/dev/null || echo 0) bytes)"

echo "== runix and compositor log lines (excerpt)"
grep -aE '^runix:' "$SERIAL_LOG" \
    | grep -aE 'cgroups active|control socket|loaded|started|drm\.service: crw|seatd|readiness|forging|forking|Created pixman|Virtual-1|NIRI_CAPTURE|exited with code' \
    | tail -60 || true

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
require "mounted /sys/fs/cgroup (cgroup2)"
require "mounted /dev/pts (devpts)"
require "mounted /dev/shm (tmpfs)"
require "cgroups active: /sys/fs/cgroup/runix"
require "loaded ${EXPECTED_UNITS} unit(s)"
require "started seatd.service (pid "
require "started drm.service (pid "
require "started ${COMPOSITOR}.service (pid "
require "renderD128"
require "started nginx.service (pid "
require "started sshd.service (pid "
require "sshd.service: readiness received (READY=1)"
require "started chronyd.service (pid "
require "chronyd.service: readiness received (READY=1)"
require "nginx.service: forking parent exited 0; main pid from PIDFile"

if [ "$COMPOSITOR" = "sway" ]; then
    require "sway.service: state starting -> running"
    require "Created pixman buffer"
else
    require "niri.service: state starting -> running"
    require "niri-capture.service: NIRI_CAPTURE: grim_rc=0"
    require "niri-capture.service: NIRI_CAPTURE: png_bytes="
fi

# The compositor should not be crash-looping.
if grep -qa "scheduling restart of ${COMPOSITOR}.service" "$SERIAL_LOG"; then
    echo "FAIL: ${COMPOSITOR}.service was restarted (crash loop)" >&2
    missing=1
else
    echo "PASS: ${COMPOSITOR}.service did not crash-loop"
fi

# Screenshot sanity: exists, is a PNG and is non-trivial.
if [ -s "$SCREENSHOT" ] && [ "$(stat -c%s "$SCREENSHOT")" -gt 10000 ] \
    && file "$SCREENSHOT" | grep -q "PNG image data"; then
    echo "PASS: screenshot $SCREENSHOT is a non-trivial PNG"
else
    echo "FAIL: screenshot missing, too small, or not a PNG" >&2
    missing=1
fi

if [ "$missing" -ne 0 ]; then
    echo "== WM TEST FAILED" >&2
    exit 1
fi
echo "== WM TEST PASSED ($COMPOSITOR)"
