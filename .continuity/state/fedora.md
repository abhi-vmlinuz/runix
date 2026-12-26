# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-26T11:34:16Z
- branch: feat/status-polish
- head: 92b35fd chore(continuity): refresh progress for DMS, NetworkManager and kitty findings
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
M  crates/runix-core/src/units/loader.rs
M  crates/runix-core/src/units/mod.rs
M  crates/runix-core/tests/real_units.rs
M  crates/runix/src/children.rs
M  crates/runix/src/event_loop.rs
M  crates/runix/src/log.rs
M  crates/runix/src/main.rs
A  crates/runix/src/sockets.rs
M  crates/runix/src/supervisor.rs
M  crates/runix/tests/control.rs
M  crates/runix/tests/supervisor.rs
M  crates/runixctl/src/main.rs
M  man/runix.8
M  man/runix.service.5
M  man/runixctl.1
M  scripts/arch/bluetooth.service
M  scripts/arch/dbus-broker.service
M  scripts/arch/interactive-boot-test.sh
M  scripts/arch/modules-load.service
M  scripts/arch/runix-dbus-broker.sh
A  scripts/arch/runix-modules-load.sh
M  scripts/build-arch-desktop.sh
M  scripts/ci.sh
M  scripts/install-runix-on-arch.sh
M  scripts/patch-runix-on-existing-arch.sh
M  scripts/virsh-arch-bootloader-test.sh
M  scripts/virsh-arch-interactive-test.sh
## Recent commits
92b35fd chore(continuity): refresh progress for DMS, NetworkManager and kitty findings
f678217 fix: allow wheel NetworkManager polkit actions; document kitty memory
d0d05f6 fix: use dbus-daemon for system bus activation and add NetworkManager/Bluetooth units
d333986 fix: accept Type=dbus, order modules-load before keyd, speed up niri session
1881353 feat: add Fedora GRUB entries for Arch runix and stock Arch
6504226 feat: add runix-niri-session helper for DMS and niri
51e4e53 docs(continuity): record oo7 Secret Service choice and Void/runit notes
df6a9a5 docs: add complete CLI reference and document runix help env
