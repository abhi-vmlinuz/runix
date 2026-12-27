#!/usr/bin/env bash
# End-to-end disk boot test with a real bootloader (no direct kernel boot):
#   1. run scripts/install-runix-on-arch.sh against the Arch rootfs (installs
#      runix, units, enabled symlinks, systemd-boot + GRUB entries),
#   2. build a disk with a vfat ESP (systemd-boot + kernel + initramfs) and an
#      ext4 root partition,
#   3. boot the disk with OVMF UEFI and systemd-boot,
#   4. verify the runix in-guest interactive test (getty, udev, sysctl, cgroups,
#      DHCP/DNS, pacman, Docker hello-world, runixctl poweroff) and take a
#      `virsh screenshot` of the normal boot login prompt.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ROOTFS_DIR="${ROOTFS_DIR:-$ROOT_DIR/target/arch/rootfs}"
WORK_DIR="$ROOT_DIR/target/arch/bootloader"
DOMAIN="${DOMAIN:-runix-arch-bootloader-test}"
DOMAIN_NORMAL="${DOMAIN_NORMAL:-${DOMAIN}-normal}"
SERIAL_LOG="${SERIAL_LOG:-$ROOT_DIR/target/runix-arch-bootloader-serial.log}"
SERIAL_LOG_NORMAL="${SERIAL_LOG_NORMAL:-$ROOT_DIR/target/runix-arch-bootloader-normal-serial.log}"
SCREENSHOT_NORMAL="${SCREENSHOT_NORMAL:-$ROOT_DIR/target/runix-arch-bootloader-login.png}"
ROOT_UUID="11111111-2222-3333-4444-555555555555"
IMAGE_SIZE="5120M"
esp_img="$WORK_DIR/esp.img"
root_raw="$WORK_DIR/root.ext4"
disk_raw="$WORK_DIR/disk.raw"
disk_qcow2="$WORK_DIR/runix-arch-bootloader.qcow2"
ovmf_vars="$WORK_DIR/ovmf-vars.fd"

OVMF_CODE="${OVMF_CODE:-/usr/share/edk2/ovmf/OVMF_CODE.fd}"
OVMF_VARS="${OVMF_VARS:-/usr/share/edk2/ovmf/OVMF_VARS.fd}"

if [ ! -d "$ROOTFS_DIR" ] || [ ! -x "$ROOTFS_DIR/usr/bin/niri" ]; then
    echo "error: Arch rootfs with desktop packages not found at $ROOTFS_DIR" >&2
    echo "hint:  WM_COMPOSITOR=interactive ./scripts/build-arch-desktop.sh target/arch/runix-desktop-interactive.qcow2" >&2
    echo "       (or run scripts/build-arch-desktop.sh to create target/arch/rootfs)" >&2
    exit 1
fi
for f in "$OVMF_CODE" "$OVMF_VARS"; do
    if [ ! -r "$f" ]; then
        echo "error: OVMF firmware not found: $f" >&2
        exit 1
    fi
done
if [ ! -f "$ROOTFS_DIR/usr/lib/systemd/boot/efi/systemd-bootx64.efi" ]; then
    echo "error: systemd-bootx64.efi not found in rootfs" >&2
    exit 1
fi

mkdir -p "$WORK_DIR"
echo "== [1/5] running scripts/install-runix-on-arch.sh on $ROOTFS_DIR"
unshare -r env \
    RUNIX_ROOT_UUID="$ROOT_UUID" \
    RUNIX_ROOTFLAGS="" \
    RUNIX_EXTRA_CMDLINE="console=ttyS0 quiet loglevel=0 net.ifnames=0 runix.log_level=info" \
    bash "$ROOT_DIR/scripts/install-runix-on-arch.sh" "$ROOTFS_DIR" \
    > "$WORK_DIR/installer.log" 2>&1
echo "installer exit=$?"
grep -E "systemd-boot entry written|GRUB entry written|Stock /sbin/init" "$WORK_DIR/installer.log" || true
if [ "$(readlink "$ROOTFS_DIR/sbin/init" 2>/dev/null)" != "../lib/systemd/systemd" ]; then
    echo "FAIL: /sbin/init in target was changed" >&2
    exit 1
fi
echo "PASS: target /sbin/init still points to systemd"

