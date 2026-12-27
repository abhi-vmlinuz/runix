# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-27T15:29:29Z
- branch: feat/status-polish
- head: fd85353 chore(grub): keep only runix entry in Fedora GRUB script
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
M  crates/runix-core/src/units/mod.rs
M  crates/runix/src/supervisor.rs
M  crates/runixctl/src/main.rs
M  docs/milestone15.tex
M  scripts/build-arch-desktop.sh
M  scripts/install-runix-on-arch.sh
M  scripts/patch-runix-on-existing-arch.sh
## Recent commits
fd85353 chore(grub): keep only runix entry in Fedora GRUB script
42f905b fix: close forking/MAINPID/status-test gaps, add reload, drop journald, and switch mkinitcpio to udev
d2edb44 feat: add .socket activation, unit compat directives, persistent log sink, and systemd-free shims
92b35fd chore(continuity): refresh progress for DMS, NetworkManager and kitty findings
f678217 fix: allow wheel NetworkManager polkit actions; document kitty memory
d0d05f6 fix: use dbus-daemon for system bus activation and add NetworkManager/Bluetooth units
d333986 fix: accept Type=dbus, order modules-load before keyd, speed up niri session
1881353 feat: add Fedora GRUB entries for Arch runix and stock Arch
