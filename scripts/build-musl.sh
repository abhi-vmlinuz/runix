#!/usr/bin/env bash
# Build static x86_64-unknown-linux-musl binaries for runix and runixctl
# and verify that they have no dynamic shared library dependencies.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${TARGET:-x86_64-unknown-linux-musl}"

cd "$ROOT_DIR"

if ! rustup target list --installed 2>/dev/null | grep -qx "$TARGET"; then
    echo "error: rust target $TARGET is not installed" >&2
    echo "hint:  rustup target add $TARGET" >&2
    exit 1
fi

cargo build --release --target "$TARGET" -p runix -p runixctl

check_static() {
    local bin="$1"
    local out
    out="$(ldd "$bin" 2>&1 || true)"
    echo "== $bin"
    echo "$out"
    case "$out" in
        *"not a dynamic executable"* | *"statically linked"*) ;;
        *)
            echo "error: $bin is not statically linked" >&2
            exit 1
            ;;
    esac
}

for bin in runix runixctl; do
    check_static "$ROOT_DIR/target/$TARGET/release/$bin"
done

echo "static build ok: target/$TARGET/release/{runix,runixctl}"
