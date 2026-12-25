#!/bin/sh
# Sync /boot kernel and initramfs images to the systemd-boot ESP.
# The Arch image keeps /boot on the root filesystem while systemd-boot reads
# /vmlinuz-linux and /initramfs-linux.img from the FAT ESP (label ARCHESP).
# Kernel/firmware updates inside the rootfs must therefore be copied to the
# ESP or the boot menu would keep using the old kernel/initramfs.
set -u

src_dir="${RUNIX_BOOT_SRC:-/boot}"
mnt="${RUNIX_ESP_MOUNT:-/run/runix-esp}"
esp_dev="${RUNIX_ESP_DEV:-}"

log() {
    echo "runix-sync-boot: $*"
}

mounted_here=0
if ! mountpoint -q "$mnt" 2>/dev/null; then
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
    mkdir -p "$mnt" || {
        log "cannot create $mnt"
        exit 0
    }
    if ! mount -t vfat -o rw "$esp_dev" "$mnt"; then
        log "cannot mount $esp_dev on $mnt; skipping"
        exit 0
    fi
    mounted_here=1
fi

# If /boot and the ESP are the same filesystem (stock Arch layout), there is
# nothing to copy.
root_src="$(df -P "$src_dir" 2>/dev/null | awk 'NR==2 {print $1}')"
root_esp="$(df -P "$mnt" 2>/dev/null | awk 'NR==2 {print $1}')"
if [ -n "$root_src" ] && [ "$root_src" = "$root_esp" ]; then
    log "$src_dir and $mnt are on the same filesystem ($root_src); nothing to sync"
    if [ "$mounted_here" = 1 ]; then
        umount "$mnt" || true
    fi
    exit 0
fi

rc=0
copied=0
for f in "$src_dir"/vmlinuz-* "$src_dir"/initramfs-*.img; do
    [ -f "$f" ] || continue
    dest="$mnt/$(basename "$f")"
    if cp -f "$f" "$dest"; then
        log "updated $dest"
        copied=$((copied + 1))
    else
        log "failed to copy $f to $dest"
        rc=1
    fi
done
if [ "$copied" -gt 0 ]; then
    sync
fi
if [ "$mounted_here" = 1 ]; then
    if ! umount "$mnt"; then
        log "failed to unmount $mnt"
        rc=1
    fi
fi
exit "$rc"
