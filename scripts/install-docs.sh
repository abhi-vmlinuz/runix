#!/usr/bin/env bash
# Install man pages and shell completions into a rootfs/DESTDIR.
# Usage: scripts/install-docs.sh <destdir>
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="${1:-}"

if [ -z "$DEST" ]; then
    echo "usage: $0 <destdir>" >&2
    exit 2
fi

install -Dm0644 "$ROOT_DIR/man/runix.8" "$DEST/usr/share/man/man8/runix.8"
install -Dm0644 "$ROOT_DIR/man/runixctl.1" "$DEST/usr/share/man/man1/runixctl.1"
install -Dm0644 "$ROOT_DIR/man/runix.service.5" "$DEST/usr/share/man/man5/runix.service.5"

install -Dm0644 "$ROOT_DIR/completions/bash/runix" "$DEST/usr/share/bash-completion/completions/runix"
install -Dm0644 "$ROOT_DIR/completions/bash/runixctl" "$DEST/usr/share/bash-completion/completions/runixctl"

install -Dm0644 "$ROOT_DIR/completions/zsh/_runix" "$DEST/usr/share/zsh/site-functions/_runix"
install -Dm0644 "$ROOT_DIR/completions/zsh/_runixctl" "$DEST/usr/share/zsh/site-functions/_runixctl"

install -Dm0644 "$ROOT_DIR/completions/fish/runix.fish" "$DEST/usr/share/fish/vendor_completions.d/runix.fish"
install -Dm0644 "$ROOT_DIR/completions/fish/runixctl.fish" "$DEST/usr/share/fish/vendor_completions.d/runixctl.fish"

install -Dm0644 "$ROOT_DIR/completions/nushell/runix.nu" "$DEST/usr/share/runix/completions/nushell/runix.nu"
install -Dm0644 "$ROOT_DIR/completions/nushell/runixctl.nu" "$DEST/usr/share/runix/completions/nushell/runixctl.nu"

echo "installed man pages and shell completions into $DEST"
