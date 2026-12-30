#!/usr/bin/env bash
# Build a Void Linux rootfs disk image (qcow2) for the Tier 3 VM test.
#
# Steps:
#   1. download + sha256-verify the Void x86_64 ROOTFS tarball (cached),
#   2. extract it and install nginx/chrony/socat/curl with xbps inside a
#      user-namespace chroot (no host root required),
#   3. install static runix + runixctl, unit files, drop-ins and boot test,
#   4. create an ext4 image with root-owned files (via fakeroot + mke2fs -d)
#      and convert it to qcow2.
#
# Usage: scripts/build-rootfs.sh [OUTPUT.qcow2]
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${TARGET:-x86_64-unknown-linux-musl}"
RUNIX_BIN="${RUNIX_BIN:-$ROOT_DIR/target/$TARGET/release/runix}"
RUNIXCTL_BIN="${RUNIXCTL_BIN:-$ROOT_DIR/target/$TARGET/release/runixctl}"
CACHE_DIR="$ROOT_DIR/target/rootfs-cache"
ROOTFS_DIR="$ROOT_DIR/target/rootfs/void"
RAW_IMAGE="$ROOT_DIR/target/rootfs.img"
QCOW2_IMAGE="${1:-$ROOT_DIR/target/rootfs.qcow2}"
IMAGE_SIZE="${IMAGE_SIZE:-1536M}"
ENABLE_WM="${ENABLE_WM:-0}"
WM_COMPOSITOR="${WM_COMPOSITOR:-niri}"

VOID_RELEASE="20250202"
VOID_FILE="void-x86_64-ROOTFS-${VOID_RELEASE}.tar.xz"
VOID_URL="https://repo-default.voidlinux.org/live/current/${VOID_FILE}"
VOID_SHA256="3f48e6673ac5907a897d913c97eb96edbfb230162731b4016562c51b3b8f1876"

if [ ! -x "$RUNIX_BIN" ] || [ ! -x "$RUNIXCTL_BIN" ]; then
    echo "== building static musl binaries first"
    "$ROOT_DIR/scripts/build-musl.sh"
fi

mkdir -p "$CACHE_DIR"
if [ ! -f "$CACHE_DIR/$VOID_FILE" ]; then
    echo "== downloading $VOID_URL"
    curl -fsSL "$VOID_URL" -o "$CACHE_DIR/$VOID_FILE"
fi
echo "== verifying sha256"
echo "$VOID_SHA256  $CACHE_DIR/$VOID_FILE" | sha256sum -c -

echo "== extracting Void rootfs"
rm -rf "$ROOTFS_DIR"
mkdir -p "$ROOTFS_DIR"
tar -xJpf "$CACHE_DIR/$VOID_FILE" -C "$ROOTFS_DIR"
cp /etc/resolv.conf "$ROOTFS_DIR/etc/resolv.conf"

# Seed the package cache from previous builds so rebuilds don't re-download.
XBPS_CACHE="$CACHE_DIR/xbps"
mkdir -p "$XBPS_CACHE" "$ROOTFS_DIR/var/cache/xbps"
if compgen -G "$XBPS_CACHE/*.xbps" >/dev/null; then
    cp -a "$XBPS_CACHE/." "$ROOTFS_DIR/var/cache/xbps/"
fi

echo "== installing packages with xbps (in a user namespace)"
XBPS_LOG="$ROOT_DIR/target/rootfs-xbps.log"
if ! unshare -r chroot "$ROOTFS_DIR" /bin/sh -c '
    export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
    # Refresh the repository index first so the xbps self-update check sees
    # the current package version.
    xbps-install -Syu xbps
    # ROOTFS is a minimal base: bring its packages in line with the current
    # repo so runtime ABIs (libstdc++/glibc) match newly installed packages.
    xbps-install -Syu -y
    xbps-install -Sy nginx chrony socat curl
    xbps-install -Sy sway swaybg foot seatd mesa mesa-dri kmod libdrm niri grim
