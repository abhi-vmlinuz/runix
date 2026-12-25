# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-25T18:09:09Z
- branch: feat/arch-dev-ready
- head: 2bb05f6 feat: add direct Arch image writer for existing root+ESP partitions
## Changed files (staged or unstaged)
M  scripts/write-arch-image-to-partitions.sh
## Recent commits
2bb05f6 feat: add direct Arch image writer for existing root+ESP partitions
88627dc fix: use the /boot filesystem UUID in generated GRUB entries
3c91b99 feat: add Arch installer script and verify UEFI systemd-boot disk boot
d826701 docs: add man pages and shell completions
fa1661d docs: add local offline CI script and DMS install notes
1faf424 chore(continuity): record dev-ready Arch VM with udev and Docker
e4af7a7 feat: run udev, sysctl and Docker on Arch with runix as PID 1
7da259f Merge pull request #2 from abhi-vmlinuz/feat/arch-desktop-wayland-xfce
