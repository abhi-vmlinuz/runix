#!/usr/bin/env bash
# Write the prebuilt Arch desktop runix image to an existing root partition and
# populate an existing ESP with systemd-boot, the Arch kernel/initramfs, and
# two entries: stock Arch (systemd) and runix (init=/sbin/runix).
#
# Usage:
#   sudo scripts/write-arch-image-to-partitions.sh <root-part> <esp-part> [--yes]
# Example:
#   sudo scripts/write-arch-image-to-partitions.sh /dev/nvme0n1p6 /dev/nvme0n1p5
#
# WARNING: this destroys all data on both partitions. Run only on the new empty
# partitions you created for Arch (e.g. ARCHROOT and ARCHESP).
#
# Requirements on the host: qemu-img, mkfs.vfat, mtools (mmd/mcopy), e2fsprogs
# (e2fsck/resize2fs), blkid.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="${ARCH_IMAGE:-$ROOT_DIR/target/arch/runix-desktop-interactive.qcow2}"
ROOTFS_DIR="${ROOTFS_DIR:-$ROOT_DIR/target/arch/rootfs}"
BOOT_DIR="${BOOT_DIR:-$ROOT_DIR/target/arch/boot}"
SYSTEMD_BOOT_EFI="${SYSTEMD_BOOT_EFI:-$ROOTFS_DIR/usr/lib/systemd/boot/efi/systemd-bootx64.efi}"
KERNEL_IMAGE="${KERNEL_IMAGE:-$BOOT_DIR/vmlinuz-linux}"
INITRD_IMAGE="${INITRD_IMAGE:-$BOOT_DIR/initramfs-linux.img}"

if [ "$#" -lt 2 ]; then
    echo "usage: sudo $0 <root-partition> <esp-partition> [--yes]" >&2
    echo "example: sudo $0 /dev/nvme0n1p6 /dev/nvme0n1p5" >&2
    exit 2
fi
ROOT_DEV="$1"
ESP_DEV="$2"
ASSUME_YES=0
if [ "${3:-}" = "--yes" ] || [ "${RUNIX_YES:-0}" = "1" ]; then
    ASSUME_YES=1
fi

for path in "$IMAGE" "$SYSTEMD_BOOT_EFI" "$KERNEL_IMAGE" "$INITRD_IMAGE"; do
    if [ ! -f "$path" ]; then
        echo "error: required file not found: $path" >&2
        exit 1
    fi
done

if [ ! -e "$ROOT_DEV" ]; then
    echo "error: root partition not found: $ROOT_DEV" >&2
    exit 1
fi
if [ ! -e "$ESP_DEV" ]; then
    echo "error: ESP partition not found: $ESP_DEV" >&2
    exit 1
fi
if [ "$(readlink -f "$ROOT_DEV")" = "$(readlink -f "$ESP_DEV")" ]; then
    echo "error: root and ESP must be different devices" >&2
    exit 1
fi

if [ -b "$ROOT_DEV" ] || [ -b "$ESP_DEV" ]; then
    if [ "$(id -u)" -ne 0 ]; then
        echo "error: run as root when writing block devices" >&2
        exit 1
    fi
    if [ -n "$(findmnt -n "$ROOT_DEV" 2>/dev/null || true)" ]; then
        echo "error: $ROOT_DEV is mounted; unmount it first" >&2
        exit 1
    fi
    if [ -n "$(findmnt -n "$ESP_DEV" 2>/dev/null || true)" ]; then
        echo "error: $ESP_DEV is mounted; unmount it first" >&2
        exit 1
    fi
fi

size_bytes() {
    if [ -b "$1" ]; then
        blockdev --getsize64 "$1"
    else
        stat -c%s "$1"
    fi
}

# Check the root partition can hold the image.
IMG_VIRTUAL_SIZE="$(qemu-img info --output=json "$IMAGE" | python3 -c 'import json,sys; print(json.load(sys.stdin)["virtual-size"])')"
ROOT_BYTES="$(size_bytes "$ROOT_DEV")"
ESP_BYTES="$(size_bytes "$ESP_DEV")"
if [ "$ROOT_BYTES" -lt "$IMG_VIRTUAL_SIZE" ]; then
    echo "error: $ROOT_DEV is smaller ($ROOT_BYTES bytes) than the image ($IMG_VIRTUAL_SIZE bytes)" >&2
    exit 1
fi

echo "This will OVERWRITE:"
echo "  root partition: $ROOT_DEV ($(numfmt --to=iec "$ROOT_BYTES" 2>/dev/null || echo "$ROOT_BYTES bytes"))"
echo "  ESP partition:  $ESP_DEV ($(numfmt --to=iec "$ESP_BYTES" 2>/dev/null || echo "$ESP_BYTES bytes"))"
echo "  image:           $IMAGE"
echo "  contents:        Arch Linux rootfs with runix as PID 1, Docker, niri/sway/XFCE, getty login"
echo "  test logins:    root / runix   and   arch / runix"
if [ "$ASSUME_YES" -ne 1 ]; then
    printf "Type YES to continue: "
    read -r answer
    if [ "$answer" != "YES" ]; then
        echo "aborted" >&2
        exit 1
    fi
