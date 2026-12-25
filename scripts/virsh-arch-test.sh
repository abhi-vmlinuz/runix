#!/usr/bin/env bash
# Tier 3 alternative: boot the official Arch Linux cloud image (glibc, full
# systemd unit catalog) with runix as PID 1.
#
# Steps:
#   1. download + sha256-verify Arch-Linux-x86_64-basic.qcow2 (cached),
#   2. copy it to target/arch/runix-arch.qcow2 and inject static runix +
#      runixctl + units + boot test via guestfish (no host root needed),
#   3. boot the image with the host kernel (btrfs + virtio-blk are built-in),
#      root=/dev/vda3, init=/sbin/runix, runix.boot_test=1,
#   4. assert serial log markers from real Arch units (sshd.service,
#      sshdgenkeys.service) plus runix test units and clean poweroff.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${TARGET:-x86_64-unknown-linux-musl}"
RUNIX_BIN="${RUNIX_BIN:-$ROOT_DIR/target/$TARGET/release/runix}"
RUNIXCTL_BIN="${RUNIXCTL_BIN:-$ROOT_DIR/target/$TARGET/release/runixctl}"
KERNEL="${KERNEL:-/boot/vmlinuz-$(uname -r)}"
CACHE_DIR="$ROOT_DIR/target/arch-cache"
ARCH_IMAGE_NAME="Arch-Linux-x86_64-basic.qcow2"
ARCH_URL="https://geo.mirror.pkgbuild.com/images/latest/${ARCH_IMAGE_NAME}"
ARCH_SHA_URL="https://geo.mirror.pkgbuild.com/images/latest/${ARCH_IMAGE_NAME}.SHA256"
ARCH_SHA256="${ARCH_SHA256:-88c9f42aeb42f14f851371cd64e49764fa470970c2397eb3ad89372a33308ae4}"
SRC_IMAGE="$CACHE_DIR/$ARCH_IMAGE_NAME"
WORK_DIR="$ROOT_DIR/target/arch"
WORK_IMAGE="${ARCH_WORK_IMAGE:-$WORK_DIR/runix-arch.qcow2}"
DOMAIN="${DOMAIN:-runix-arch-test}"
SERIAL_LOG="${SERIAL_LOG:-$ROOT_DIR/target/runix-arch-serial.log}"
TIMEOUT="${TIMEOUT:-90}"

if [ ! -x "$RUNIX_BIN" ] || [ ! -x "$RUNIXCTL_BIN" ]; then
    echo "== building static musl binaries first"
    "$ROOT_DIR/scripts/build-musl.sh"
fi

mkdir -p "$CACHE_DIR" "$WORK_DIR"
if [ ! -f "$SRC_IMAGE" ]; then
    echo "== downloading $ARCH_URL"
    curl -fsSL "$ARCH_URL" -o "$SRC_IMAGE"
fi
echo "== verifying sha256"
echo "$ARCH_SHA256  $SRC_IMAGE" | sha256sum -c -

echo "== preparing $WORK_IMAGE from the official image"
rm -f "$WORK_IMAGE"
cp "$SRC_IMAGE" "$WORK_IMAGE"

INJECT_DIR="$WORK_DIR/inject"
rm -rf "$INJECT_DIR"
mkdir -p "$INJECT_DIR"
cat > "$INJECT_DIR/arch-oneshot.service" <<'EOF'
[Unit]
Description=Arch oneshot marker (runix test)

[Service]
Type=oneshot
ExecStart=/bin/sh -c 'echo ARCH_ONESHOT_OK > /run/arch-oneshot-ran; echo arch-oneshot-ran'
EOF
cat > "$INJECT_DIR/arch-notify-demo.service" <<'EOF'
[Unit]
Description=Arch NOTIFY_SOCKET demo via systemd-notify

[Service]
Type=notify
Restart=no
ExecStart=/bin/sh -c 'systemd-notify --ready --status="arch notify ready"; exec sleep 300'
EOF