echo "== [2/5] building ESP (systemd-boot) and ext4 root"
rm -f "$esp_img" "$root_raw" "$disk_raw" "$disk_qcow2" "$ovmf_vars"
truncate -s 300M "$esp_img"
mkfs.vfat -F 32 -n ESP "$esp_img" >/dev/null
mmd -i "$esp_img" ::/EFI ::/EFI/BOOT ::/loader ::/loader/entries
mcopy -i "$esp_img" "$ROOTFS_DIR/usr/lib/systemd/boot/efi/systemd-bootx64.efi" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$esp_img" "$ROOTFS_DIR/boot/vmlinuz-linux" ::/vmlinuz-linux
mcopy -i "$esp_img" "$ROOTFS_DIR/boot/initramfs-linux.img" ::/initramfs-linux.img
mcopy -i "$esp_img" "$ROOTFS_DIR/boot/loader/entries/runix-arch.conf" ::/loader/entries/runix-arch.conf

# Test entry = generated entry + runix.boot_test=1
sed 's|^options \(.*\)$|options \1 runix.boot_test=1|' \
    "$ROOTFS_DIR/boot/loader/entries/runix-arch.conf" > "$WORK_DIR/runix-arch-test.conf"
mcopy -i "$esp_img" "$WORK_DIR/runix-arch-test.conf" ::/loader/entries/runix-arch-test.conf
printf 'default runix-arch-test.conf\ntimeout 4\n' > "$WORK_DIR/loader-test.conf"
mcopy -i "$esp_img" "$WORK_DIR/loader-test.conf" ::/loader/loader.conf

# Root filesystem image (fakeroot preserves ownership; ext4 for the Arch initramfs).
JOURNAL_GID="$(awk -F: '$1 == "systemd-journal" { print $3; exit }' "$ROOTFS_DIR/etc/group" 2>/dev/null || true)"
[ -n "$JOURNAL_GID" ] || JOURNAL_GID=981
DBUS_GID="$(awk -F: '$1 == "dbus" { print $3; exit }' "$ROOTFS_DIR/etc/group" 2>/dev/null || true)"
[ -n "$DBUS_GID" ] || DBUS_GID=81
TTY_GID="$(awk -F: '$1 == "tty" { print $3; exit }' "$ROOTFS_DIR/etc/group" 2>/dev/null || true)"
[ -n "$TTY_GID" ] || TTY_GID=5
POLKIT_GID="$(awk -F: '$1 == "polkitd" { print $3; exit }' "$ROOTFS_DIR/etc/group" 2>/dev/null || true)"
[ -n "$POLKIT_GID" ] || POLKIT_GID=102
fakeroot -- sh -c '
    chmod -R u+rX "$1"
    chown -R 0:0 "$1"
    chown -R 1000:1000 "$1/home/arch"
    if [ -d "$1/var/log/journal" ]; then
        chown 0:"$5" "$1/var/log/journal"
        chmod 2755 "$1/var/log/journal"
    fi
    if [ -e "$1/usr/lib/dbus-daemon-launch-helper" ]; then
        chown 0:"$6" "$1/usr/lib/dbus-daemon-launch-helper"
        chmod 4110 "$1/usr/lib/dbus-daemon-launch-helper"
    fi
    for f in "$1/usr/bin/wall" "$1/usr/bin/write"; do
        if [ -e "$f" ]; then
            chown 0:"$7" "$f"
            chmod 2755 "$f"
        fi
    done
    if [ -e "$1/usr/lib/ssh/ssh-keysign" ]; then
        chown 0:0 "$1/usr/lib/ssh/ssh-keysign"
        chmod 4711 "$1/usr/lib/ssh/ssh-keysign"
    fi
    if [ -d "$1/etc/polkit-1/rules.d" ]; then
        chown 0:"$8" "$1/etc/polkit-1/rules.d"
        chmod 0750 "$1/etc/polkit-1/rules.d"
    fi
    mke2fs -q -t ext4 -F -L runix-root -U "$4" -d "$1" "$2" "$3"
' sh "$ROOTFS_DIR" "$root_raw" "$IMAGE_SIZE" "$ROOT_UUID" "$JOURNAL_GID" "$DBUS_GID" "$TTY_GID" "$POLKIT_GID"
echo "root ext4 built: $(stat -c%s "$root_raw") bytes, UUID $ROOT_UUID"

# GPT: ESP at sector 2048 (300 MiB), root at sector 616448 (5 GiB).
truncate -s 6G "$disk_raw"
sfdisk "$disk_raw" >/dev/null <<'EOF'
label: gpt
unit: sectors