fi

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/runix-write.XXXXXX")"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "== converting $IMAGE to raw"
RAW_IMG="$TMP_DIR/root.raw"
qemu-img convert -f qcow2 -O raw "$IMAGE" "$RAW_IMG"

echo "== writing rootfs to $ROOT_DEV"
dd if="$RAW_IMG" of="$ROOT_DEV" bs=4M conv=fsync,notrunc status=progress

echo "== checking and growing root filesystem"
e2fsck -f -y "$ROOT_DEV" >/dev/null 2>&1 || true
resize2fs "$ROOT_DEV" >/dev/null

ROOT_UUID="$(blkid -s UUID -o value "$ROOT_DEV" || true)"
if [ -z "$ROOT_UUID" ]; then
    echo "error: cannot read filesystem UUID from $ROOT_DEV" >&2
    exit 1
fi
echo "root UUID: $ROOT_UUID"

echo "== formatting ESP $ESP_DEV"
mkfs.vfat -F 32 -n ARCHESP "$ESP_DEV" >/dev/null
mmd -i "$ESP_DEV" ::/EFI ::/EFI/BOOT ::/loader ::/loader/entries
mcopy -i "$ESP_DEV" "$SYSTEMD_BOOT_EFI" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$ESP_DEV" "$KERNEL_IMAGE" ::/vmlinuz-linux
mcopy -i "$ESP_DEV" "$INITRD_IMAGE" ::/initramfs-linux.img

printf 'default runix-arch.conf\ntimeout 4\n' > "$TMP_DIR/loader.conf"
cat > "$TMP_DIR/runix-arch.conf" <<EOF
title   runix on Arch Linux
linux   /vmlinuz-linux
initrd  /initramfs-linux.img
options root=UUID=$ROOT_UUID rw init=/sbin/runix console=ttyS0 console=tty0 quiet loglevel=0 runix.log_level=warn net.ifnames=0
EOF
cat > "$TMP_DIR/arch-stock.conf" <<EOF
title   Arch Linux (systemd)
linux   /vmlinuz-linux
initrd  /initramfs-linux.img
options root=UUID=$ROOT_UUID rw console=ttyS0 console=tty0 quiet loglevel=0 net.ifnames=0
EOF
mcopy -i "$ESP_DEV" "$TMP_DIR/loader.conf" ::/loader/loader.conf
mcopy -i "$ESP_DEV" "$TMP_DIR/runix-arch.conf" ::/loader/entries/runix-arch.conf
mcopy -i "$ESP_DEV" "$TMP_DIR/arch-stock.conf" ::/loader/entries/arch-stock.conf

echo "== ESP contents"
mdir -i "$ESP_DEV" ::/EFI/BOOT ::/loader/entries

if [ -b "$ESP_DEV" ] && [ "$(id -u)" -eq 0 ] && [ -d /sys/firmware/efi/efivars ] \
    && command -v efibootmgr >/dev/null 2>&1; then
    PKNAME="$(lsblk -no PKNAME "$ESP_DEV" | head -1)"
    PARTN="$(lsblk -no PARTN "$ESP_DEV" | head -1)"
    if [ -n "$PKNAME" ] && [ -n "$PARTN" ]; then
        BOOT_LABEL="Arch Linux (runix)"
        # Remove previous entries with the same label so repeated runs stay
        # idempotent (efibootmgr -c always creates a new entry).
        for bootnum in $(efibootmgr 2>/dev/null | grep -F "* ${BOOT_LABEL}" | cut -d'*' -f1 | sed 's/^Boot//' || true); do
            echo "== removing previous UEFI boot entry Boot$bootnum"
            efibootmgr -b "$bootnum" -B >/dev/null 2>&1 || true
        done
        echo "== registering UEFI boot entry (efibootmgr)"
        efibootmgr -c -d "/dev/$PKNAME" -p "$PARTN" -L "$BOOT_LABEL" \
            -l '\EFI\BOOT\BOOTX64.EFI' || echo "warning: efibootmgr failed; use the firmware boot menu (F12/F9/etc.) to pick the ARCHESP entry" >&2
    fi
fi

cat <<EOF

== done.
Reboot and choose the ARCHESP UEFI entry (or "Arch Linux (runix)" in the firmware boot menu).
The systemd-boot menu offers:
  * runix on Arch Linux  (init=/sbin/runix)
  * Arch Linux (systemd) (stock /sbin/init, systemd)

Login on the console: root / runix  or  arch / runix

Optional GRUB entry for the GRUB that owns your menu (e.g. Fedora /etc/grub.d/40_custom):
menuentry 'runix on Arch Linux' --class arch --class gnu-linux --class os \$menuentry_id_option 'runix-arch' {
    search --no-floppy --fs-uuid --set=root $ROOT_UUID
    linux /boot/vmlinuz-linux root=UUID=$ROOT_UUID rw init=/sbin/runix console=ttyS0 console=tty0 quiet loglevel=0 runix.log_level=warn net.ifnames=0
    initrd /boot/initramfs-linux.img
}
EOF
