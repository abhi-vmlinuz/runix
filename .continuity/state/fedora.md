# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-30T09:56:44Z
- branch: feat/debian-vm-test
- head: 7228ed9 Merge pull request #38 from abhi-vmlinuz/feat/debug-logging
## Changed files (staged or unstaged)
 M .continuity/ISSUES.md
 M .continuity/PROGRESS.md
M  crates/runix/src/main.rs
 M docs/README.md
A  scripts/debian-boot-test.sh
A  scripts/virsh-debian-test.sh
## Recent commits
7228ed9 Merge pull request #38 from abhi-vmlinuz/feat/debug-logging
92abdb6 docs(log): document debug logging and log I-127 notify helper race
cfbce01 feat(log): add debug level output, monotonic timestamps, and boot header
57db06e Merge pull request #37 from abhi-vmlinuz/fix/bluetooth-condition-dropin
5fd9991 docs(arch): package bluetooth drop-in and record polkit root cause (I-124, I-126)
6670a44 fix(arch): clear bluetooth ConditionPathIsDirectory race via drop-in (I-124)
495c748 Merge pull request #36 from abhi-vmlinuz/chore/native-arch-session
ba158ca docs(arch): sync docs, PKGBUILD, and issues for native Arch session cleanup
