#!/usr/bin/env bash
# Tier 2 boot test: boot the static runix initramfs as PID 1 in a transient
# libvirt/KVM domain, capture the serial console and verify the boot markers.
#
# Requires: virsh (qemu:///session is fine), KVM access, a kernel image,
# scripts/build-musl.sh already run, busybox + fakeroot + cpio + gzip.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KERNEL="${KERNEL:-/boot/vmlinuz-$(uname -r)}"
INITRD="${INITRD:-$ROOT_DIR/target/initramfs.cpio.gz}"
DOMAIN="${DOMAIN:-runix-test}"
SERIAL_LOG="${SERIAL_LOG:-$ROOT_DIR/target/runix-serial.log}"
TIMEOUT="${TIMEOUT:-30}"

if [ ! -r "$KERNEL" ]; then
    echo "error: kernel image not readable: $KERNEL" >&2
    echo "hint:  set KERNEL=/boot/vmlinuz-<version>" >&2
    exit 1
fi

if [ ! -f "$INITRD" ]; then
    echo "== building initramfs"
    "$ROOT_DIR/scripts/mk-initramfs.sh" "$INITRD"
fi

if virsh dominfo "$DOMAIN" >/dev/null 2>&1; then
    echo "error: libvirt domain '$DOMAIN' already exists" >&2
    exit 1
fi

XML="$(mktemp "${TMPDIR:-/tmp}/runix-domain.XXXXXX.xml")"
trap 'rm -f "$XML"' EXIT

cat > "$XML" <<EOF
<domain type='kvm'>
  <name>$DOMAIN</name>
  <memory unit='MiB'>256</memory>
  <vcpu>1</vcpu>
  <os>
    <type arch='x86_64' machine='q35'>hvm</type>
    <kernel>$KERNEL</kernel>
    <initrd>$INITRD</initrd>
    <cmdline>console=ttyS0 rdinit=/init panic=1 runix.boot_test=1 RUNIX_LOG_TICKS=1</cmdline>
  </os>
  <features>
    <acpi/>
  </features>
  <on_poweroff>destroy</on_poweroff>
  <on_reboot>destroy</on_reboot>
  <on_crash>destroy</on_crash>
  <devices>
    <serial type='pty'>
      <log file='$SERIAL_LOG' append='off'/>
      <target port='0'/>
    </serial>
  </devices>
</domain>
EOF

rm -f "$SERIAL_LOG"
echo "== booting $DOMAIN (kernel $KERNEL)"
virsh create "$XML"

# Wait for the guest to power itself off; the transient domain disappears.
deadline=$((SECONDS + TIMEOUT))
while virsh dominfo "$DOMAIN" >/dev/null 2>&1; do
    if [ "$SECONDS" -ge "$deadline" ]; then
        echo "error: timed out after ${TIMEOUT}s waiting for $DOMAIN to power off" >&2
        virsh destroy "$DOMAIN" >/dev/null 2>&1 || true
        echo "== serial log so far" >&2
        cat "$SERIAL_LOG" >&2 || true
        exit 1
    fi
    sleep 0.1
done
echo "== domain powered off"

echo "== serial console log"
cat "$SERIAL_LOG"

missing=0
require() {
    local text="$1"
    if grep -q -- "$text" "$SERIAL_LOG"; then
        echo "PASS: found '$text'"
    else
        echo "FAIL: missing '$text'" >&2
        missing=1
    fi
}

echo "== assertions"
# Note: the very first runix log line can be interleaved with kernel printk
# output (e.g. "Run /init as init process"), so we assert on the stable
# lines after startup instead of "mode Pid1".
require "runix: runix "
require "mounted /proc (proc)"
require "mounted /sys (sysfs)"
require "mounted /dev (devtmpfs)"
require "mounted /run (tmpfs)"
require "mounted /sys/fs/cgroup (cgroup2)"
require "BOOT_TEST: mounts verified"
require "exited with code 0"
require "(adopted) exited with code 42"
require "received signal 15, shutting down (poweroff)"
require "calling reboot syscall (PowerOff)"
require "timer tick 1"
require "cgroups active: /sys/fs/cgroup/runix"
require "loaded 1 unit(s)"
require "started boot-demo.service (pid "
require "BOOT_DEMO: cgroup=0::/runix/boot-demo.service"
require "BOOT_TEST: cgroup ok boot-demo.service"
require "sent cgroup.kill to boot-demo.service"
require "control socket listening: /run/runix/control.sock"
require "BOOT_TEST: runixctl status ok"
require "BOOT_TEST: status: boot-demo.service state=running pid="

if [ "$missing" -ne 0 ]; then
    echo "== BOOT TEST FAILED" >&2
    exit 1
fi
echo "== BOOT TEST PASSED"
