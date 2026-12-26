# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-26T11:52:02Z
- branch: feat/status-polish
- head: 42f905b fix: close forking/MAINPID/status-test gaps, add reload, drop journald, and switch mkinitcpio to udev
## Changed files (staged or unstaged)
M  scripts/add-arch-to-fedora-grub.sh
## Recent commits
42f905b fix: close forking/MAINPID/status-test gaps, add reload, drop journald, and switch mkinitcpio to udev
d2edb44 feat: add .socket activation, unit compat directives, persistent log sink, and systemd-free shims
92b35fd chore(continuity): refresh progress for DMS, NetworkManager and kitty findings
f678217 fix: allow wheel NetworkManager polkit actions; document kitty memory
d0d05f6 fix: use dbus-daemon for system bus activation and add NetworkManager/Bluetooth units
d333986 fix: accept Type=dbus, order modules-load before keyd, speed up niri session
1881353 feat: add Fedora GRUB entries for Arch runix and stock Arch
6504226 feat: add runix-niri-session helper for DMS and niri
