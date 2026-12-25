# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-25T21:50:28Z
- branch: feat/arch-dev-ready
- head: e33b950 fix: reset service umask, use mtools for ESP sync, and report service failure causes
## Changed files (staged or unstaged)
M  .continuity/sessions/2026-12-26-0045-fedora.md
M  scripts/ci.sh
A  scripts/patch-runix-on-existing-arch.sh
## Recent commits
e33b950 fix: reset service umask, use mtools for ESP sync, and report service failure causes
a35b688 fix: preserve setuid bits in Arch image and load uinput for keyd
4c97722 feat: on-demand unit loading, per-unit status, firmware and boot sync
4c1956a fix: generic dhcpcd manager networking, bash-completion, and quiet READY wait
a18abff fix: give getty a real tty, start it first, and quiet background logs
f10c220 fix: deduplicate efibootmgr entries in Arch image writer
8dc678f fix: hide kernel messages fully and keep 4s systemd-boot menu
2193472 fix: make timer tick logging opt-in and tune boot entries