GF_SCRIPT="$INJECT_DIR/inject.guestfish"
cat > "$GF_SCRIPT" <<EOF
mkdir-p /etc/runix/system
mkdir-p /etc/runix/enabled
upload $RUNIX_BIN /sbin/runix
chmod 0755 /sbin/runix
upload $RUNIXCTL_BIN /usr/bin/runixctl
chmod 0755 /usr/bin/runixctl
upload $INJECT_DIR/arch-oneshot.service /etc/runix/system/arch-oneshot.service
upload $INJECT_DIR/arch-notify-demo.service /etc/runix/system/arch-notify-demo.service
upload $ROOT_DIR/scripts/arch-boot-test.sh /etc/runix/boot-test.sh
chmod 0755 /etc/runix/boot-test.sh
ln-s /usr/lib/systemd/system/sshd.service /etc/runix/enabled/sshd.service
ln-s /usr/lib/systemd/system/sshdgenkeys.service /etc/runix/enabled/sshdgenkeys.service
ln-s /etc/runix/system/arch-oneshot.service /etc/runix/enabled/arch-oneshot.service
ln-s /etc/runix/system/arch-notify-demo.service /etc/runix/enabled/arch-notify-demo.service
EOF

timeout 300 guestfish --rw -a "$WORK_IMAGE" -i < "$GF_SCRIPT" >/dev/null
echo "== injected runix, runixctl, units and boot test"

if virsh dominfo "$DOMAIN" >/dev/null 2>&1; then
    echo "error: libvirt domain '$DOMAIN' already exists" >&2
    exit 1
fi

XML="$(mktemp "${TMPDIR:-/tmp}/runix-arch-domain.XXXXXX.xml")"
trap 'rm -f "$XML"' EXIT

cat > "$XML" <<EOF
<domain type='kvm'>
  <name>$DOMAIN</name>
  <memory unit='MiB'>1024</memory>
  <vcpu>2</vcpu>
  <os>
    <type arch='x86_64' machine='q35'>hvm</type>
    <kernel>$KERNEL</kernel>
    <cmdline>root=/dev/vda3 rw rootflags=compress=zstd:1 init=/sbin/runix console=ttyS0 panic=1 runix.boot_test=1</cmdline>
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
      <source file='$WORK_IMAGE'/>
      <target dev='vda' bus='virtio'/>
    </disk>
    <serial type='pty'>
      <log file='$SERIAL_LOG' append='off'/>
      <target type='isa-serial' port='0'/>
    </serial>
    <console type='pty'>
      <target type='serial' port='0'/>
    </console>
  </devices>
</domain>
EOF

rm -f "$SERIAL_LOG"
echo "== booting $DOMAIN (Arch rootfs, init=/sbin/runix)"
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

echo "== runix and ARCH_TEST lines"
grep -aE '^(runix:|ARCH_TEST:)' "$SERIAL_LOG" || true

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
require "mounted /run (tmpfs)"
require "mounted /sys/fs/cgroup (cgroup2)"
require "mounted /dev/pts (devpts)"
require "mounted /dev/shm (tmpfs)"
require "cgroups active: /sys/fs/cgroup/runix"
require "control socket listening: /run/runix/control.sock"
require "loaded 4 unit(s)"
require "Type=notify-reload mapped to notify"
require "started sshdgenkeys.service (pid "
require "sshdgenkeys.service: state stopping -> stopped"
require "started sshd.service (pid "
require "sshd.service: readiness received (READY=1)"
require "arch-oneshot.service: arch-oneshot-ran"
require "arch-oneshot.service: state stopping -> stopped"
require "started arch-notify-demo.service (pid "
require "arch-notify-demo.service: readiness received (READY=1)"
require "ARCH_TEST: sshd ok"
require "ARCH_TEST: oneshot ok"
require "ARCH_TEST: notify ok"
require "ARCH_TEST: PASSED"
require "received signal 15, shutting down (poweroff)"
require "calling reboot syscall (PowerOff)"

if [ "$missing" -ne 0 ]; then
    echo "== ARCH TEST FAILED" >&2
    exit 1
fi
echo "== ARCH TEST PASSED"
