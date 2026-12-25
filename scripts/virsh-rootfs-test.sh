#!/usr/bin/env bash
# Tier 3 test: boot a real Void Linux rootfs disk image (qcow2) as a
# transient libvirt/KVM domain with runix as PID 1 (init=/sbin/runix),
# capture the serial console and verify multi-service startup/shutdown.
#
# Requires: scripts/build-musl.sh and scripts/build-rootfs.sh already run.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KERNEL="${KERNEL:-/boot/vmlinuz-$(uname -r)}"
ROOTFS_IMAGE="${ROOTFS_IMAGE:-$ROOT_DIR/target/rootfs.qcow2}"
DOMAIN="${DOMAIN:-runix-rootfs-test}"
SERIAL_LOG="${SERIAL_LOG:-$ROOT_DIR/target/runix-rootfs-serial.log}"
TIMEOUT="${TIMEOUT:-90}"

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
    exit 1
fi

XML="$(mktemp "${TMPDIR:-/tmp}/runix-rootfs-domain.XXXXXX.xml")"
trap 'rm -f "$XML"' EXIT

cat > "$XML" <<EOF
<domain type='kvm'>
  <name>$DOMAIN</name>
  <memory unit='MiB'>512</memory>
  <vcpu>1</vcpu>
  <os>
    <type arch='x86_64' machine='q35'>hvm</type>
    <kernel>$KERNEL</kernel>
    <cmdline>root=/dev/vda rw init=/sbin/runix console=ttyS0 panic=1 runix.boot_test=1</cmdline>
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
      <source file='$ROOTFS_IMAGE'/>
      <target dev='vda' bus='virtio'/>
    </disk>
    <serial type='pty'>
      <log file='$SERIAL_LOG' append='off'/>
      <target port='0'/>
    </serial>
  </devices>
</domain>
EOF

rm -f "$SERIAL_LOG"
echo "== booting $DOMAIN (kernel $KERNEL, rootfs $ROOTFS_IMAGE)"
virsh create "$XML"

deadline=$((SECONDS + TIMEOUT))
while virsh dominfo "$DOMAIN" >/dev/null 2>&1; do
    if [ "$SECONDS" -ge "$deadline" ]; then
        echo "error: timed out after ${TIMEOUT}s waiting for $DOMAIN to power off" >&2
        virsh destroy "$DOMAIN" >/dev/null 2>&1 || true
        echo "== serial log so far" >&2
        cat "$SERIAL_LOG" >&2 || true
        exit 1
    fi
    sleep 0.2
done
echo "== domain powered off"

echo "== serial console log (runix and ROOTFS_TEST lines)"
grep -aE '^(runix:|ROOTFS_TEST:|BOOT_TEST:)' "$SERIAL_LOG" || true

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
require "runix: runix "
require "mounted /proc (proc)"
require "mounted /sys (sysfs)"
# /dev may already be mounted by the kernel (CONFIG_DEVTMPFS_MOUNT=y), in
# which case runix logs "/dev already mounted" instead.
if grep -qa "mounted /dev (devtmpfs)" "$SERIAL_LOG" || grep -qa "/dev already mounted" "$SERIAL_LOG"; then
    echo "PASS: found /dev mount or already-mounted message"
else
    echo "FAIL: missing /dev mount message" >&2
    missing=1
fi
require "mounted /run (tmpfs)"
require "mounted /sys/fs/cgroup (cgroup2)"
require "cgroups active: /sys/fs/cgroup/runix"
require "control socket listening: /run/runix/control.sock"
require "loaded 5 unit(s)"
require "started nginx.service (pid "
require "started sshd.service (pid "
require "started chronyd.service (pid "
require "started notify-demo.service (pid "
require "started oneshot.service (pid "
require "nginx.service: forking parent exited 0; main pid from PIDFile"
require "sshd.service: readiness received (READY=1)"
require "chronyd.service: readiness received (READY=1)"
require "notify-demo.service: readiness received (READY=1)"
require "notify-demo.service: status: rootfs notify demo ready"
require "oneshot.service: state stopping -> stopped"
require "ROOTFS_TEST: nginx ok"
require "ROOTFS_TEST: oneshot ok"
require "ROOTFS_TEST: notify-demo.service ok"
require "ROOTFS_TEST: sshd.service ok"
require "ROOTFS_TEST: chronyd.service ok"
require "ROOTFS_TEST: PASSED"
require "received signal 15, shutting down (poweroff)"
require "calling reboot syscall (PowerOff)"

if [ "$missing" -ne 0 ]; then
    echo "== ROOTFS TEST FAILED" >&2
    exit 1
fi
echo "== ROOTFS TEST PASSED"
