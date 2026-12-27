#!/usr/bin/env bash
# Interactive Arch VM test: boots the Arch rootfs with getty on tty1, DHCP via
# QEMU user networking, and verifies login prompt, network, pacman sync, a real
# package install and runixctl poweroff from inside the guest.
#
# Requires:
#   WM_COMPOSITOR=interactive scripts/build-arch-desktop.sh target/arch/runix-desktop-interactive.qcow2
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# Prefer the Arch image's own kernel + initramfs (matching modules for Docker,
# networking, GPU, ...). scripts/build-arch-desktop.sh copies them to
# target/arch/boot/.
KERNEL="${KERNEL:-$ROOT_DIR/target/arch/boot/vmlinuz-linux}"
INITRD="${INITRD:-$ROOT_DIR/target/arch/boot/initramfs-linux.img}"
ROOTFS_IMAGE="${ROOTFS_IMAGE:-$ROOT_DIR/target/arch/runix-desktop-interactive.qcow2}"
OVERLAY="${OVERLAY:-$ROOT_DIR/target/arch/runix-desktop-interactive-overlay.qcow2}"
DOMAIN="${DOMAIN:-runix-arch-interactive-test}"
SERIAL_LOG="${SERIAL_LOG:-$ROOT_DIR/target/runix-arch-interactive-serial.log}"
LOGIN_SHOT="${LOGIN_SHOT:-$ROOT_DIR/target/runix-arch-login.png}"
TIMEOUT="${TIMEOUT:-180}"

if [ ! -r "$KERNEL" ]; then
    echo "error: kernel image not readable: $KERNEL" >&2
    exit 1
fi
if [ ! -r "$INITRD" ]; then
    echo "error: Arch initramfs not readable: $INITRD" >&2
    exit 1
fi
if [ ! -f "$ROOTFS_IMAGE" ]; then
    echo "error: interactive rootfs image not found: $ROOTFS_IMAGE" >&2
    echo "hint:  WM_COMPOSITOR=interactive scripts/build-arch-desktop.sh $ROOTFS_IMAGE" >&2
    exit 1
fi
if virsh dominfo "$DOMAIN" >/dev/null 2>&1; then
    echo "error: libvirt domain '$DOMAIN' already exists" >&2
    exit 1
fi

rm -f "$OVERLAY"
qemu-img create -q -f qcow2 -F qcow2 -b "$(realpath "$ROOTFS_IMAGE")" "$OVERLAY"

XML="$(mktemp "${TMPDIR:-/tmp}/runix-arch-interactive-domain.XXXXXX.xml")"
cleanup() {
    virsh destroy "$DOMAIN" >/dev/null 2>&1 || true
    for _ in $(seq 1 30); do
        virsh dominfo "$DOMAIN" >/dev/null 2>&1 || break
        sleep 0.1
    done
    rm -f "$OVERLAY"
}
trap 'cleanup; rm -f "$XML"' EXIT

cat > "$XML" <<EOF
<domain type='kvm'>
  <name>$DOMAIN</name>
  <memory unit='MiB'>1536</memory>
  <vcpu>2</vcpu>
  <os>
    <type arch='x86_64' machine='q35'>hvm</type>
    <kernel>$KERNEL</kernel>
    <initrd>$INITRD</initrd>
    <cmdline>root=/dev/vda rw init=/sbin/runix console=ttyS0 quiet loglevel=0 net.ifnames=0 panic=1 runix.boot_test=1</cmdline>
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
    <graphics type='spice' autoport='yes' listen='127.0.0.1'/>
    <video>
      <model type='vga'/>
    </video>
    <interface type='user'>
      <model type='virtio'/>
      <mac address='52:54:00:12:34:56'/>
    </interface>
    <input type='tablet' bus='usb'/>
  </devices>
</domain>
EOF

rm -f "$SERIAL_LOG" "$LOGIN_SHOT"
echo "== booting $DOMAIN (interactive Arch, getty on tty1, DHCP user network)"
virsh create "$XML"

deadline=$((SECONDS + TIMEOUT))
until grep -qa "started getty-tty1.service (pid " "$SERIAL_LOG" 2>/dev/null; do
    if [ "$SECONDS" -ge "$deadline" ]; then
        echo "error: getty did not start within ${TIMEOUT}s" >&2
        grep -aE '^runix:' "$SERIAL_LOG" >&2 || true
        exit 1
    fi
    sleep 0.2
done

sleep 2
echo "== taking login prompt screenshot"
virsh screenshot "$DOMAIN" "$LOGIN_SHOT" 2>&1 | tail -1 || true

