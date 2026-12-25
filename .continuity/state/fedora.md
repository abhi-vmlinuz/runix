# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-25T19:48:12Z
- branch: feat/arch-dev-ready
- head: a18abff fix: give getty a real tty, start it first, and quiet background logs
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
M  .continuity/sessions/2026-12-26-0045-fedora.md
M  crates/runix/src/supervisor.rs
M  docs/milestone15.pdf
M  docs/milestone15.tex
M  scripts/arch/interactive-boot-test.sh
M  scripts/arch/network.service
A  scripts/arch/runix-network.sh
M  scripts/build-arch-desktop.sh
M  scripts/ci.sh
M  scripts/install-runix-on-arch.sh
M  scripts/virsh-arch-bootloader-test.sh
M  scripts/virsh-arch-interactive-test.sh
## Recent commits
a18abff fix: give getty a real tty, start it first, and quiet background logs
f10c220 fix: deduplicate efibootmgr entries in Arch image writer
8dc678f fix: hide kernel messages fully and keep 4s systemd-boot menu
2193472 fix: make timer tick logging opt-in and tune boot entries
e79e1c2 chore(continuity): record removal of GitHub Actions workflow
f69ed4b chore: remove GitHub Actions workflow; use local ci.sh
84eff2d fix: use blockdev --getsize64 for block device size check
2bb05f6 feat: add direct Arch image writer for existing root+ESP partitions
