# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-26T09:40:21Z
- branch: feat/status-polish
- head: d0d05f6 fix: use dbus-daemon for system bus activation and add NetworkManager/Bluetooth units
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/sessions/2026-12-26-0045-fedora.md
M  docs/milestone15.pdf
M  docs/milestone15.tex
A  scripts/arch/49-runix-wheel-network.rules
M  scripts/build-arch-desktop.sh
M  scripts/install-runix-on-arch.sh
M  scripts/patch-runix-on-existing-arch.sh
M  scripts/virsh-arch-bootloader-test.sh
## Recent commits
d0d05f6 fix: use dbus-daemon for system bus activation and add NetworkManager/Bluetooth units
d333986 fix: accept Type=dbus, order modules-load before keyd, speed up niri session
1881353 feat: add Fedora GRUB entries for Arch runix and stock Arch
6504226 feat: add runix-niri-session helper for DMS and niri
51e4e53 docs(continuity): record oo7 Secret Service choice and Void/runit notes
df6a9a5 docs: add complete CLI reference and document runix help env
1cab661 feat: polish per-unit status with glyphs, colors, metrics and sections
4a97348 chore(continuity): final handoff state for DMS+niri and PR #3