deadline=$((SECONDS + TIMEOUT))
while virsh dominfo "$DOMAIN" >/dev/null 2>&1; do
    if [ "$SECONDS" -ge "$deadline" ]; then
        echo "error: timed out waiting for the interactive VM to power off" >&2
        grep -aE '^runix:' "$SERIAL_LOG" >&2 || true
        exit 1
    fi
    sleep 0.2
done
trap 'rm -f "$XML"' EXIT

echo "== runix and INTERACTIVE_TEST log lines"
grep -aE '^(runix:|INTERACTIVE_TEST:)' "$SERIAL_LOG" | tail -90 || true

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
# With Arch's own initramfs, /sys and /sys/fs/cgroup are already mounted by
# initramfs, so runix logs "already mounted" instead of "mounted".
if grep -qa "mounted /sys (sysfs)" "$SERIAL_LOG" || grep -qa "/sys already mounted" "$SERIAL_LOG"; then
    echo "PASS: found /sys mount or already-mounted message"
else
    echo "FAIL: missing /sys mount message" >&2
    missing=1
fi
require "mounted /run (tmpfs)"
if grep -qa "mounted /sys/fs/cgroup (cgroup2)" "$SERIAL_LOG" || grep -qa "/sys/fs/cgroup already mounted" "$SERIAL_LOG"; then
    echo "PASS: found /sys/fs/cgroup mount or already-mounted message"
else
    echo "FAIL: missing /sys/fs/cgroup mount message" >&2
    missing=1
fi
require "mounted /dev/pts (devpts)"
require "mounted /dev/shm (tmpfs)"
require "cgroups active: /sys/fs/cgroup/runix"
require "control socket listening: /run/runix/control.sock"
require "loaded 15 unit(s)"
require "started user-runtime-dir.service (pid "
require "started dbus-broker.service (pid "
require "started elogind.service (pid "
require "elogind.service: readiness received (READY=1)"
require "started control-socket-perms.service (pid "
require "started modules-load.service (pid "
require "started sysctl.service (pid "
require "started udev.service (pid "
require "started udev-trigger.service (pid "
require "started network.service (pid "
require "started getty-tty1.service (pid "
require "started containerd.service (pid "
require "started docker.service (pid "
require "started sshdgenkeys.service (pid "
require "started sshd.service (pid "
require "sshd.service: readiness received (READY=1)"
require "INTERACTIVE_TEST: runtime dir ok"
require "INTERACTIVE_TEST: udev ok"
require "INTERACTIVE_TEST: sysctl ok"
require "INTERACTIVE_TEST: cgroup controllers ok"
require "INTERACTIVE_TEST: network ok"
require "INTERACTIVE_TEST: resolv ok"
require "INTERACTIVE_TEST: docker daemon ok"
require "INTERACTIVE_TEST: docker run ok"
require "INTERACTIVE_TEST: pacman sync ok"
require "INTERACTIVE_TEST: package install ok (sl="
require "INTERACTIVE_TEST: dbus activation ok"
require "INTERACTIVE_TEST: sudo ok"
require "INTERACTIVE_TEST: /dev/uinput ok"
require "INTERACTIVE_TEST: dynamic unit start/status ok"
require "INTERACTIVE_TEST: boot sync ok"
require "INTERACTIVE_TEST: journal dir ok"
require "INTERACTIVE_TEST: bash completion ok"
require "INTERACTIVE_TEST: no journald ok"
require "INTERACTIVE_TEST: modules-load shim ok"
require "INTERACTIVE_TEST: persistent log ok"
require "INTERACTIVE_TEST: state directory ok"
require "INTERACTIVE_TEST: socket activation ok"
require "INTERACTIVE_TEST: reload ok"
require "INTERACTIVE_TEST: enable --now/template/also ok"
require "INTERACTIVE_TEST: PASSED"
require "INTERACTIVE_TEST: poweroff: poweroff requested"
require "control request POWEROFF -> OK"
require "control requested shutdown (PowerOff)"
require "calling reboot syscall (PowerOff)"

if [ -s "$LOGIN_SHOT" ] && file "$LOGIN_SHOT" | grep -q "PNG image data"; then
    echo "PASS: login screenshot $LOGIN_SHOT is a PNG"
else
    echo "FAIL: login screenshot missing" >&2
    missing=1
fi

if [ "$missing" -ne 0 ]; then
    echo "== INTERACTIVE TEST FAILED" >&2
    exit 1
fi
echo "== INTERACTIVE TEST PASSED"
