#!/usr/bin/env bash
# Patch an existing mounted Arch runix root with the current local runix
# binaries, units, helper scripts and permission fixes.
#
# This is for keeping already-installed packages and user configuration: it
# does NOT run pacman, does NOT download anything, does NOT touch
# /etc/runix/enabled/ (so your enable/disable choices stay), does NOT touch
# user home directories, and does NOT rewrite bootloader entries.
#
# Usage:
#   sudo scripts/patch-runix-on-existing-arch.sh <mounted-root> [<mounted-esp>]
#
# Example (no downloads; preserves packages and configs):
#   sudo mount /dev/nvme0n1p6 /mnt/archroot
#   sudo mount /dev/nvme0n1p5 /mnt/archesps
#   sudo ./scripts/patch-runix-on-existing-arch.sh /mnt/archroot /mnt/archesps
#   sudo umount /mnt/archesps /mnt/archroot
#
# Passing the ESP is optional. When given, the target's current
# /boot/vmlinuz-* and /boot/initramfs-*.img are copied to the ESP so a later
# kernel update installed inside the rootfs also becomes the kernel
# systemd-boot loads.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${1:-}"
ESP="${2:-}"

if [ -z "$TARGET" ] || [ ! -d "$TARGET" ]; then
    echo "usage: $0 <mounted-arch-root> [<mounted-esp>]" >&2
    exit 2
fi
TARGET="$(cd "$TARGET" && pwd -P)"
if [ ! -f "$TARGET/etc/os-release" ] || [ ! -d "$TARGET/etc/runix" ]; then
    echo "error: $TARGET does not look like a runix Arch root" >&2
    exit 1
fi

RUNIX_BIN="${RUNIX_BIN:-$ROOT_DIR/target/x86_64-unknown-linux-musl/release/runix}"
RUNIXCTL_BIN="${RUNIXCTL_BIN:-$ROOT_DIR/target/x86_64-unknown-linux-musl/release/runixctl}"
for b in "$RUNIX_BIN" "$RUNIXCTL_BIN"; do
    if [ ! -x "$b" ]; then
        echo "error: binary not found: $b (run ./scripts/build-musl.sh first)" >&2
        exit 1
    fi
done

SYSTEM_DIR="$TARGET/etc/runix/system"
mkdir -p "$SYSTEM_DIR" "$TARGET/usr/local/bin" "$TARGET/etc/pacman.d/hooks" \
    "$TARGET/etc/modules-load.d"

echo "== installing runix and runixctl into $TARGET"
install -Dm0755 "$RUNIX_BIN" "$TARGET/sbin/runix"
install -Dm0755 "$RUNIXCTL_BIN" "$TARGET/usr/bin/runixctl"
"$ROOT_DIR/scripts/install-docs.sh" "$TARGET"

echo "== updating runix units and helper scripts"
for unit in dbus-broker sysctl udev udev-trigger elogind \
    network wpa_supplicant; do
    install -m0644 "$ROOT_DIR/scripts/arch/$unit.service" "$SYSTEM_DIR/$unit.service"
done
install -Dm0644 "$ROOT_DIR/scripts/arch/systemd-modules-load.service.d/runix-order.conf" \
    "$SYSTEM_DIR/systemd-modules-load.service.d/runix-order.conf"
install -Dm0644 "$ROOT_DIR/scripts/arch/bluetooth.service.d/10-runix-no-condition.conf" \
    "$SYSTEM_DIR/bluetooth.service.d/10-runix-no-condition.conf"
install -Dm0644 "$ROOT_DIR/scripts/arch/dbus.socket.d/10-runix-service.conf" \
    "$SYSTEM_DIR/dbus.socket.d/10-runix-service.conf"
if [ -L "$TARGET/etc/runix/enabled/dbus-broker.service" ] && [ -f "$TARGET/usr/lib/systemd/system/dbus.socket" ]; then
    ln -sfn "/usr/lib/systemd/system/dbus.socket" "$TARGET/etc/runix/enabled/dbus.socket"
