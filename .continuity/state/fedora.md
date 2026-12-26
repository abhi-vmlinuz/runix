# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-26T11:45:06Z
- branch: feat/status-polish
- head: d2edb44 feat: add .socket activation, unit compat directives, persistent log sink, and systemd-free shims
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
M  crates/runix-core/src/protocol.rs
M  crates/runix/src/children.rs
M  crates/runix/src/event_loop.rs
M  crates/runix/src/supervisor.rs
M  crates/runix/tests/control.rs
M  crates/runixctl/src/main.rs
M  man/runixctl.1
M  scripts/arch/interactive-boot-test.sh
D  scripts/arch/journald.service
M  scripts/boot-test.sh
M  scripts/build-arch-desktop.sh
M  scripts/install-runix-on-arch.sh
M  scripts/patch-runix-on-existing-arch.sh
M  scripts/rootfs-boot-test.sh
M  scripts/virsh-arch-bootloader-test.sh
M  scripts/virsh-arch-interactive-test.sh
M  scripts/virsh-arch-wm-test.sh
M  scripts/virsh-test.sh
## Recent commits
d2edb44 feat: add .socket activation, unit compat directives, persistent log sink, and systemd-free shims
92b35fd chore(continuity): refresh progress for DMS, NetworkManager and kitty findings
f678217 fix: allow wheel NetworkManager polkit actions; document kitty memory
d0d05f6 fix: use dbus-daemon for system bus activation and add NetworkManager/Bluetooth units
d333986 fix: accept Type=dbus, order modules-load before keyd, speed up niri session
1881353 feat: add Fedora GRUB entries for Arch runix and stock Arch
6504226 feat: add runix-niri-session helper for DMS and niri
51e4e53 docs(continuity): record oo7 Secret Service choice and Void/runit notes
