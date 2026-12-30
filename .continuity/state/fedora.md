# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-30T09:19:32Z
- branch: fix/bluetooth-condition-dropin
- head: 495c748 Merge pull request #36 from abhi-vmlinuz/chore/native-arch-session
## Changed files (staged or unstaged)
 M .continuity/ISSUES.md
 M .continuity/PROGRESS.md
 M docs/README.md
 M packaging/arch/PKGBUILD
A  scripts/arch/bluetooth.service.d/10-runix-no-condition.conf
M  scripts/build-arch-desktop.sh
M  scripts/install-runix-on-arch.sh
M  scripts/patch-runix-on-existing-arch.sh
## Recent commits
495c748 Merge pull request #36 from abhi-vmlinuz/chore/native-arch-session
ba158ca docs(arch): sync docs, PKGBUILD, and issues for native Arch session cleanup
279cf27 chore(arch): replace modules-load wrapper with upstream systemd-modules-load
a1b53f7 Merge pull request #35 from abhi-vmlinuz/feat/protect-home-private-devices
1b65ec5 docs: update README, docs, I-009, and PROGRESS for ProtectHome/PrivateDevices
fbf4639 feat(sandbox): enforce ProtectHome and PrivateDevices (I-009, D-077)
56987d5 Merge pull request #34 from abhi-vmlinuz/feat/watch-event-stream
af5b752 docs: add watch completions, man pages, and CLI reference
