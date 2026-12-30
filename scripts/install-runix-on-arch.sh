#!/usr/bin/env bash
# Idempotent installer/updater for runix on Arch Linux.
#
# Usage: sudo scripts/install-runix-on-arch.sh [TARGET_ROOT]
#        TARGET_ROOT defaults to /.
#        For a mounted target, e.g.: sudo scripts/install-runix-on-arch.sh /mnt
#
# What it does (safe to re-run):
#   * installs /sbin/runix and /usr/bin/runixctl (static musl binaries)
#   * installs man pages and bash/zsh/fish/nushell completions
#   * installs native units into <target>/etc/runix/system/
#   * recreates enabled symlinks in <target>/etc/runix/enabled/ for the core
#     unit set (dbus-broker, elogind, udev, modules-load,
#     sysctl, seatd, network (dhcpcd), getty, sshd, docker/containerd, niri)
#   * keeps <target>/sbin/init untouched and writes a separate bootloader entry
#     for systemd-boot and GRUB using init=/sbin/runix
#
# Environment knobs:
#   RUNIX_BIN            path to static runix binary (default target/x86_64-unknown-linux-musl/release/runix)
#   RUNIXCTL_BIN         path to static runixctl binary
#   RUNIX_SESSION_USER   desktop session user (default: uid 1000 user from target /etc/passwd, else "arch")
#   RUNIX_SESSION_UID    uid for the session user (default: from passwd, else 1000)
#   RUNIX_SESSION_GID    gid for the session user (default: from passwd, else uid)
#   RUNIX_NETWORK        space-separated: dhcpcd (default), networkmanager, iwd
#   RUNIX_ROOT_UUID      override root filesystem UUID used in bootloader entries
#   RUNIX_ROOTFLAGS      override extra mount options (e.g. rootflags=subvol=@)
#   RUNIX_EXTRA_CMDLINE  extra kernel command line arguments for the runix entry
#   RUNIX_SKIP_BOOTLOADER=1  do not generate bootloader entry files
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${1:-/}"
if [ ! -d "$TARGET" ]; then
    echo "error: target root '$TARGET' does not exist" >&2
    exit 1
fi
TARGET="$(cd "$TARGET" && pwd -P)"
if [ "$TARGET" = "/" ]; then
    TARGET_PREFIX=""
else
    TARGET_PREFIX="${TARGET%/}"
fi

if [ "$(id -u)" -ne 0 ]; then
    echo "error: this script must be run as root (it writes into $TARGET)" >&2
    exit 1
fi

if [ -f "$TARGET/etc/os-release" ]; then
    if ! grep -q '^ID=arch' "$TARGET/etc/os-release"; then
        echo "warning: $TARGET does not look like Arch Linux (no ID=arch in /etc/os-release)" >&2
    fi
else
    echo "warning: $TARGET/etc/os-release not found; continuing anyway" >&2
fi

TARGET_TRIPLE="${TARGET_TRIPLE:-x86_64-unknown-linux-musl}"
RUNIX_BIN="${RUNIX_BIN:-$ROOT_DIR/target/$TARGET_TRIPLE/release/runix}"
RUNIXCTL_BIN="${RUNIXCTL_BIN:-$ROOT_DIR/target/$TARGET_TRIPLE/release/runixctl}"

for b in "$RUNIX_BIN" "$RUNIXCTL_BIN"; do
    if [ ! -x "$b" ]; then
        echo "error: binary not found or not executable: $b" >&2
        echo "hint:  run ./scripts/build-musl.sh first" >&2
        exit 1
    fi
done

in_target() {
    printf '%s%s' "$TARGET_PREFIX" "$1"
}

SESSION_USER="${RUNIX_SESSION_USER:-}"
if [ -z "$SESSION_USER" ] && [ -f "$TARGET/etc/passwd" ]; then
    SESSION_USER="$(awk -F: '$3 == 1000 { print $1; exit }' "$TARGET/etc/passwd" || true)"
fi
[ -n "$SESSION_USER" ] || SESSION_USER="arch"
SESSION_UID="${RUNIX_SESSION_UID:-}"
if [ -z "$SESSION_UID" ] && [ -f "$TARGET/etc/passwd" ]; then
    SESSION_UID="$(awk -F: -v u="$SESSION_USER" '$1 == u { print $3; exit }' "$TARGET/etc/passwd" || true)"
