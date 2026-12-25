# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-25T18:22:49Z
- branch: feat/arch-dev-ready
- head: e79e1c2 chore(continuity): record removal of GitHub Actions workflow
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
M  .continuity/sessions/2026-12-25-2235-fedora.md
M  crates/runix/src/event_loop.rs
M  crates/runix/tests/subreaper.rs
M  docs/milestone14.pdf
M  docs/milestone14.tex
M  man/runix.8
M  scripts/install-runix-on-arch.sh
M  scripts/virsh-arch-bootloader-test.sh
M  scripts/virsh-test.sh
M  scripts/write-arch-image-to-partitions.sh
## Recent commits
e79e1c2 chore(continuity): record removal of GitHub Actions workflow
f69ed4b chore: remove GitHub Actions workflow; use local ci.sh
84eff2d fix: use blockdev --getsize64 for block device size check
2bb05f6 feat: add direct Arch image writer for existing root+ESP partitions
88627dc fix: use the /boot filesystem UUID in generated GRUB entries
3c91b99 feat: add Arch installer script and verify UEFI systemd-boot disk boot
d826701 docs: add man pages and shell completions
fa1661d docs: add local offline CI script and DMS install notes
