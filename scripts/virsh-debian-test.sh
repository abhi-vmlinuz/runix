#!/usr/bin/env bash
# Tier 3 alternative: boot the official Debian 13 (trixie) nocloud image
# (glibc, dash /bin/sh, classic socket-activated dbus-daemon, upstream systemd
# units) with runix as PID 1 and persistent debug logging enabled.
#
# Steps:
#   1. download + sha512-verify debian-13-nocloud-amd64.qcow2 (cached),
#   2. copy it to target/debian/runix-debian.qcow2 and inject static runix +
#      runixctl + unmodified upstream units (dbus, uuidd, systemd-modules-load,
#      systemd-sysctl) + boot test via guestfish (no host root needed),
#   3. boot the image with the host kernel (ext4 + virtio-blk are built-in),
#      root=/dev/vda1, init=/sbin/runix, runix.log_level=debug,
#      runix.log_file=/var/log/runix.log, runix.boot_test=1,
#   4. assert serial markers and clean poweroff.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${TARGET:-x86_64-unknown-linux-musl}"
RUNIX_BIN="${RUNIX_BIN:-$ROOT_DIR/target/$TARGET/release/runix}"
RUNIXCTL_BIN="${RUNIXCTL_BIN:-$ROOT_DIR/target/$TARGET/release/runixctl}"
KERNEL="${KERNEL:-/boot/vmlinuz-$(uname -r)}"
CACHE_DIR="$ROOT_DIR/target/debian-cache"
DEBIAN_IMAGE_NAME="debian-13-nocloud-amd64.qcow2"
DEBIAN_BASE_URL="https://cloud.debian.org/images/cloud/trixie/latest"
DEBIAN_URL="${DEBIAN_BASE_URL}/${DEBIAN_IMAGE_NAME}"
DEBIAN_SHA_URL="${DEBIAN_BASE_URL}/SHA512SUMS"
SRC_IMAGE="$CACHE_DIR/$DEBIAN_IMAGE_NAME"
SHA_FILE="$CACHE_DIR/SHA512SUMS"
WORK_DIR="$ROOT_DIR/target/debian"
WORK_IMAGE="${DEBIAN_WORK_IMAGE:-$WORK_DIR/runix-debian.qcow2}"
DOMAIN="${DOMAIN:-runix-debian-test}"
SERIAL_LOG="${SERIAL_LOG:-$ROOT_DIR/target/runix-debian-serial.log}"
TIMEOUT="${TIMEOUT:-90}"

if [ ! -x "$RUNIX_BIN" ] || [ ! -x "$RUNIXCTL_BIN" ]; then
    echo "== building static musl binaries first"
    "$ROOT_DIR/scripts/build-musl.sh"
fi

mkdir -p "$CACHE_DIR" "$WORK_DIR"
if [ ! -f "$SHA_FILE" ]; then
    echo "== downloading $DEBIAN_SHA_URL"
    curl -fsSL "$DEBIAN_SHA_URL" -o "$SHA_FILE"
fi
if [ ! -f "$SRC_IMAGE" ]; then
    echo "== downloading $DEBIAN_URL"
    curl -fsSL --retry 3 "$DEBIAN_URL" -o "$SRC_IMAGE"
fi
echo "== verifying sha512"
(cd "$CACHE_DIR" && grep "$DEBIAN_IMAGE_NAME" SHA512SUMS | sha512sum -c -)

echo "== preparing $WORK_IMAGE from the official Debian nocloud image"
rm -f "$WORK_IMAGE"
cp "$SRC_IMAGE" "$WORK_IMAGE"

INJECT_DIR="$WORK_DIR/inject"
rm -rf "$INJECT_DIR"
mkdir -p "$INJECT_DIR"
cat > "$INJECT_DIR/debian-oneshot.service" <<'EOF'
[Unit]
Description=Debian oneshot marker (runix test)

[Service]
Type=oneshot
ExecStart=/bin/sh -c 'echo DEBIAN_ONESHOT_OK > /run/debian-oneshot-ran; echo debian-oneshot-ran'
EOF
cat > "$INJECT_DIR/debian-notify-demo.service" <<'EOF'
[Unit]
Description=Debian NOTIFY_SOCKET demo via systemd-notify

[Service]
Type=notify
Restart=no
ExecStart=/bin/sh -c 'systemd-notify --ready --status="debian notify ready"; exec sleep 300'
EOF
cat > "$INJECT_DIR/dbus-no-systemd-activation.conf" <<'EOF'
[Service]
# Drop --systemd-activation so classic dbus-daemon activates SystemdService=
# targets directly via dbus-daemon-launch-helper instead of waiting on
# org.freedesktop.systemd1 (which does not exist under runix).
ExecStart=
ExecStart=/usr/bin/dbus-daemon --system --address=systemd: --nofork --nopidfile
EOF

