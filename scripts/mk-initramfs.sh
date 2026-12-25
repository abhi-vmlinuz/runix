#!/usr/bin/env bash
# Build a tiny initramfs containing the static runix binary as /init,
# static busybox as /bin/sh plus a few applets, and the boot self-test.
#
# Usage: scripts/mk-initramfs.sh [OUTPUT.cpio.gz]
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${TARGET:-x86_64-unknown-linux-musl}"
RUNIX_BIN="${RUNIX_BIN:-$ROOT_DIR/target/$TARGET/release/runix}"
RUNIXCTL_BIN="${RUNIXCTL_BIN:-$ROOT_DIR/target/$TARGET/release/runixctl}"
BOOT_TEST="${BOOT_TEST:-$ROOT_DIR/scripts/boot-test.sh}"
BUSYBOX="${BUSYBOX:-$(command -v busybox || true)}"
OUT="${1:-$ROOT_DIR/target/initramfs.cpio.gz}"

if [ ! -x "$RUNIX_BIN" ]; then
    echo "error: $RUNIX_BIN not found; run scripts/build-musl.sh first" >&2
    exit 1
fi
if [ ! -x "$RUNIXCTL_BIN" ]; then
    echo "error: $RUNIXCTL_BIN not found; run scripts/build-musl.sh first" >&2
    exit 1
fi
if [ -z "$BUSYBOX" ] || [ ! -x "$BUSYBOX" ]; then
    echo "error: busybox not found (install busybox-static / busybox)" >&2
    exit 1
fi
if ! file "$BUSYBOX" | grep -q 'statically linked'; then
    echo "error: $BUSYBOX is not statically linked" >&2
    exit 1
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/runix-initramfs.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK"/{bin,dev,proc,sys,run,tmp,root,etc/runix/system}
chmod 1777 "$WORK/tmp"

install -m 0755 "$RUNIX_BIN" "$WORK/init"
install -m 0755 "$BUSYBOX" "$WORK/bin/busybox"
install -m 0755 "$RUNIXCTL_BIN" "$WORK/bin/runixctl"
install -m 0755 "$BOOT_TEST" "$WORK/etc/runix/boot-test.sh"
install -m 0644 "$ROOT_DIR/units/boot-demo.service" "$WORK/etc/runix/system/boot-demo.service"

for applet in sh grep sleep cat ls mount umount poweroff reboot; do
    ln -sf busybox "$WORK/bin/$applet"
done

mkdir -p "$(dirname "$OUT")"

# /dev/console must exist in the cpio because the kernel opens it to give
# /init its stdin/stdout/stderr before runix gets a chance to mount devtmpfs.
# fakeroot lets an unprivileged user record the device node in the archive.
(
    cd "$WORK"
    fakeroot sh -c '
        mknod dev/console c 5 1
        chmod 600 dev/console
        find . -print0 | cpio --null -o --format=newc --quiet 2>/dev/null | gzip -9
    '
) > "$OUT"

echo "initramfs written: $OUT ($(stat -c%s "$OUT") bytes)"