start=2048, size=614400, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="EFI System"
start=616448, size=10485760, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name="Linux root"
EOF
dd if="$esp_img" of="$disk_raw" bs=512 seek=2048 conv=notrunc status=none
dd if="$root_raw" of="$disk_raw" bs=512 seek=616448 conv=notrunc status=none
qemu-img convert -f raw -O qcow2 "$disk_raw" "$disk_qcow2"
rm -f "$disk_raw"
echo "disk image built: $disk_qcow2 ($(stat -c%s "$disk_qcow2") bytes)"

run_vm() {
    local domain="$1" serial_log="$2" timeout_s="$3"
    local xml
    xml="$(mktemp "${TMPDIR:-/tmp}/runix-arch-bootloader.XXXXXX.xml")"
    if virsh dominfo "$domain" >/dev/null 2>&1; then
        echo "error: libvirt domain '$domain' already exists" >&2
        rm -f "$xml"
        return 1
    fi
    cat > "$xml" <<EOF
<domain type='kvm'>
  <name>$domain</name>
  <memory unit='MiB'>2048</memory>
  <vcpu>2</vcpu>
  <os>
    <type arch='x86_64' machine='q35'>hvm</type>
    <loader readonly='yes' type='pflash'>$OVMF_CODE</loader>
    <nvram template='$OVMF_VARS'>$ovmf_vars</nvram>
    <boot dev='hd'/>
  </os>
  <features><acpi/></features>
  <on_poweroff>destroy</on_poweroff>
  <on_reboot>destroy</on_reboot>
  <on_crash>destroy</on_crash>
  <devices>
    <disk type='file' device='disk'>
      <driver name='qemu' type='qcow2'/>
      <source file='$disk_qcow2'/>
      <target dev='vda' bus='virtio'/>
    </disk>
    <serial type='pty'>
      <log file='$serial_log' append='off'/>
      <target type='isa-serial' port='0'/>
    </serial>
    <console type='pty'><target type='serial' port='0'/></console>
    <graphics type='spice' autoport='yes' listen='127.0.0.1'/>
    <video><model type='vga'/></video>
    <interface type='user'>
      <model type='virtio'/>
      <mac address='52:54:00:12:34:56'/>
    </interface>
    <input type='tablet' bus='usb'/>
  </devices>
</domain>
EOF
    rm -f "$serial_log"
    virsh create "$xml" >/dev/null
    rm -f "$xml"
    local deadline=$((SECONDS + timeout_s))
    while virsh dominfo "$domain" >/dev/null 2>&1; do
        if [ "$SECONDS" -ge "$deadline" ]; then
            echo "error: timed out waiting for $domain" >&2
            virsh destroy "$domain" >/dev/null 2>&1 || true
            return 1
        fi
        sleep 0.2
    done
    return 0
}

echo "== [3/5] UEFI boot with systemd-boot, default runix-arch-test.conf (runix.boot_test=1)"
run_vm "$DOMAIN" "$SERIAL_LOG" 180
echo "domain $DOMAIN powered off"

echo "== [4/5] assertions from the disk-booted runix VM"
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
require "runix: runix "
require "loaded 17 unit(s)"
require "cgroups active: /sys/fs/cgroup/runix"
require "started dbus-broker.service (pid "
require "started elogind.service (pid "
require "started polkit.service (pid "
require "started modules-load.service (pid "
require "started sysctl.service (pid "
require "started udev.service (pid "
require "started udev-trigger.service (pid "
require "started seatd.service (pid "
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
require "INTERACTIVE_TEST: dns ok"
require "INTERACTIVE_TEST: pacman sync ok"
require "INTERACTIVE_TEST: package install ok (sl="
require "INTERACTIVE_TEST: dbus activation ok"
require "INTERACTIVE_TEST: sudo ok"
require "INTERACTIVE_TEST: /dev/uinput ok"
require "INTERACTIVE_TEST: dynamic unit start/status ok"
require "INTERACTIVE_TEST: boot sync ok"
require "INTERACTIVE_TEST: journal dir ok"
require "INTERACTIVE_TEST: bash completion ok"
require "INTERACTIVE_TEST: docker daemon ok"
require "INTERACTIVE_TEST: docker run ok"
require "INTERACTIVE_TEST: docker: Hello from Docker!"
require "INTERACTIVE_TEST: no journald ok"
require "INTERACTIVE_TEST: modules-load shim ok"
require "INTERACTIVE_TEST: persistent log ok"
require "INTERACTIVE_TEST: state directory ok"
require "INTERACTIVE_TEST: socket activation ok"
require "INTERACTIVE_TEST: reload ok"
require "INTERACTIVE_TEST: PASSED"
require "control request POWEROFF -> OK"
require "control requested shutdown (PowerOff)"
require "calling reboot syscall (PowerOff)"
if grep -qa "scheduling restart of niri.service" "$SERIAL_LOG"; then
    echo "FAIL: niri.service restarted during boot test" >&2
    missing=1