GF_SCRIPT="$INJECT_DIR/inject.guestfish"
cat > "$GF_SCRIPT" <<EOF
mkdir-p /etc/runix/system
mkdir-p /etc/runix/system/dbus.service.d
mkdir-p /etc/runix/enabled
upload $RUNIX_BIN /sbin/runix
chmod 0755 /sbin/runix
upload $RUNIXCTL_BIN /usr/bin/runixctl
chmod 0755 /usr/bin/runixctl
upload $INJECT_DIR/debian-oneshot.service /etc/runix/system/debian-oneshot.service
upload $INJECT_DIR/debian-notify-demo.service /etc/runix/system/debian-notify-demo.service
upload $INJECT_DIR/dbus-no-systemd-activation.conf /etc/runix/system/dbus.service.d/10-runix-no-systemd-activation.conf
upload $ROOT_DIR/scripts/debian-boot-test.sh /etc/runix/boot-test.sh
chmod 0755 /etc/runix/boot-test.sh
ln-s /usr/lib/systemd/system/dbus.socket /etc/runix/enabled/dbus.socket
ln-s /usr/lib/systemd/system/dbus.service /etc/runix/enabled/dbus.service
ln-s /usr/lib/systemd/system/uuidd.socket /etc/runix/enabled/uuidd.socket
ln-s /usr/lib/systemd/system/systemd-modules-load.service /etc/runix/enabled/systemd-modules-load.service
ln-s /usr/lib/systemd/system/systemd-sysctl.service /etc/runix/enabled/systemd-sysctl.service
ln-s /usr/lib/systemd/system/systemd-tmpfiles-clean.timer /etc/runix/enabled/systemd-tmpfiles-clean.timer
ln-s /etc/runix/system/debian-oneshot.service /etc/runix/enabled/debian-oneshot.service
ln-s /etc/runix/system/debian-notify-demo.service /etc/runix/enabled/debian-notify-demo.service
EOF

timeout 300 guestfish --rw -a "$WORK_IMAGE" -m /dev/sda1 < "$GF_SCRIPT" >/dev/null
echo "== injected runix, runixctl, units and boot test"

if virsh dominfo "$DOMAIN" >/dev/null 2>&1; then
    echo "error: libvirt domain '$DOMAIN' already exists" >&2
    exit 1
fi

XML="$(mktemp "${TMPDIR:-/tmp}/runix-debian-domain.XXXXXX.xml")"
trap 'rm -f "$XML"' EXIT

run_boot() {
    local log_path="$1"
    rm -f "$log_path"
    cat > "$XML" <<EOF
<domain type='kvm'>
  <name>$DOMAIN</name>
  <memory unit='MiB'>1024</memory>
  <vcpu>2</vcpu>
  <os>
    <type arch='x86_64' machine='q35'>hvm</type>
    <kernel>$KERNEL</kernel>
    <cmdline>root=/dev/vda1 rw init=/sbin/runix console=ttyS0 panic=1 runix.log_level=debug runix.log_file=/var/log/runix.log runix.boot_test=1</cmdline>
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
      <log file='$log_path' append='off'/>
      <target type='isa-serial' port='0'/>
    </serial>
    <console type='pty'>
      <target type='serial' port='0'/>
    </console>
  </devices>
</domain>
EOF
    virsh create "$XML"
    local deadline=$((SECONDS + TIMEOUT))
    while virsh dominfo "$DOMAIN" >/dev/null 2>&1; do
        if [ "$SECONDS" -ge "$deadline" ]; then
            echo "error: timed out after ${TIMEOUT}s waiting for $DOMAIN to power off" >&2
            virsh destroy "$DOMAIN" >/dev/null 2>&1 || true
            echo "== serial log so far" >&2
            cat "$log_path" >&2 || true
            exit 1
        fi
        sleep 0.2
    done
}

echo "== booting $DOMAIN (boot 1/2: Debian 13 trixie, init=/sbin/runix)"
run_boot "$SERIAL_LOG"
echo "== boot 1 powered off"

SERIAL_LOG_2="${SERIAL_LOG%.log}-boot2.log"
echo "== booting $DOMAIN (boot 2/2: verify persistent multi-boot debug log)"
run_boot "$SERIAL_LOG_2"
echo "== boot 2 powered off"

echo "== runix and DEBIAN_TEST lines (boot 1)"
grep -aE '(runix:|DEBIAN_TEST:)' "$SERIAL_LOG" || true
echo "== DEBIAN_TEST lines (boot 2)"
grep -aE 'DEBIAN_TEST:' "$SERIAL_LOG_2" || true

missing=0
require() {
    local text="$1"
    local file="${2:-$SERIAL_LOG}"
    if grep -qa -- "$text" "$file"; then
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
require "cgroups active: /sys/fs/cgroup/runix"
require "control socket listening: /run/runix/control.sock"
require "DEBIAN_TEST: dash ok"
require "DEBIAN_TEST: dbus ok"
require "DEBIAN_TEST: dbus socket ok"
require "DEBIAN_TEST: oneshot ok"
require "DEBIAN_TEST: notify ok"
require "DEBIAN_TEST: debug log ok"
require "DEBIAN_TEST: check pipe ok"
require "DEBIAN_TEST: uuidd socket ok"
require "DEBIAN_TEST: uuidd activation ok"
require "DEBIAN_TEST: timer ok"
require "DEBIAN_TEST: dbus reload ok"
require "DEBIAN_TEST: dbus activation ok"
require "DEBIAN_TEST: boot_count=1" "$SERIAL_LOG"
require "DEBIAN_TEST: boot_count=2" "$SERIAL_LOG_2"
require "DEBIAN_TEST: PASSED" "$SERIAL_LOG"
require "DEBIAN_TEST: PASSED" "$SERIAL_LOG_2"
require "received signal 15, shutting down (poweroff)"
require "calling reboot syscall (PowerOff)"

if [ "$missing" -ne 0 ]; then
    echo "== DEBIAN TEST FAILED" >&2
    exit 1
fi
echo "== DEBIAN TEST PASSED"