fi
[ -n "$SESSION_UID" ] || SESSION_UID=1000
SESSION_GID="${RUNIX_SESSION_GID:-}"
if [ -z "$SESSION_GID" ] && [ -f "$TARGET/etc/passwd" ]; then
    SESSION_GID="$(awk -F: -v u="$SESSION_USER" '$1 == u { print $4; exit }' "$TARGET/etc/passwd" || true)"
fi
[ -n "$SESSION_GID" ] || SESSION_GID="$SESSION_UID"

SYSTEM_DIR="$(in_target /etc/runix/system)"
ENABLED_DIR="$(in_target /etc/runix/enabled)"
mkdir -p "$SYSTEM_DIR" "$ENABLED_DIR"

echo "== installing runix binaries into $TARGET"
install -d "$(in_target /sbin)" "$(in_target /usr/bin)" "$(in_target /usr/local/bin)"
install -m 0755 "$RUNIX_BIN" "$(in_target /sbin/runix)"
install -m 0755 "$RUNIXCTL_BIN" "$(in_target /usr/bin/runixctl)"

echo "== installing man pages and shell completions"
"$ROOT_DIR/scripts/install-docs.sh" "$TARGET"

echo "== installing native units into $SYSTEM_DIR"
install -m 0644 "$ROOT_DIR/scripts/arch/dbus-broker.service" "$SYSTEM_DIR/dbus-broker.service"
install -Dm 0644 "$ROOT_DIR/scripts/arch/systemd-modules-load.service.d/runix-order.conf" "$SYSTEM_DIR/systemd-modules-load.service.d/runix-order.conf"
install -Dm 0644 "$ROOT_DIR/scripts/arch/bluetooth.service.d/10-runix-no-condition.conf" "$SYSTEM_DIR/bluetooth.service.d/10-runix-no-condition.conf"
install -Dm 0644 "$ROOT_DIR/scripts/arch/dbus.socket.d/10-runix-service.conf" "$SYSTEM_DIR/dbus.socket.d/10-runix-service.conf"
install -m 0644 "$ROOT_DIR/scripts/arch/sysctl.service" "$SYSTEM_DIR/sysctl.service"
install -m 0644 "$ROOT_DIR/scripts/arch/udev.service" "$SYSTEM_DIR/udev.service"
install -m 0644 "$ROOT_DIR/scripts/arch/udev-trigger.service" "$SYSTEM_DIR/udev-trigger.service"
install -m 0644 "$ROOT_DIR/scripts/arch/elogind.service" "$SYSTEM_DIR/elogind.service"
# Older releases installed a oneshot that changed the daemon's socket mode and
# a custom modules-load wrapper.
rm -f "$ENABLED_DIR/control-socket-perms.service" "$SYSTEM_DIR/control-socket-perms.service" \
    "$ENABLED_DIR/modules-load.service" "$SYSTEM_DIR/modules-load.service" \
    "$(in_target /usr/local/bin/runix-modules-load)" \
    "$(in_target /usr/local/bin/runix-dbus-broker)" \
    "$(in_target /usr/local/bin/runix-niri-session)"
install -m 0644 "$ROOT_DIR/units/seatd.service" "$SYSTEM_DIR/seatd.service"
install -m 0644 "$ROOT_DIR/scripts/arch/getty-tty1.service" "$SYSTEM_DIR/getty-tty1.service"
install -m 0644 "$ROOT_DIR/scripts/arch/network.service" "$SYSTEM_DIR/network.service"
install -m 0755 "$ROOT_DIR/scripts/arch/runix-sync-boot.sh" "$(in_target /usr/local/bin/runix-sync-boot)"
mkdir -p "$(in_target /etc/modules-load.d)"
printf 'uinput\n' > "$(in_target /etc/modules-load.d/runix-uinput.conf)"
if [ -d "$(in_target /etc/pacman.d)" ]; then
    install -Dm0644 "$ROOT_DIR/scripts/arch/runix-esp-sync.hook" "$(in_target /etc/pacman.d/hooks/95-runix-esp-sync.hook)"
