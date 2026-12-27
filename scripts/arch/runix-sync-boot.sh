#!/bin/sh
# Sync /boot kernel and initramfs images to the systemd-boot ESP.
# The Arch image keeps /boot on the root filesystem while systemd-boot reads
# /vmlinuz-linux and /initramfs-linux.img from the FAT ESP (label ARCHESP).
# Kernel/firmware updates inside the rootfs must therefore be copied to the
# ESP or the boot menu would keep using the old kernel/initramfs.
#
# Prefers mtools (mcopy), which writes the FAT filesystem directly without
# needing the kernel vfat module or a mount. Falls back to mounting the ESP
# when mtools is not installed.
set -u

src_dir="${RUNIX_BOOT_SRC:-/boot}"
mnt="${RUNIX_ESP_MOUNT:-/run/runix-esp}"
esp_dev="${RUNIX_ESP_DEV:-}"

log() {
    echo "runix-sync-boot: $*"
}

if [ -z "$esp_dev" ]; then
    for cand in /dev/disk/by-label/ARCHESP /dev/disk/by-partlabel/ARCHESP; do
        if [ -e "$cand" ]; then
            esp_dev="$cand"
            break
        fi
    done
fi
if [ -z "$esp_dev" ] || [ ! -e "$esp_dev" ]; then
    log "no ARCHESP device found; skipping"
    exit 0
fi

# If /boot and the ESP are the same filesystem (stock Arch layout), there is
# nothing to copy.
src_dev="$(findmnt -rn -o SOURCE -T "$src_dir" 2>/dev/null | head -1 || true)"
esp_real="$(readlink -f "$esp_dev" 2>/dev/null || printf '%s' "$esp_dev")"
if [ -n "$src_dev" ] && [ "$(readlink -f "$src_dev" 2>/dev/null || printf '%s' "$src_dev")" = "$esp_real" ]; then
    log "$src_dir is already on $esp_dev; nothing to sync"
    exit 0
fi

copy_to_dir() {
    dest_dir="$1"
    rc=0
    copied=0
    for f in "$src_dir"/vmlinuz-* "$src_dir"/initramfs-*.img; do
        [ -f "$f" ] || continue
        dest="$dest_dir/$(basename "$f")"
        if cp -f "$f" "$dest"; then
            log "updated $dest"
            copied=$((copied + 1))
        else
            log "failed to copy $f to $dest"
            rc=1
        fi
    done
    [ "$copied" -gt 0 ] && sync
    return "$rc"
}

# If the ESP is already mounted somewhere, write through that mountpoint.
existing_mp="$(findmnt -rn -o TARGET -S "$esp_dev" 2>/dev/null | head -1 || true)"
if [ -n "$existing_mp" ]; then
    copy_to_dir "$existing_mp"
    exit $?
fi

# Prefer mtools: no kernel vfat driver, no mount, works even when the running
# kernel's modules were upgraded away before a reboot.
if command -v mcopy >/dev/null 2>&1; then
    rc=0
    copied=0
    export MTOOLS_SKIP_CHECK=1
    for f in "$src_dir"/vmlinuz-* "$src_dir"/initramfs-*.img; do
        [ -f "$f" ] || continue
        dest="::/$(basename "$f")"
        if mcopy -o -i "$esp_dev" "$f" "$dest"; then
            log "updated $esp_dev:$dest"
            copied=$((copied + 1))
        else
            log "failed to copy $f to $esp_dev:$dest"
            rc=1
        fi
    done
    [ "$copied" -gt 0 ] && sync
    exit "$rc"
fi

# Fallback: mount the ESP and copy files.
mkdir -p "$mnt" || {
    log "cannot create $mnt"
    exit 0
}
if ! mount -t vfat -o rw "$esp_dev" "$mnt"; then
    log "cannot mount $esp_dev on $mnt; skipping"
    exit 0
fi
copy_to_dir "$mnt"
rc=$?
if ! umount "$mnt"; then
    log "failed to unmount $mnt"
    rc=1
fi
exit "$rc"
