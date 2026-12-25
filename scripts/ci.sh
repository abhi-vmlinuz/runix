#!/usr/bin/env bash
# Local offline CI: runs the same checks as .github/workflows/ci.yml without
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
