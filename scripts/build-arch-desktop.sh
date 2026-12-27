#!/usr/bin/env bash
# Build an Arch Linux glibc desktop test image (ext4 qcow2) from the official
# Arch cloud image rootfs, with runix as PID 1 and a Wayland session (sway or
# niri) running as the unprivileged `arch` user (uid 1000) via seatd.
#
# Usage:
#   [WM_COMPOSITOR=sway|niri] scripts/build-arch-desktop.sh [OUTPUT.qcow2]
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${TARGET:-x86_64-unknown-linux-musl}"
RUNIX_BIN="${RUNIX_BIN:-$ROOT_DIR/target/$TARGET/release/runix}"
RUNIXCTL_BIN="${RUNIXCTL_BIN:-$ROOT_DIR/target/$TARGET/release/runixctl}"
CACHE_DIR="$ROOT_DIR/target/arch-cache"
ARCH_IMAGE_NAME="Arch-Linux-x86_64-basic.qcow2"
ARCH_IMAGE="$CACHE_DIR/$ARCH_IMAGE_NAME"
ARCH_URL="https://geo.mirror.pkgbuild.com/images/latest/${ARCH_IMAGE_NAME}"
ARCH_SHA256="${ARCH_SHA256:-88c9f42aeb42f14f851371cd64e49764fa470970c2397eb3ad89372a33308ae4}"
WORK_DIR="$ROOT_DIR/target/arch"
ROOTFS_DIR="$WORK_DIR/rootfs"
RAW_IMAGE="$WORK_DIR/arch-desktop.img"
QCOW2_IMAGE="${1:-$WORK_DIR/rootfs-desktop.qcow2}"
PACMAN_CACHE="$CACHE_DIR/pkgs"
IMAGE_SIZE="${IMAGE_SIZE:-5120M}"
WM_COMPOSITOR="${WM_COMPOSITOR:-sway}"
USER_NAME="arch"
USER_UID=1000

case "$WM_COMPOSITOR" in
    sway | niri | xfce | interactive) ;;
    *)
        echo "error: WM_COMPOSITOR must be 'sway', 'niri', 'xfce' or 'interactive'" >&2
        exit 2
        ;;
esac

if [ ! -x "$RUNIX_BIN" ] || [ ! -x "$RUNIXCTL_BIN" ]; then
    "$ROOT_DIR/scripts/build-musl.sh"
fi

mkdir -p "$CACHE_DIR" "$WORK_DIR" "$PACMAN_CACHE"
if [ ! -f "$ARCH_IMAGE" ]; then
    echo "== downloading $ARCH_URL"
    curl -fsSL "$ARCH_URL" -o "$ARCH_IMAGE"
fi
echo "== verifying sha256"
echo "$ARCH_SHA256  $ARCH_IMAGE" | sha256sum -c -

echo "== extracting Arch cloud image rootfs via guestfish"
if [ -d "$ROOTFS_DIR" ]; then
    chmod -R u+w "$ROOTFS_DIR" 2>/dev/null || true
    rm -rf "$ROOTFS_DIR"
fi
mkdir -p "$ROOTFS_DIR"
# Extract under fakeroot so setuid/setgid bits (sudo, su, passwd, mount, ...)
# are preserved instead of being stripped by non-root tar extraction.
guestfish --ro -a "$ARCH_IMAGE" -i tar-out / - | fakeroot -- tar -xf - -C "$ROOTFS_DIR"
chmod u+w "$ROOTFS_DIR"
rm -f "$ROOTFS_DIR/etc/resolv.conf"
cp /etc/resolv.conf "$ROOTFS_DIR/etc/resolv.conf"

echo "== configuring pacman for user-namespace build"
python3 - "$ROOTFS_DIR/etc/pacman.conf" <<'PY'
import sys
from pathlib import Path
p = Path(sys.argv[1])
s = p.read_text()
s = s.replace("DownloadUser = alpm", "#DownloadUser = alpm")
s = s.replace("\nCheckSpace\n", "\n#CheckSpace\n")
import re
s = re.sub(r"^SigLevel\s*=.*$", "SigLevel = Never", s, flags=re.M)
s = re.sub(r"^LocalFileSigLevel\s*=.*$", "LocalFileSigLevel = Never", s, flags=re.M)
p.write_text(s)
PY

mkdir -p "$ROOTFS_DIR/var/cache/pacman/pkg"
if compgen -G "$PACMAN_CACHE/*.pkg.tar.*" >/dev/null; then
    echo "== seeding pacman cache"
    cp -a "$PACMAN_CACHE/." "$ROOTFS_DIR/var/cache/pacman/pkg/"
