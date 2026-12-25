# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-25T20:24:23Z
- branch: feat/arch-dev-ready
- head: 4c1956a fix: generic dhcpcd manager networking, bash-completion, and quiet READY wait
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
M  .continuity/sessions/2026-12-26-0045-fedora.md
M  completions/bash/runixctl
M  completions/fish/runixctl.fish
M  completions/nushell/runixctl.nu
M  completions/zsh/_runixctl
M  crates/runix-core/src/protocol.rs
M  crates/runix/src/supervisor.rs
M  crates/runix/tests/control.rs
M  crates/runixctl/src/main.rs
M  docs/milestone15.pdf
M  docs/milestone15.tex
M  man/runix.8
M  man/runixctl.1
M  scripts/arch/interactive-boot-test.sh
A  scripts/arch/runix-esp-sync.hook
A  scripts/arch/runix-sync-boot.sh
M  scripts/build-arch-desktop.sh
M  scripts/ci.sh
M  scripts/install-runix-on-arch.sh
M  scripts/virsh-arch-bootloader-test.sh
M  scripts/virsh-arch-interactive-test.sh
## Recent commits
4c1956a fix: generic dhcpcd manager networking, bash-completion, and quiet READY wait
a18abff fix: give getty a real tty, start it first, and quiet background logs
f10c220 fix: deduplicate efibootmgr entries in Arch image writer
8dc678f fix: hide kernel messages fully and keep 4s systemd-boot menu
2193472 fix: make timer tick logging opt-in and tune boot entries
e79e1c2 chore(continuity): record removal of GitHub Actions workflow
f69ed4b chore: remove GitHub Actions workflow; use local ci.sh
84eff2d fix: use blockdev --getsize64 for block device size check