fi
mkdir -p "$(in_target /etc/udev/rules.d)"
ln -sf /dev/null "$(in_target /etc/udev/rules.d/90-vconsole.rules)"

# user-runtime-dir.service is generated with the detected session uid/gid.
cat > "$SYSTEM_DIR/user-runtime-dir.service" <<EOF
[Unit]
Description=Create /run/user/${SESSION_UID} (XDG_RUNTIME_DIR) for ${SESSION_USER}

[Service]
Type=oneshot
Restart=no
ExecStart=/bin/sh -c 'mkdir -p /run/user/${SESSION_UID} && chmod 0755 /run/user && chown ${SESSION_UID}:${SESSION_GID} /run/user/${SESSION_UID} && chmod 0700 /run/user/${SESSION_UID}'
EOF

# getty-tty1.service: set the kernel hostname from /etc/hostname if present.
TARGET_HOSTNAME=""
if [ -f "$TARGET/etc/hostname" ]; then
    TARGET_HOSTNAME="$(tr -d ' \t\r\n' < "$TARGET/etc/hostname" || true)"
fi
if [ -n "$TARGET_HOSTNAME" ]; then
    sed "s|echo runix-arch > /proc/sys/kernel/hostname|echo ${TARGET_HOSTNAME} > /proc/sys/kernel/hostname|" \
        "$ROOT_DIR/scripts/arch/getty-tty1.service" > "$SYSTEM_DIR/getty-tty1.service"
fi

cat > "$SYSTEM_DIR/iwd.service" <<'EOF'
[Unit]
Description=Wireless daemon (iwd)
After=dbus-broker.service

[Service]
Type=simple
Restart=always
RestartSec=500ms
ExecStart=/usr/lib/iwd/iwd
EOF

install -m 0644 "$ROOT_DIR/scripts/arch/NetworkManager.service" "$SYSTEM_DIR/NetworkManager.service"
install -m 0644 "$ROOT_DIR/scripts/arch/wpa_supplicant.service" "$SYSTEM_DIR/wpa_supplicant.service"
install -Dm0644 "$ROOT_DIR/scripts/arch/49-runix-wheel-network.rules" "$(in_target /usr/share/polkit-1/rules.d/49-runix-wheel-network.rules)"

cat > "$SYSTEM_DIR/niri.service" <<EOF
[Unit]
Description=Niri Wayland compositor (runix)
After=seatd.service dbus-broker.service user-runtime-dir.service udev-trigger.service
Requires=seatd.service user-runtime-dir.service

[Service]
Type=simple
Restart=always
RestartSec=500ms
User=${SESSION_USER}
Environment=HOME=/home/${SESSION_USER}
Environment=LANG=C.UTF-8
Environment=XDG_RUNTIME_DIR=/run/user/${SESSION_UID}
Environment=XDG_SESSION_TYPE=wayland
Environment=LIBSEAT_BACKEND=seatd
Environment=SEATD_SOCK=/run/seatd.sock
Environment=NIRI_LOG=info
ExecStart=/usr/sbin/niri
EOF

cat > "$SYSTEM_DIR/sway.service" <<EOF
[Unit]
Description=Sway Wayland compositor (runix)
After=seatd.service dbus-broker.service user-runtime-dir.service udev-trigger.service
Requires=seatd.service user-runtime-dir.service

[Service]
Type=simple
Restart=always
RestartSec=500ms
User=${SESSION_USER}
Environment=HOME=/home/${SESSION_USER}
Environment=LANG=C.UTF-8
Environment=XDG_RUNTIME_DIR=/run/user/${SESSION_UID}
Environment=XDG_SESSION_TYPE=wayland
Environment=WLR_RENDERER=pixman
Environment=WLR_BACKENDS=drm,libinput
Environment=WLR_LIBINPUT_NO_DEVICES=1
Environment=WLR_NO_HARDWARE_CURSORS=1
Environment=LIBSEAT_BACKEND=seatd
Environment=SEATD_SOCK=/run/seatd.sock
ExecStart=/usr/sbin/sway
EOF

