# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-27T16:41:46Z
- branch: feat/on-demand-dbus-and-enable-ux
- head: fa5c7e6 Merge pull request #4 from abhi-vmlinuz/feat/status-polish
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
M  README.md
M  completions/bash/runixctl
M  completions/fish/runixctl.fish
M  completions/nushell/runixctl.nu
M  completions/zsh/_runixctl
M  crates/runix-core/src/units/mod.rs
M  crates/runix/src/supervisor.rs
M  crates/runixctl/src/main.rs
M  docs/CLI.md
A  docs/README.md
M  docs/milestone15.tex
M  man/runix.service.5
M  man/runixctl.1
D  scripts/arch/accounts-daemon.service
M  scripts/arch/getty-tty1.service
M  scripts/arch/interactive-boot-test.sh
M  scripts/arch/modules-load.service
D  scripts/arch/polkit.service
M  scripts/arch/session-check.service
M  scripts/build-arch-desktop.sh
M  scripts/install-runix-on-arch.sh
M  scripts/patch-runix-on-existing-arch.sh
M  scripts/virsh-arch-bootloader-test.sh
M  scripts/virsh-arch-interactive-test.sh
M  scripts/virsh-arch-wm-test.sh
## Recent commits
fa5c7e6 Merge pull request #4 from abhi-vmlinuz/feat/status-polish
a7154e9 fix: order Type=dbus after D-Bus, quiet ignored directives, apply PR #4 review fixes
86fd35d docs: add README
fd85353 chore(grub): keep only runix entry in Fedora GRUB script
42f905b fix: close forking/MAINPID/status-test gaps, add reload, drop journald, and switch mkinitcpio to udev
d2edb44 feat: add .socket activation, unit compat directives, persistent log sink, and systemd-free shims
92b35fd chore(continuity): refresh progress for DMS, NetworkManager and kitty findings
f678217 fix: allow wheel NetworkManager polkit actions; document kitty memory