' >"$XBPS_LOG" 2>&1; then
    echo "error: xbps-install failed; log follows:" >&2
    tail -40 "$XBPS_LOG" >&2
    exit 1
fi
tail -3 "$XBPS_LOG"
cp -a "$ROOTFS_DIR/var/cache/xbps/." "$XBPS_CACHE/" 2>/dev/null || true


echo "== copying DRM kernel modules for the host kernel and running depmod"
KVER="$(uname -r)"
MOD_SRC="/lib/modules/$KVER"
MOD_DST="$ROOTFS_DIR/lib/modules/$KVER"
for rel in \
    kernel/drivers/gpu/drm/virtio/virtio-gpu.ko.xz \
    kernel/drivers/virtio/virtio_dma_buf.ko.xz \
    kernel/drivers/gpu/drm/tiny/bochs.ko.xz; do
    if [ -f "$MOD_SRC/$rel" ]; then
        out="$MOD_DST/${rel%.xz}"
        mkdir -p "$(dirname "$out")"
        if [ "${rel##*.}" = "xz" ]; then
            xz -dc "$MOD_SRC/$rel" > "$out"
        else
            cp "$MOD_SRC/$rel" "$out"
        fi
    fi
done
unshare -r chroot "$ROOTFS_DIR" /bin/sh -c '
    export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
    depmod -a 2>&1 || true
'

echo "== generating ssh host keys and configuring nginx"
unshare -r chroot "$ROOTFS_DIR" /bin/sh -c '
    export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
    ssh-keygen -A
'

mkdir -p "$ROOTFS_DIR/var/www/runix" "$ROOTFS_DIR/var/lib/nginx"
printf 'RUNIX_NGINX_OK\n' > "$ROOTFS_DIR/var/www/runix/index.html"
cat > "$ROOTFS_DIR/etc/nginx/nginx.conf" <<'EOF'
user nginx;
worker_processes 1;
pid /run/nginx.pid;
error_log /dev/null;

events {
    worker_connections 64;
}

http {
    access_log off;
    include /etc/nginx/mime.types;
    server {
        listen 127.0.0.1:8080;
        root /var/www/runix;
        index index.html;
    }
}
EOF
for d in client_body proxy fastcgi uwsgi scgi; do
    mkdir -p "$ROOTFS_DIR/var/lib/nginx/$d"
    chmod 1777 "$ROOTFS_DIR/var/lib/nginx/$d"
done

echo "== installing runix, runixctl, units, drop-ins and boot test"
mkdir -p "$ROOTFS_DIR/etc/runix/system" "$ROOTFS_DIR/etc/runix/enabled"
install -m 0755 "$RUNIX_BIN" "$ROOTFS_DIR/sbin/runix"
install -m 0755 "$RUNIXCTL_BIN" "$ROOTFS_DIR/bin/runixctl"
"$ROOT_DIR/scripts/install-docs.sh" "$ROOTFS_DIR"
install -m 0644 "$ROOT_DIR/units/nginx.service" "$ROOTFS_DIR/etc/runix/system/nginx.service"
install -m 0644 "$ROOT_DIR/units/sshd.service" "$ROOTFS_DIR/etc/runix/system/sshd.service"
install -m 0644 "$ROOT_DIR/units/chronyd.service" "$ROOTFS_DIR/etc/runix/system/chronyd.service"

cat > "$ROOTFS_DIR/etc/runix/system/notify-demo.service" <<'EOF'
[Unit]
Description=sd_notify demo service using socat

[Service]
Type=notify
Restart=no
ExecStart=/bin/sh -c '{ echo READY=1; echo "STATUS=rootfs notify demo ready"; sleep 1; } | socat -u - UNIX-SENDTO:$$NOTIFY_SOCKET; exec sleep 300'
EOF

cat > "$ROOTFS_DIR/etc/runix/system/oneshot.service" <<'EOF'
[Unit]
Description=Rootfs oneshot marker

[Service]
Type=oneshot
Restart=no
ExecStart=/bin/sh -c 'echo rootfs-oneshot-ran; echo ROOTFS_ONESHOT_OK > /run/oneshot-ran'
EOF