echo "== configuring enabled units in $ENABLED_DIR"
# Remove only runix-managed entries, then recreate the selected set.
MANAGED_UNITS="user-runtime-dir.service journald.service dbus.socket dbus-broker.service modules-load.service systemd-modules-load.service sysctl.service udev.service udev-trigger.service seatd.service elogind.service polkit.service network.service iwd.service NetworkManager.service wpa_supplicant.service bluetooth.service containerd.service docker.service docker.socket niri.service sway.service getty-tty1.service sshdgenkeys.service sshd.service"
for unit in $MANAGED_UNITS; do
    rm -f "$ENABLED_DIR/$unit"
done

enable_unit() {
    local unit="$1"
    ln -sfn "/etc/runix/system/$unit" "$ENABLED_DIR/$unit"
}

CORE_UNITS="user-runtime-dir.service dbus-broker.service sysctl.service udev.service udev-trigger.service seatd.service elogind.service getty-tty1.service"
for unit in $CORE_UNITS; do
    enable_unit "$unit"
done
if [ -f "$(in_target /usr/lib/systemd/system/dbus.socket)" ]; then
    ln -sfn "/usr/lib/systemd/system/dbus.socket" "$ENABLED_DIR/dbus.socket"
fi
if [ -f "$(in_target /usr/lib/systemd/system/systemd-modules-load.service)" ]; then
    ln -sfn "/usr/lib/systemd/system/systemd-modules-load.service" "$ENABLED_DIR/systemd-modules-load.service"
fi

NETWORK="${RUNIX_NETWORK:-dhcpcd}"
for net in $NETWORK; do
    case "$net" in
        dhcpcd)
            install -m 0755 "$ROOT_DIR/scripts/arch/runix-network.sh" "$(in_target /usr/local/bin/runix-network)"
            enable_unit network.service
            ;;
        networkmanager) enable_unit NetworkManager.service ;;
        iwd) enable_unit iwd.service ;;
        *)
            echo "warning: unknown RUNIX_NETWORK entry '$net' (use dhcpcd, networkmanager or iwd)" >&2
            ;;
    esac
done

if [ -f "$(in_target /usr/lib/systemd/system/sshd.service)" ] || [ -f "$(in_target /etc/systemd/system/sshd.service)" ]; then
    ln -sfn "/usr/lib/systemd/system/sshd.service" "$ENABLED_DIR/sshd.service"
    ln -sfn "/usr/lib/systemd/system/sshdgenkeys.service" "$ENABLED_DIR/sshdgenkeys.service"
fi
if [ -x "$(in_target /usr/bin/dockerd)" ] && [ -x "$(in_target /usr/bin/containerd)" ]; then
    ln -sfn "/usr/lib/systemd/system/containerd.service" "$ENABLED_DIR/containerd.service"
    ln -sfn "/usr/lib/systemd/system/docker.service" "$ENABLED_DIR/docker.service"
    if [ -f "$(in_target /usr/lib/systemd/system/docker.socket)" ]; then
        ln -sfn "/usr/lib/systemd/system/docker.socket" "$ENABLED_DIR/docker.socket"
    fi
fi
if [ -x "$(in_target /usr/sbin/niri)" ] || [ -x "$(in_target /usr/bin/niri)" ]; then
    enable_unit niri.service
fi

# Warn about packages the enabled units need but that are absent in the target.
MISSING=""
check_bin() {
    local pkg="$1" path="$2"
    if [ ! -x "$(in_target "$path")" ]; then
        MISSING="$MISSING $pkg"
    fi
}
check_bin elogind /usr/lib/elogind/elogind
check_bin polkit /usr/lib/polkit-1/polkitd
check_bin seatd /usr/bin/seatd
check_bin dhcpcd /usr/bin/dhcpcd
check_bin docker /usr/bin/dockerd
check_bin niri /usr/sbin/niri
check_bin util-linux /usr/bin/agetty
if [ -n "$MISSING" ]; then
    echo "warning: missing packages in target for enabled units:$MISSING" >&2
    echo "hint: chroot $TARGET pacman -S$MISSING" >&2
fi
if [ ! -f "$(in_target /usr/share/bash-completion/bash_completion)" ]; then
    echo "hint: bash-completion is not installed in target; runix bash completions need it: chroot $TARGET pacman -S bash-completion" >&2
