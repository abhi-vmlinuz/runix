#!/usr/bin/env bash
# Local offline CI: runs format check, clippy (deny warnings), unit and
# integration tests, static musl build, and man/completion validation without
# needing GitHub Actions. Pass --vm to also run the KVM VM tests (requires
# /dev/kvm and built images).
#
# Usage: scripts/ci.sh [--vm]
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "== cargo fmt --check"
cargo fmt --all -- --check

echo "== cargo clippy (deny warnings)"
cargo clippy --workspace --all-targets -- -D warnings

echo "== cargo test"
cargo test --workspace

echo "== static musl build"
./scripts/build-musl.sh

echo "== man pages and shell completions"
for f in man/runix.8 man/runixctl.1 man/runix.service.5; do
    groff -man -Tutf8 -ww "$f" >/dev/null
done
bash -n completions/bash/runix completions/bash/runixctl
bash -n scripts/install-runix-on-arch.sh scripts/patch-runix-on-existing-arch.sh scripts/virsh-arch-bootloader-test.sh scripts/write-arch-image-to-partitions.sh scripts/add-arch-to-fedora-grub.sh scripts/arch/runix-network.sh scripts/arch/runix-sync-boot.sh
sh -n scripts/arch/runix-niri-session.sh scripts/arch/runix-modules-load.sh scripts/arch/runix-dbus-broker.sh
if command -v fish >/dev/null 2>&1; then
    fish -n completions/fish/runix.fish completions/fish/runixctl.fish
fi
if command -v zsh >/dev/null 2>&1; then
    zsh -n completions/zsh/_runix completions/zsh/_runixctl
fi

if [ "${1:-}" = "--vm" ]; then
    echo "== Tier 2 initramfs VM test"
    ./scripts/mk-initramfs.sh
    ./scripts/virsh-test.sh

    if [ -f "$ROOT_DIR/target/rootfs.qcow2" ]; then
        echo "== Tier 3 Void rootfs VM test"
        ./scripts/virsh-rootfs-test.sh
    else
        echo "skip: target/rootfs.qcow2 not built (run ./scripts/build-rootfs.sh first)"
    fi

    if [ -f "$ROOT_DIR/target/arch/runix-desktop-interactive.qcow2" ]; then
        echo "== Tier 3 Arch interactive/dev VM test"
        ./scripts/virsh-arch-interactive-test.sh
    else
        echo "skip: target/arch/runix-desktop-interactive.qcow2 not built (run WM_COMPOSITOR=interactive ./scripts/build-arch-desktop.sh)"
    fi
fi

echo "== LOCAL CI PASSED"