fi
# Switch previously enabled custom units to unmodified upstream systemd units.
for unit in containerd.service docker.service bluetooth.service; do
    rm -f "$SYSTEM_DIR/$unit"
    if [ -L "$TARGET/etc/runix/enabled/$unit" ] && [ -f "$TARGET/usr/lib/systemd/system/$unit" ]; then
        ln -sfn "/usr/lib/systemd/system/$unit" "$TARGET/etc/runix/enabled/$unit"
    fi
done
if [ -e "$TARGET/etc/runix/enabled/modules-load.service" ] || [ -L "$TARGET/etc/runix/enabled/modules-load.service" ]; then
    rm -f "$TARGET/etc/runix/enabled/modules-load.service"
    if [ -f "$TARGET/usr/lib/systemd/system/systemd-modules-load.service" ]; then
        ln -sfn "/usr/lib/systemd/system/systemd-modules-load.service" \
            "$TARGET/etc/runix/enabled/systemd-modules-load.service"
    fi
fi
rm -f "$SYSTEM_DIR/modules-load.service" \
    "$TARGET/usr/local/bin/runix-modules-load" \
    "$TARGET/usr/local/bin/runix-dbus-broker" \
    "$TARGET/usr/local/bin/runix-niri-session"
if [ -L "$TARGET/etc/runix/enabled/docker.service" ] && [ -f "$TARGET/usr/lib/systemd/system/docker.socket" ]; then
    ln -sfn "/usr/lib/systemd/system/docker.socket" "$TARGET/etc/runix/enabled/docker.socket"
fi
# Remove obsolete journald, polkit, and accounts-daemon units (polkitd and
# accounts-daemon are D-Bus activated on demand).
rm -f "$TARGET/etc/runix/enabled/journald.service" "$SYSTEM_DIR/journald.service" \
    "$TARGET/etc/runix/enabled/polkit.service" "$SYSTEM_DIR/polkit.service" \
    "$TARGET/etc/runix/enabled/accounts-daemon.service" "$SYSTEM_DIR/accounts-daemon.service" \
    "$TARGET/etc/runix/enabled/control-socket-perms.service" "$SYSTEM_DIR/control-socket-perms.service"
install -m0644 "$ROOT_DIR/scripts/arch/NetworkManager.service" "$SYSTEM_DIR/NetworkManager.service"
install -m0644 "$ROOT_DIR/units/seatd.service" "$SYSTEM_DIR/seatd.service"
if [ -L "$TARGET/etc/runix/enabled/network.service" ]; then
    install -m0755 "$ROOT_DIR/scripts/arch/runix-network.sh" "$TARGET/usr/local/bin/runix-network"
else
    rm -f "$TARGET/usr/local/bin/runix-network"
fi
install -m0755 "$ROOT_DIR/scripts/arch/runix-sync-boot.sh" "$TARGET/usr/local/bin/runix-sync-boot"
install -m0644 "$ROOT_DIR/scripts/arch/runix-esp-sync.hook" "$TARGET/etc/pacman.d/hooks/95-runix-esp-sync.hook"
install -Dm0644 "$ROOT_DIR/scripts/arch/49-runix-wheel-network.rules" "$TARGET/usr/share/polkit-1/rules.d/49-runix-wheel-network.rules"
mkdir -p "$TARGET/etc/udev/rules.d"
# Mask systemd's vconsole udev rule so vtcon add events do not invoke systemctl.
ln -sf /dev/null "$TARGET/etc/udev/rules.d/90-vconsole.rules"
install -m0644 "$ROOT_DIR/scripts/arch/modules-dev.conf" "$TARGET/etc/modules-load.d/runix-dev.conf"
printf 'uinput\n' > "$TARGET/etc/modules-load.d/runix-uinput.conf"

SESSION_USER="${RUNIX_SESSION_USER:-}"
if [ -z "$SESSION_USER" ] && [ -f "$TARGET/etc/passwd" ]; then
    SESSION_USER="$(awk -F: '$3 == 1000 { print $1; exit }' "$TARGET/etc/passwd" || true)"