fi

echo "== installing niri, sway, foot, seatd, mesa, fonts with pacman"
if ! unshare -r chroot "$ROOTFS_DIR" /bin/sh -c '
    export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
    pacman -Sy --noconfirm --needed \
        niri sway swaybg foot foot-terminfo ttf-dejavu mesa seatd grim \
        xorg-server xorg-xinit xf86-video-vesa xf86-input-libinput \
        xfce4-session xfwm4 xfce4-panel xfce4-settings xfce4-terminal \
        xfdesktop thunar polkit polkit-gnome dbus kexec-tools dhcpcd docker \
        bash-completion linux-firmware mtools \
        accountsservice oo7 pipewire pipewire-pulse wireplumber \
        xdg-desktop-portal-gtk xdg-desktop-portal-gnome \
        networkmanager bluez bluez-utils
' >"$WORK_DIR/pacman.log" 2>&1; then
    echo "error: pacman failed; log follows:" >&2
    tail -40 "$WORK_DIR/pacman.log" >&2
    exit 1
fi
tail -3 "$WORK_DIR/pacman.log"
cp -a "$ROOTFS_DIR/var/cache/pacman/pkg/." "$PACMAN_CACHE/" 2>/dev/null || true

echo "== installing Artix elogind + libelogind (binary compatible glibc packages)"
ELOGIND_CACHE="$CACHE_DIR/elogind"
mkdir -p "$ELOGIND_CACHE"
for f in libelogind-257.16-1-x86_64.pkg.tar.zst elogind-257.16-1-x86_64.pkg.tar.zst; do
    if [ ! -f "$ELOGIND_CACHE/$f" ]; then
        curl -fsSL "https://mirror1.artixlinux.org/repos/system/os/x86_64/$f" -o "$ELOGIND_CACHE/$f"
    fi
done
tar --zstd -xpf "$ELOGIND_CACHE/libelogind-257.16-1-x86_64.pkg.tar.zst" -C "$ROOTFS_DIR"
tar --zstd -xpf "$ELOGIND_CACHE/elogind-257.16-1-x86_64.pkg.tar.zst" -C "$ROOTFS_DIR"

echo "== wiring pam_elogind into PAM"
python3 - "$ROOTFS_DIR/etc/pam.d" <<'PY'
import sys
from pathlib import Path
pam_dir = Path(sys.argv[1])
for path in sorted(pam_dir.glob("*")):
    if not path.is_file():
        continue
    text = path.read_text()
    new_lines = []
    for line in text.splitlines():
        if "pam_systemd_home.so" in line:
            continue
        if "pam_systemd.so" in line:
            line = line.replace("pam_systemd.so", "pam_elogind.so")
        new_lines.append(line)
    new_text = "\n".join(new_lines) + ("\n" if new_lines else "")
    if new_text != text:
        path.write_text(new_text)
PY

echo "== configuring unprivileged user, groups, machine-id and test passwords"
TEST_PASSWORD="${TEST_PASSWORD:-runix}"
export TEST_PASSWORD
unshare -r chroot "$ROOTFS_DIR" /bin/sh -c '
    export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
    usermod -aG wheel,video,input,render,seat arch
    echo "0123456789abcdef0123456789abcdef" > /etc/machine-id
    echo "runix-arch" > /etc/hostname
    rmdir /home/runix 2>/dev/null || true
    printf "root:%s\narch:%s\n" "$TEST_PASSWORD" "$TEST_PASSWORD" | chpasswd
'