fi

echo "== /sbin/init left untouched: $(readlink "$TARGET/sbin/init" 2>/dev/null || echo '<regular file>')"

if [ "${RUNIX_SKIP_BOOTLOADER:-0}" = "1" ]; then
    echo "== skipping bootloader entry generation (RUNIX_SKIP_BOOTLOADER=1)"
    exit 0
fi

# ---------------------------------------------------------------- bootloader
echo "== generating bootloader entries (init=/sbin/runix)"
ROOT_UUID="${RUNIX_ROOT_UUID:-}"
if [ -z "$ROOT_UUID" ]; then
    ROOT_UUID="$(findmnt -no UUID -T "$TARGET" 2>/dev/null || true)"
fi
if [ -z "$ROOT_UUID" ]; then
    echo "error: cannot determine root filesystem UUID for $TARGET; set RUNIX_ROOT_UUID" >&2
    exit 1
fi

ROOTFLAGS=""
if [ "${RUNIX_ROOTFLAGS+set}" = "set" ]; then
    # Explicit override: empty string means no extra rootflags.
    ROOTFLAGS="${RUNIX_ROOTFLAGS}"
else
    OPTS="$(findmnt -no OPTIONS -T "$TARGET" 2>/dev/null || true)"
    if [[ "$OPTS" == *subvol=* ]]; then
        SUBVOL="$(printf '%s' "$OPTS" | sed -n 's/.*subvol=\([^,]*\).*/\1/p')"
        [ -n "$SUBVOL" ] && ROOTFLAGS="rootflags=subvol=$SUBVOL"
    fi
fi

KERNEL_NAME=""
if [ -f "$TARGET/boot/vmlinuz-linux" ]; then
    KERNEL_NAME="vmlinuz-linux"
else
    KERNEL_NAME="$(find "$TARGET/boot" -maxdepth 1 -name 'vmlinuz-*' -printf '%f\n' 2>/dev/null | head -1)"
fi
if [ -z "$KERNEL_NAME" ]; then
    echo "warning: no /boot/vmlinuz-* in target; skipping bootloader entry generation" >&2
    exit 0
fi
KERNEL_SUFFIX="${KERNEL_NAME#vmlinuz-}"
INITRD_NAME="initramfs-${KERNEL_SUFFIX}.img"
if [ ! -f "$TARGET/boot/$INITRD_NAME" ]; then
    INITRD_NAME="$(find "$TARGET/boot" -maxdepth 1 -name 'initramfs-*.img' -printf '%f\n' 2>/dev/null | head -1)"
fi
if [ -z "$INITRD_NAME" ]; then
    echo "warning: no /boot/initramfs-*.img in target; skipping bootloader entry generation" >&2
    exit 0
fi

EXTRA_CMDLINE="${RUNIX_EXTRA_CMDLINE:-}"
OPTIONS="root=UUID=$ROOT_UUID rw ${ROOTFLAGS:+$ROOTFLAGS }init=/sbin/runix console=tty0 quiet loglevel=0 runix.log_level=warn${EXTRA_CMDLINE:+ $EXTRA_CMDLINE}"

# The kernel/initrd may live on a separate /boot filesystem (for example the
# ESP mounted at /boot with systemd-boot). GRUB must search that filesystem
# for the kernel while still passing root=UUID=<root filesystem>.
BOOT_UUID="${RUNIX_BOOT_UUID:-}"
if [ -z "$BOOT_UUID" ]; then
    if [ -n "${RUNIX_ROOT_UUID:-}" ]; then
        BOOT_UUID="$ROOT_UUID"
    else
        BOOT_UUID="$(findmnt -no UUID -T "$TARGET/boot" 2>/dev/null || true)"
    fi
fi
[ -n "$BOOT_UUID" ] || BOOT_UUID="$ROOT_UUID"
if [ "$BOOT_UUID" = "$ROOT_UUID" ]; then
    GRUB_KERNEL="/boot/$KERNEL_NAME"
    GRUB_INITRD="/boot/$INITRD_NAME"
else
    GRUB_KERNEL="/$KERNEL_NAME"
    GRUB_INITRD="/$INITRD_NAME"