fi
[ -n "$SESSION_USER" ] || SESSION_USER="arch"
SESSION_UID="$(awk -F: -v u="$SESSION_USER" '$1 == u { print $3; exit }' "$TARGET/etc/passwd" || true)"
[ -n "$SESSION_UID" ] || SESSION_UID=1000
SESSION_GID="$(awk -F: -v u="$SESSION_USER" '$1 == u { print $4; exit }' "$TARGET/etc/passwd" || true)"
[ -n "$SESSION_GID" ] || SESSION_GID="$SESSION_UID"

cat > "$SYSTEM_DIR/user-runtime-dir.service" <<EOF
[Unit]
Description=Create /run/user/${SESSION_UID} (XDG_RUNTIME_DIR) for the unprivileged ${SESSION_USER} user

[Service]
Type=oneshot
Restart=no
ExecStart=/bin/sh -c 'mkdir -p /run/user/${SESSION_UID} && chmod 0755 /run/user && chown ${SESSION_UID}:${SESSION_GID} /run/user/${SESSION_UID} && chmod 0700 /run/user/${SESSION_UID}'
EOF

TARGET_HOSTNAME=""
if [ -f "$TARGET/etc/hostname" ]; then
    TARGET_HOSTNAME="$(tr -d ' \t\r\n' < "$TARGET/etc/hostname" || true)"
fi
if [ -n "$TARGET_HOSTNAME" ]; then
    sed "s|echo runix-arch > /proc/sys/kernel/hostname|echo ${TARGET_HOSTNAME} > /proc/sys/kernel/hostname|" \
        "$ROOT_DIR/scripts/arch/getty-tty1.service" > "$SYSTEM_DIR/getty-tty1.service"
else
    install -m0644 "$ROOT_DIR/scripts/arch/getty-tty1.service" "$SYSTEM_DIR/getty-tty1.service"
fi

echo "== restoring setuid/setgid modes and ownership"
target_gid() {
    awk -F: -v g="$1" '$1 == g { print $3; exit }' "$TARGET/etc/group"
}
set_mode() {
    local path="$1" mode="$2" grp="${3:-}" gid=""
    [ -e "$path" ] || return 0
    if [ -n "$grp" ]; then
        gid="$(target_gid "$grp" || true)"
    fi
    # chown must happen BEFORE chmod: chown(2) clears setuid/setgid bits, so
    # doing chmod first would immediately discard the restored setuid bit.
    if [ -n "$gid" ]; then
        chown "0:$gid" "$path" 2>/dev/null || true
    else
        chown "0:0" "$path" 2>/dev/null || true
    fi
    chmod "$mode" "$path"
}
for b in sudo su passwd chsh chfn mount umount gpasswd newgrp chage ksu; do
    set_mode "$TARGET/usr/bin/$b" 4755 ""
done
set_mode "$TARGET/usr/bin/unix_chkpwd" 6755 ""
set_mode "$TARGET/usr/bin/wall" 2755 tty
set_mode "$TARGET/usr/bin/write" 2755 tty
set_mode "$TARGET/usr/lib/ssh/ssh-keysign" 4711 ""
set_mode "$TARGET/usr/lib/dbus-daemon-launch-helper" 4110 dbus
set_mode "$TARGET/var/log/journal" 2755 systemd-journal

if [ -n "$ESP" ]; then
    if [ ! -d "$ESP" ]; then
        echo "error: ESP directory not found: $ESP" >&2
        exit 1
    fi
    ESP="$(cd "$ESP" && pwd -P)"
    echo "== syncing target /boot kernel/initramfs to ESP $ESP"
    copied=0
    for f in "$TARGET"/boot/vmlinuz-* "$TARGET"/boot/initramfs-*.img; do
        [ -f "$f" ] || continue
        cp -f "$f" "$ESP/$(basename "$f")"
        echo "  updated $ESP/$(basename "$f")"
        copied=$((copied + 1))
    done
    if [ "$copied" -eq 0 ]; then
        echo "error: no kernel/initramfs found in $TARGET/boot" >&2
        exit 1
    fi
    sync
fi

echo "== done. Your enabled units, installed packages, user configs and bootloader entries were not changed."
echo "   Unmount and reboot when ready."