# /run is a fresh tmpfs in the guest, so create runtime directories via drop-ins.
mkdir -p "$ROOTFS_DIR/etc/runix/system/sshd.service.d"
cat > "$ROOTFS_DIR/etc/runix/system/sshd.service.d/10-runix-rootfs.conf" <<'EOF'
[Service]
ExecStartPre=/bin/mkdir -p /run/sshd
EOF

mkdir -p "$ROOTFS_DIR/etc/runix/system/chronyd.service.d"
cat > "$ROOTFS_DIR/etc/runix/system/chronyd.service.d/10-runix-rootfs.conf" <<'EOF'
[Service]
ExecStartPre=/bin/mkdir -p /run/chrony
EOF


echo "== installing WM demo assets (niri / sway fallback)"
mkdir -p "$ROOTFS_DIR/usr/local/bin" "$ROOTFS_DIR/etc/niri" "$ROOTFS_DIR/etc/runix/sway"
install -m 0755 "$ROOT_DIR/scripts/runix-wm-demo.sh" "$ROOTFS_DIR/usr/local/bin/runix-wm-demo"
install -m 0755 "$ROOT_DIR/scripts/runix-niri-capture.sh" "$ROOTFS_DIR/usr/local/bin/runix-niri-capture"
install -m 0644 "$ROOT_DIR/scripts/niri-config.kdl" "$ROOTFS_DIR/etc/niri/config.kdl"
install -m 0644 "$ROOT_DIR/scripts/sway-config" "$ROOTFS_DIR/etc/runix/sway/config"
install -m 0644 "$ROOT_DIR/units/seatd.service" "$ROOTFS_DIR/etc/runix/system/seatd.service"
install -m 0644 "$ROOT_DIR/units/drm.service" "$ROOTFS_DIR/etc/runix/system/drm.service"
install -m 0644 "$ROOT_DIR/units/niri.service" "$ROOTFS_DIR/etc/runix/system/niri.service"
install -m 0644 "$ROOT_DIR/units/sway.service" "$ROOTFS_DIR/etc/runix/system/sway.service"
install -m 0644 "$ROOT_DIR/units/niri-capture.service" "$ROOTFS_DIR/etc/runix/system/niri-capture.service"

if [ "$ENABLE_WM" = "1" ]; then
    echo "== enabling WM units (seatd, drm, ${WM_COMPOSITOR})"
    for unit in seatd.service drm.service "${WM_COMPOSITOR}.service"; do
        ln -sfn "/etc/runix/system/$unit" "$ROOTFS_DIR/etc/runix/enabled/$unit"
    done
    if [ "$WM_COMPOSITOR" = "niri" ]; then
        ln -sfn "/etc/runix/system/niri-capture.service" "$ROOTFS_DIR/etc/runix/enabled/niri-capture.service"
    fi
fi

install -m 0755 "$ROOT_DIR/scripts/rootfs-boot-test.sh" "$ROOTFS_DIR/etc/runix/boot-test.sh"

for unit in nginx.service sshd.service chronyd.service notify-demo.service oneshot.service; do
    ln -sfn "/etc/runix/system/$unit" "$ROOTFS_DIR/etc/runix/enabled/$unit"
done

echo "== creating ext4 image ($IMAGE_SIZE)"
rm -f "$RAW_IMAGE"
fakeroot -- sh -c '
    chown -R 0:0 "$1"
    mke2fs -q -t ext4 -F -L runix-root -d "$1" "$2" "$3"
' sh "$ROOTFS_DIR" "$RAW_IMAGE" "$IMAGE_SIZE"

echo "== converting to qcow2"
rm -f "$QCOW2_IMAGE"
qemu-img convert -f raw -O qcow2 "$RAW_IMAGE" "$QCOW2_IMAGE"
rm -f "$RAW_IMAGE"
echo "rootfs image written: $QCOW2_IMAGE ($(stat -c%s "$QCOW2_IMAGE") bytes)"
