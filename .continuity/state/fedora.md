# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-30T09:51:00Z
- branch: feat/debug-logging
- head: 57db06e Merge pull request #37 from abhi-vmlinuz/fix/bluetooth-condition-dropin
## Changed files (staged or unstaged)
 M .continuity/ISSUES.md
 M .continuity/PROGRESS.md
M  crates/runix/src/log.rs
M  crates/runix/src/supervisor.rs
 M docs/CLI.md
 M man/runix.8
## Recent commits
57db06e Merge pull request #37 from abhi-vmlinuz/fix/bluetooth-condition-dropin
5fd9991 docs(arch): package bluetooth drop-in and record polkit root cause (I-124, I-126)
6670a44 fix(arch): clear bluetooth ConditionPathIsDirectory race via drop-in (I-124)
495c748 Merge pull request #36 from abhi-vmlinuz/chore/native-arch-session
ba158ca docs(arch): sync docs, PKGBUILD, and issues for native Arch session cleanup
279cf27 chore(arch): replace modules-load wrapper with upstream systemd-modules-load
a1b53f7 Merge pull request #35 from abhi-vmlinuz/feat/protect-home-private-devices
1b65ec5 docs: update README, docs, I-009, and PROGRESS for ProtectHome/PrivateDevices
