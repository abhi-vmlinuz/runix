# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-29T10:51:00Z
- branch: fix/pid1-runtime-safety
- head: cabf6b9 fix(runix): harden PID 1 control access and runtime failure handling
## Changed files (staged or unstaged)
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
A  .continuity/sessions/2026-12-29-1620-fedora.md
M  README.md
M  docs/CLI.md
M  docs/README.md
M  man/runix.8
M  man/runixctl.1
M  packaging/arch/PKGBUILD
D  scripts/arch/control-socket-perms.service
M  scripts/arch/interactive-boot-test.sh
M  scripts/build-arch-desktop.sh
M  scripts/install-runix-on-arch.sh
M  scripts/patch-runix-on-existing-arch.sh
M  scripts/virsh-arch-bootloader-test.sh
M  scripts/virsh-arch-interactive-test.sh
M  scripts/virsh-arch-wm-test.sh
## Recent commits
cabf6b9 fix(runix): harden PID 1 control access and runtime failure handling
b6b417b docs(audit): record PID 1 safety findings at v0.1.2-beta
638d699 Merge pull request #20 from abhi-vmlinuz/release/prepare-v0.1.2-beta
f1f709b chore(arch): bump PKGBUILD and progress notes for v0.1.2-beta
23efeb1 chore: bump workspace crates to 0.1.2-beta
9faaabf Merge pull request #19 from abhi-vmlinuz/fix/log-file-mode
5ecd32b test(log): verify 0644 log mode and update continuity docs
109b486 fix: set persistent log file mode to 0644 (I-101)
