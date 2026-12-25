# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-25T21:45:06Z
- branch: feat/arch-dev-ready
- head: a35b688 fix: preserve setuid bits in Arch image and load uinput for keyd
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
M  .continuity/sessions/2026-12-26-0045-fedora.md
M  crates/runix/src/children.rs
M  crates/runix/src/logs.rs
M  crates/runix/src/supervisor.rs
M  crates/runix/tests/supervisor.rs
M  docs/milestone15.pdf
M  docs/milestone15.tex
M  scripts/arch/interactive-boot-test.sh
M  scripts/arch/runix-sync-boot.sh
M  scripts/arch/user-runtime-dir.service
M  scripts/build-arch-desktop.sh
M  scripts/install-runix-on-arch.sh
## Recent commits
a35b688 fix: preserve setuid bits in Arch image and load uinput for keyd
4c97722 feat: on-demand unit loading, per-unit status, firmware and boot sync
4c1956a fix: generic dhcpcd manager networking, bash-completion, and quiet READY wait
a18abff fix: give getty a real tty, start it first, and quiet background logs
f10c220 fix: deduplicate efibootmgr entries in Arch image writer
8dc678f fix: hide kernel messages fully and keep 4s systemd-boot menu
2193472 fix: make timer tick logging opt-in and tune boot entries
e79e1c2 chore(continuity): record removal of GitHub Actions workflow