else
    echo "PASS: niri.service did not crash-loop"
fi

if [ "$missing" -ne 0 ]; then
    echo "== BOOTLOADER TEST FAILED" >&2
    exit 1
fi
echo "== BOOTLOADER TEST (runix.boot_test=1) PASSED"

echo "== [5/5] second UEFI boot with generated normal entry runix-arch.conf + login screenshot"
printf 'default runix-arch.conf\ntimeout 4\n' > "$WORK_DIR/loader-normal.conf"
mcopy -o -i "$esp_img" "$WORK_DIR/loader-normal.conf" ::/loader/loader.conf

# Rebuild a copy of the disk with the updated ESP (same root partition).
qemu-img convert -O raw "$disk_qcow2" "$disk_raw"
dd if="$esp_img" of="$disk_raw" bs=512 seek=2048 conv=notrunc status=none
qemu-img convert -f raw -O qcow2 "$disk_raw" "$WORK_DIR/disk-normal.qcow2"
rm -f "$disk_raw"

rm -f "$ovmf_vars" "$SERIAL_LOG_NORMAL"
XML="$(mktemp "${TMPDIR:-/tmp}/runix-arch-bootloader-normal.XXXXXX.xml")"
cat > "$XML" <<EOF
<domain type='kvm'>
  <name>$DOMAIN_NORMAL</name>
  <memory unit='MiB'>2048</memory>
  <vcpu>2</vcpu>
  <os>
    <type arch='x86_64' machine='q35'>hvm</type>
    <loader readonly='yes' type='pflash'>$OVMF_CODE</loader>
    <nvram template='$OVMF_VARS'>$ovmf_vars</nvram>
    <boot dev='hd'/>
  </os>
  <features><acpi/></features>
  <on_poweroff>destroy</on_poweroff>
  <on_reboot>destroy</on_reboot>
  <on_crash>destroy</on_crash>
  <devices>
    <disk type='file' device='disk'>
      <driver name='qemu' type='qcow2'/>
      <source file='$WORK_DIR/disk-normal.qcow2'/>
      <target dev='vda' bus='virtio'/>
    </disk>
    <serial type='pty'>
      <log file='$SERIAL_LOG_NORMAL' append='off'/>
      <target type='isa-serial' port='0'/>
    </serial>
    <console type='pty'><target type='serial' port='0'/></console>
    <graphics type='spice' autoport='yes' listen='127.0.0.1'/>
    <video><model type='vga'/></video>
    <interface type='user'>
      <model type='virtio'/>
      <mac address='52:54:00:12:34:56'/>
    </interface>
    <input type='tablet' bus='usb'/>
  </devices>
</domain>
EOF
virsh create "$XML" >/dev/null
rm -f "$XML"
deadline=$((SECONDS + 90))
until grep -qa "started getty-tty1.service (pid " "$SERIAL_LOG_NORMAL" 2>/dev/null; do
    if [ "$SECONDS" -ge "$deadline" ]; then
        echo "error: normal boot did not reach getty" >&2
        grep -aE '^runix:' "$SERIAL_LOG_NORMAL" >&2 || true
        virsh destroy "$DOMAIN_NORMAL" >/dev/null 2>&1 || true
        exit 1
    fi
    sleep 0.2
done
sleep 2
virsh screenshot "$DOMAIN_NORMAL" "$SCREENSHOT_NORMAL"
virsh destroy "$DOMAIN_NORMAL" >/dev/null 2>&1 || true
for _ in $(seq 1 30); do
    virsh dominfo "$DOMAIN_NORMAL" >/dev/null 2>&1 || break
    sleep 0.1
done
if [ -s "$SCREENSHOT_NORMAL" ] && file "$SCREENSHOT_NORMAL" | grep -q "PNG image data"; then
    echo "PASS: login screenshot $SCREENSHOT_NORMAL captured"
else
    echo "FAIL: login screenshot missing" >&2
    exit 1
fi
echo "== BOOTLOADER TEST PASSED"
