#!/usr/bin/env bash
# Start (or stop) a persistent Void Linux VM with runix as PID 1 that stays
# running, so the boot sequence can be watched live in virt-manager (SPICE/VGA
# text console) or with virsh console (serial).
#
# Usage:
#   scripts/virsh-live.sh [start]   # create overlay + define + start domain
#   scripts/virsh-live.sh stop      # destroy + undefine domain, remove overlay
#
# Prerequisites:
#   scripts/build-musl.sh
#   scripts/build-rootfs.sh
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KERNEL="${KERNEL:-/boot/vmlinuz-$(uname -r)}"
ROOTFS_IMAGE="${ROOTFS_IMAGE:-$ROOT_DIR/target/rootfs.qcow2}"
DOMAIN="${DOMAIN:-runix-void}"
LIVE_OVERLAY="${LIVE_OVERLAY:-$ROOT_DIR/target/runix-live-overlay.qcow2}"
SERIAL_LOG="${SERIAL_LOG:-$ROOT_DIR/target/runix-live-serial.log}"
MODE="${1:-start}"

if [ "$MODE" = "stop" ]; then
    virsh destroy "$DOMAIN" >/dev/null 2>&1 || true
    virsh undefine "$DOMAIN" >/dev/null 2>&1 || true
    rm -f "$LIVE_OVERLAY"
    echo "stopped and undefined $DOMAIN"
    exit 0
fi

if [ "$MODE" != "start" ]; then
    echo "usage: $0 [start|stop]" >&2
    exit 2
fi

if [ ! -r "$KERNEL" ]; then
    echo "error: kernel image not readable: $KERNEL" >&2
    exit 1
fi
if [ ! -f "$ROOTFS_IMAGE" ]; then
    echo "error: rootfs image not found: $ROOTFS_IMAGE" >&2
    echo "hint:  run scripts/build-rootfs.sh first" >&2
    exit 1
fi
if virsh dominfo "$DOMAIN" >/dev/null 2>&1; then
    echo "error: libvirt domain '$DOMAIN' already exists" >&2
    echo "hint:  $0 stop   (or set DOMAIN=...)" >&2
    exit 1
fi

rm -f "$LIVE_OVERLAY" "$SERIAL_LOG"
qemu-img create -q -f qcow2 -F qcow2 -b "$(realpath "$ROOTFS_IMAGE")" "$LIVE_OVERLAY"

XML="$(mktemp "${TMPDIR:-/tmp}/runix-live-domain.XXXXXX.xml")"
trap 'rm -f "$XML"' EXIT

cat > "$XML" <<EOF
<domain type='kvm'>
  <name>$DOMAIN</name>
  <memory unit='MiB'>512</memory>
  <vcpu>1</vcpu>
  <os>
    <type arch='x86_64' machine='q35'>hvm</type>
    <kernel>$KERNEL</kernel>
    <cmdline>root=/dev/vda rw init=/sbin/runix console=ttyS0 console=tty0 panic=1</cmdline>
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
      <source file='$LIVE_OVERLAY'/>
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
  </devices>
</domain>
EOF

virsh define "$XML"
virsh start "$DOMAIN"

cat <<EOF

Live VM "$DOMAIN" started.
Watch the boot sequence in virt-manager:
  virt-manager --connect qemu:///session
  -> select "$DOMAIN" -> Open Console (SPICE/VGA text console)

Or attach the text serial console (kernel messages only with this console layout):
  virsh console $DOMAIN

Stop/remove:
  $0 stop
EOF