echo "== switching mkinitcpio from systemd hook to udev hook"
if [ -f "$ROOTFS_DIR/etc/mkinitcpio.conf" ]; then
    sed -i 's/^HOOKS=(base systemd autodetect microcode modconf kms keyboard sd-vconsole block filesystems fsck)/HOOKS=(base udev autodetect microcode modconf kms keyboard keymap block filesystems fsck)/' "$ROOTFS_DIR/etc/mkinitcpio.conf"
    # Note: autodetect stays in mkinitcpio.conf so target-side mkinitcpio -P
    # stays lean (~35 MiB instead of 195 MiB). When building in a chroot where
    # root isn't detectable, we still run mkinitcpio without erroring out.
    unshare -rmpf sh -c '
        R="$1"
        mount -t proc proc "$R/proc"
        mount --rbind /sys "$R/sys"
        mount --rbind /dev "$R/dev"
        chroot "$R" /bin/sh -c "
            export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
            kver=\$(ls /usr/lib/modules | grep -v fc45 | head -n1)
            [ -n \"\$kver\" ] && mkinitcpio -k \"\$kver\" -g /boot/initramfs-linux.img -c /etc/mkinitcpio.conf || true
        "
    ' _ "$ROOTFS_DIR"
    chmod 0644 "$ROOTFS_DIR/boot/initramfs-linux.img" 2>/dev/null || true
fi

echo "== copying DRM modules for the host kernel and running depmod"
KVER="$(uname -r)"
MOD_DST="$ROOTFS_DIR/lib/modules/$KVER"
mkdir -p "$MOD_DST/kernel/drivers/gpu/drm/virtio" "$MOD_DST/kernel/drivers/virtio"
for rel in \
    kernel/drivers/gpu/drm/virtio/virtio-gpu.ko.xz \
    kernel/drivers/virtio/virtio_dma_buf.ko.xz \
    kernel/drivers/gpu/drm/tiny/bochs.ko.xz \
    kernel/drivers/net/virtio_net.ko.xz \
    kernel/drivers/net/net_failover.ko.xz \
    kernel/net/core/failover.ko.xz; do
    src="/lib/modules/$KVER/$rel"
    if [ -f "$src" ]; then
        out="$MOD_DST/${rel%.xz}"
        mkdir -p "$(dirname "$out")"
        xz -dc "$src" >"$out"
    fi
done
unshare -r chroot "$ROOTFS_DIR" /bin/sh -c '
    export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
    depmod -a 2>&1 || true
'

echo "== installing runix, runixctl, units and demo assets"
mkdir -p "$ROOTFS_DIR/etc/runix/system" "$ROOTFS_DIR/etc/runix/enabled"
mkdir -p "$ROOTFS_DIR/usr/local/bin" "$ROOTFS_DIR/etc/niri" "$ROOTFS_DIR/etc/runix/sway"
install -m 0755 "$RUNIX_BIN" "$ROOTFS_DIR/sbin/runix"
install -m 0755 "$RUNIXCTL_BIN" "$ROOTFS_DIR/usr/bin/runixctl"
"$ROOT_DIR/scripts/install-docs.sh" "$ROOTFS_DIR"
install -m 0755 "$ROOT_DIR/scripts/runix-wm-demo.sh" "$ROOTFS_DIR/usr/local/bin/runix-wm-demo"
install -m 0755 "$ROOT_DIR/scripts/arch/runix-dbus-broker.sh" "$ROOTFS_DIR/usr/local/bin/runix-dbus-broker"
install -m 0755 "$ROOT_DIR/scripts/arch/runix-modules-load.sh" "$ROOTFS_DIR/usr/local/bin/runix-modules-load"
install -m 0755 "$ROOT_DIR/scripts/arch/runix-network.sh" "$ROOTFS_DIR/usr/local/bin/runix-network"
install -m 0755 "$ROOT_DIR/scripts/arch/runix-sync-boot.sh" "$ROOTFS_DIR/usr/local/bin/runix-sync-boot"
install -m 0755 "$ROOT_DIR/scripts/arch/runix-niri-session.sh" "$ROOTFS_DIR/usr/local/bin/runix-niri-session"
install -m 0755 "$ROOT_DIR/scripts/arch/runix-niri-capture.sh" "$ROOTFS_DIR/usr/local/bin/runix-niri-capture"
mkdir -p "$ROOTFS_DIR/etc/pacman.d/hooks"
install -m 0644 "$ROOT_DIR/scripts/arch/runix-esp-sync.hook" "$ROOTFS_DIR/etc/pacman.d/hooks/95-runix-esp-sync.hook"
install -m 0644 "$ROOT_DIR/scripts/niri-config.kdl" "$ROOTFS_DIR/etc/niri/config.kdl"
install -m 0644 "$ROOT_DIR/scripts/sway-config" "$ROOTFS_DIR/etc/runix/sway/config"
install -m 0644 "$ROOT_DIR/scripts/arch/user-runtime-dir.service" "$ROOTFS_DIR/etc/runix/system/user-runtime-dir.service"
install -m 0644 "$ROOT_DIR/scripts/arch/dbus-broker.service" "$ROOTFS_DIR/etc/runix/system/dbus-broker.service"
install -m 0644 "$ROOT_DIR/scripts/arch/drm-perms.service" "$ROOTFS_DIR/etc/runix/system/drm-perms.service"
install -m 0644 "$ROOT_DIR/scripts/arch/control-socket-perms.service" "$ROOTFS_DIR/etc/runix/system/control-socket-perms.service"
install -m 0644 "$ROOT_DIR/scripts/arch/niri-capture.service" "$ROOTFS_DIR/etc/runix/system/niri-capture.service"
install -m 0644 "$ROOT_DIR/scripts/arch/elogind.service" "$ROOTFS_DIR/etc/runix/system/elogind.service"
install -m 0644 "$ROOT_DIR/scripts/arch/accounts-daemon.service" "$ROOTFS_DIR/etc/runix/system/accounts-daemon.service"
install -m 0644 "$ROOT_DIR/scripts/arch/polkit.service" "$ROOTFS_DIR/etc/runix/system/polkit.service"
install -m 0644 "$ROOT_DIR/scripts/arch/xorg.service" "$ROOTFS_DIR/etc/runix/system/xorg.service"
install -m 0644 "$ROOT_DIR/scripts/arch/xfce.service" "$ROOTFS_DIR/etc/runix/system/xfce.service"
install -m 0644 "$ROOT_DIR/scripts/arch/session-check.service" "$ROOTFS_DIR/etc/runix/system/session-check.service"
install -m 0644 "$ROOT_DIR/scripts/arch/getty-tty1.service" "$ROOTFS_DIR/etc/runix/system/getty-tty1.service"
install -m 0644 "$ROOT_DIR/scripts/arch/network.service" "$ROOTFS_DIR/etc/runix/system/network.service"
install -m 0644 "$ROOT_DIR/scripts/arch/modules-load.service" "$ROOTFS_DIR/etc/runix/system/modules-load.service"
install -m 0644 "$ROOT_DIR/scripts/arch/sysctl.service" "$ROOTFS_DIR/etc/runix/system/sysctl.service"
install -m 0644 "$ROOT_DIR/scripts/arch/udev.service" "$ROOTFS_DIR/etc/runix/system/udev.service"
install -m 0644 "$ROOT_DIR/scripts/arch/udev-trigger.service" "$ROOTFS_DIR/etc/runix/system/udev-trigger.service"
install -m 0644 "$ROOT_DIR/scripts/arch/containerd.service" "$ROOTFS_DIR/etc/runix/system/containerd.service"
install -m 0644 "$ROOT_DIR/scripts/arch/docker.service" "$ROOTFS_DIR/etc/runix/system/docker.service"
install -m 0644 "$ROOT_DIR/scripts/arch/NetworkManager.service" "$ROOTFS_DIR/etc/runix/system/NetworkManager.service"
install -m 0644 "$ROOT_DIR/scripts/arch/bluetooth.service" "$ROOTFS_DIR/etc/runix/system/bluetooth.service"
install -m 0644 "$ROOT_DIR/scripts/arch/wpa_supplicant.service" "$ROOTFS_DIR/etc/runix/system/wpa_supplicant.service"
install -m 0644 "$ROOT_DIR/scripts/arch/49-runix-wheel-network.rules" "$ROOTFS_DIR/usr/share/polkit-1/rules.d/49-runix-wheel-network.rules"
mkdir -p "$ROOTFS_DIR/etc/udev/rules.d"
# Mask systemd's vconsole udev rule so vtcon add events do not invoke systemctl.
ln -sf /dev/null "$ROOTFS_DIR/etc/udev/rules.d/90-vconsole.rules"
mkdir -p "$ROOTFS_DIR/etc/modules-load.d" "$ROOTFS_DIR/etc/sysctl.d"
install -m 0644 "$ROOT_DIR/scripts/arch/modules-dev.conf" "$ROOTFS_DIR/etc/modules-load.d/runix-dev.conf"
install -m 0644 "$ROOT_DIR/scripts/arch/sysctl-dev.conf" "$ROOTFS_DIR/etc/sysctl.d/99-runix-dev.conf"
install -m 0755 "$ROOT_DIR/scripts/arch/interactive-boot-test.sh" "$ROOTFS_DIR/etc/runix/boot-test.sh"
mkdir -p "$ROOTFS_DIR/home/arch/.config/autostart"
install -m 0644 "$ROOT_DIR/scripts/arch/runix-demo.desktop" "$ROOTFS_DIR/home/arch/.config/autostart/runix-demo.desktop"
install -m 0644 "$ROOT_DIR/scripts/arch/polkit-agent.desktop" "$ROOTFS_DIR/home/arch/.config/autostart/polkit-agent.desktop"
install -m 0644 "$ROOT_DIR/scripts/arch/sway.service" "$ROOTFS_DIR/etc/runix/system/sway.service"
install -m 0644 "$ROOT_DIR/scripts/arch/niri.service" "$ROOTFS_DIR/etc/runix/system/niri.service"
install -m 0644 "$ROOT_DIR/units/seatd.service" "$ROOTFS_DIR/etc/runix/system/seatd.service"
install -m 0644 "$ROOT_DIR/units/drm.service" "$ROOTFS_DIR/etc/runix/system/drm.service"

# Enabled units: native runix units plus real Arch systemd units (sshd).
if [ "$WM_COMPOSITOR" = "xfce" ]; then
    for unit in user-runtime-dir.service dbus-broker.service elogind.service polkit.service control-socket-perms.service xorg.service xfce.service session-check.service; do
        ln -sfn "/etc/runix/system/$unit" "$ROOTFS_DIR/etc/runix/enabled/$unit"
    done
elif [ "$WM_COMPOSITOR" = "interactive" ]; then
    for unit in user-runtime-dir.service dbus-broker.service elogind.service polkit.service control-socket-perms.service modules-load.service sysctl.service udev.service udev-trigger.service network.service getty-tty1.service containerd.service docker.service; do
        ln -sfn "/etc/runix/system/$unit" "$ROOTFS_DIR/etc/runix/enabled/$unit"
    done
else
    for unit in user-runtime-dir.service dbus-broker.service seatd.service drm.service drm-perms.service control-socket-perms.service "${WM_COMPOSITOR}.service"; do
        ln -sfn "/etc/runix/system/$unit" "$ROOTFS_DIR/etc/runix/enabled/$unit"
    done
    if [ "$WM_COMPOSITOR" = "niri" ]; then
        ln -sfn "/etc/runix/system/niri-capture.service" "$ROOTFS_DIR/etc/runix/enabled/niri-capture.service"
    fi
fi
ln -sfn "/usr/lib/systemd/system/sshdgenkeys.service" "$ROOTFS_DIR/etc/runix/enabled/sshdgenkeys.service"
ln -sfn "/usr/lib/systemd/system/sshd.service" "$ROOTFS_DIR/etc/runix/enabled/sshd.service"

chmod 1777 "$ROOTFS_DIR/tmp" "$ROOTFS_DIR/var/tmp" 2>/dev/null || true

mkdir -p "$WORK_DIR/boot"
cp "$ROOTFS_DIR/boot/vmlinuz-linux" "$WORK_DIR/boot/vmlinuz-linux"
cp "$ROOTFS_DIR/boot/initramfs-linux.img" "$WORK_DIR/boot/initramfs-linux.img"

echo "== creating ext4 image ($IMAGE_SIZE)"
rm -f "$RAW_IMAGE"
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
    # systemd package expects /var/log/journal to be 2755 root:systemd-journal
    # (tmpfiles.d/systemd.conf). Unprivileged tar extraction drops the setgid
    # bit, which makes pacman warn on every systemd upgrade.
    if [ -d "$1/var/log/journal" ]; then
        chown 0:"$4" "$1/var/log/journal"
        chmod 2755 "$1/var/log/journal"
    fi
    # D-Bus launch helper must be setuid root, group dbus, mode ---s--x---
    # so dbus-daemon (running as user dbus) can activate system services.
    if [ -e "$1/usr/lib/dbus-daemon-launch-helper" ]; then
        chown 0:"$5" "$1/usr/lib/dbus-daemon-launch-helper"
        chmod 4110 "$1/usr/lib/dbus-daemon-launch-helper"
    fi
    for f in "$1/usr/bin/wall" "$1/usr/bin/write"; do
        if [ -e "$f" ]; then
            chown 0:"$6" "$f"
            chmod 2755 "$f"
        fi
    done
    if [ -e "$1/usr/lib/ssh/ssh-keysign" ]; then
        chown 0:0 "$1/usr/lib/ssh/ssh-keysign"
        chmod 4711 "$1/usr/lib/ssh/ssh-keysign"
    fi
    if [ -d "$1/etc/polkit-1/rules.d" ]; then
        chown 0:"$7" "$1/etc/polkit-1/rules.d"
        chmod 0750 "$1/etc/polkit-1/rules.d"
    fi
    mke2fs -q -t ext4 -F -L runix-arch -d "$1" "$2" "$3"
' sh "$ROOTFS_DIR" "$RAW_IMAGE" "$IMAGE_SIZE" "$JOURNAL_GID" "$DBUS_GID" "$TTY_GID" "$POLKIT_GID"

echo "== converting to qcow2"
rm -f "$QCOW2_IMAGE"
qemu-img convert -f raw -O qcow2 "$RAW_IMAGE" "$QCOW2_IMAGE"
rm -f "$RAW_IMAGE"
echo "arch desktop image written: $QCOW2_IMAGE ($(stat -c%s "$QCOW2_IMAGE") bytes)"
