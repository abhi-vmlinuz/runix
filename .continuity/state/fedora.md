# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-25T19:13:46Z
- branch: feat/arch-dev-ready
- head: f10c220 fix: deduplicate efibootmgr entries in Arch image writer
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
A  .continuity/sessions/2026-12-26-0045-fedora.md
M  crates/runix-core/src/units/mod.rs
M  crates/runix-core/tests/real_units.rs
M  crates/runix/src/children.rs
M  crates/runix/src/event_loop.rs
M  crates/runix/src/log.rs
M  crates/runix/src/main.rs
M  crates/runix/src/supervisor.rs
M  crates/runix/tests/supervisor.rs
A  docs/milestone15.pdf
A  docs/milestone15.tex
M  man/runix.8
M  man/runix.service.5
M  scripts/arch/containerd.service
M  scripts/arch/docker.service
M  scripts/arch/getty-tty1.service
M  scripts/install-runix-on-arch.sh
M  scripts/virsh-arch-bootloader-test.sh
M  scripts/write-arch-image-to-partitions.sh
## Recent commits
f10c220 fix: deduplicate efibootmgr entries in Arch image writer
8dc678f fix: hide kernel messages fully and keep 4s systemd-boot menu
2193472 fix: make timer tick logging opt-in and tune boot entries
e79e1c2 chore(continuity): record removal of GitHub Actions workflow
f69ed4b chore: remove GitHub Actions workflow; use local ci.sh
84eff2d fix: use blockdev --getsize64 for block device size check
2bb05f6 feat: add direct Arch image writer for existing root+ESP partitions
88627dc fix: use the /boot filesystem UUID in generated GRUB entries
