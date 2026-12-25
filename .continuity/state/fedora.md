# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-25T09:42:27Z
- branch: main
- head: 51676d8 feat: add /etc/runix/system namespace and runixctl cat/override
## Changed files (staged or unstaged)
A  docs/milestone9.pdf
A  docs/milestone9.tex
A  scripts/arch/control-socket-perms.service
A  scripts/arch/dbus-broker.service
A  scripts/arch/drm-perms.service
A  scripts/arch/niri-capture.service
A  scripts/arch/niri.service
A  scripts/arch/runix-niri-capture.sh
A  scripts/arch/sway.service
A  scripts/arch/user-runtime-dir.service
A  scripts/build-arch-desktop.sh
M  scripts/niri-config.kdl
M  scripts/runix-wm-demo.sh
M  scripts/sway-config
A  scripts/virsh-arch-wm-test.sh
## Recent commits
51676d8 feat: add /etc/runix/system namespace and runixctl cat/override
83e519a chore(continuity): record Arch Linux cloud image boot
57a6400 feat: boot Arch Linux cloud image with runix as PID 1
a4c30c1 Merge pull request #1 from abhi-vmlinuz/feat/supervisor-hardening-and-graphical-vm
82a3db2 chore(continuity): record Milestone 7 supervisor hardening
337563e feat: harden supervisor with async hooks and dependency activation
79100d5 chore(continuity): record graphical VM validation
80a1098 feat: run niri and sway on Void with runix as PID 1