fi

echo "kernel: /boot/$KERNEL_NAME (GRUB path $GRUB_KERNEL)"
echo "initrd: /boot/$INITRD_NAME (GRUB path $GRUB_INITRD)"
echo "root UUID: $ROOT_UUID"
echo "boot UUID: $BOOT_UUID"
echo "runix kernel options: $OPTIONS"

# --- systemd-boot entry
ESP_DIR=""
for cand in "$TARGET/boot" "$TARGET/efi" "$TARGET/boot/efi"; do
    if [ -d "$cand/loader" ] || [ -d "$cand/EFI" ]; then
        ESP_DIR="$cand"
        break
    fi
done
if [ -z "$ESP_DIR" ]; then
    # Common systemd-boot layout: ESP mounted at /boot.
    ESP_DIR="$TARGET/boot"
fi
mkdir -p "$ESP_DIR/loader/entries"

if [ "$ESP_DIR" = "$TARGET/boot" ]; then
    SD_LINUX="/$KERNEL_NAME"
    SD_INITRD="/$INITRD_NAME"
else
    mkdir -p "$ESP_DIR/runix"
    cp -f "$TARGET/boot/$KERNEL_NAME" "$ESP_DIR/runix/$KERNEL_NAME"
    cp -f "$TARGET/boot/$INITRD_NAME" "$ESP_DIR/runix/$INITRD_NAME"
    SD_LINUX="/runix/$KERNEL_NAME"
    SD_INITRD="/runix/$INITRD_NAME"
fi

SD_ENTRY="$ESP_DIR/loader/entries/runix-arch.conf"
cat > "$SD_ENTRY" <<EOF
title   runix on Arch Linux
linux   $SD_LINUX
initrd  $SD_INITRD
options $OPTIONS
EOF
if [ ! -f "$ESP_DIR/loader/loader.conf" ]; then
    cat > "$ESP_DIR/loader/loader.conf" <<'EOF'
timeout 4
EOF
fi
echo "systemd-boot entry written: ${SD_ENTRY#"$TARGET"}"

# --- GRUB custom entry inside the target
if [ -d "$TARGET/etc/grub.d" ]; then
    GRUB_ENTRY="$TARGET/etc/grub.d/41_runix"
    cat > "$GRUB_ENTRY" <<EOF
#!/bin/sh
exec tail -n +3 \$0
# Generated by runix installer; do not edit unless you keep the guard below.
menuentry 'runix on Arch Linux' --class arch --class gnu-linux --class os \$menuentry_id_option 'runix-arch' {
    search --no-floppy --fs-uuid --set=root $BOOT_UUID
    linux $GRUB_KERNEL $OPTIONS
    initrd $GRUB_INITRD
}
EOF
    chmod 0755 "$GRUB_ENTRY"
    echo "GRUB entry written: /etc/grub.d/41_runix"
    echo "  regenerate target GRUB config with:"
    if [ "$TARGET" = "/" ]; then
        echo "    grub-mkconfig -o /boot/grub/grub.cfg"
    else
        echo "    grub-mkconfig -o $TARGET/boot/grub/grub.cfg  # from matching grub version"
    fi
fi

# --- Print GRUB snippet for the host's GRUB (e.g. Fedora's GRUB managing the menu)
cat <<EOF

== GRUB snippet (for the GRUB that owns your boot menu, e.g. Fedora's /etc/grub.d/40_custom):
menuentry 'runix on Arch Linux' --class arch --class gnu-linux --class os \$menuentry_id_option 'runix-arch' {
    search --no-floppy --fs-uuid --set=root $BOOT_UUID
    linux $GRUB_KERNEL $OPTIONS
    initrd $GRUB_INITRD
}

Then regenerate the GRUB config on the system that owns GRUB: sudo grub2-mkconfig -o /boot/grub2/grub.cfg
(or grub-mkconfig -o /boot/grub/grub.cfg on Arch).

== systemd-boot entry (${SD_ENTRY}):
$(cat "$SD_ENTRY")

Stock /sbin/init was not changed. Choose the runix entry in the boot menu to boot runix,
or choose the normal Arch entry to boot systemd.
EOF
