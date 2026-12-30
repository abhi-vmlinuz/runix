# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-30T10:16:55Z
- branch: feat/debian-vm-expand
- head: 44c5c19 Merge pull request #39 from abhi-vmlinuz/feat/debian-vm-test
## Changed files (staged or unstaged)
 M .continuity/ISSUES.md
 M .continuity/PROGRESS.md
M  crates/runix/src/sockets.rs
 M docs/README.md
M  scripts/debian-boot-test.sh
M  scripts/virsh-debian-test.sh
## Recent commits
44c5c19 Merge pull request #39 from abhi-vmlinuz/feat/debian-vm-test
bfdb482 docs(debian): document Debian 13 VM testbed and close I-128
ca836c6 feat(vm): add Debian 13 trixie testbed and fix early log_level read (I-128)
7228ed9 Merge pull request #38 from abhi-vmlinuz/feat/debug-logging
92abdb6 docs(log): document debug logging and log I-127 notify helper race
cfbce01 feat(log): add debug level output, monotonic timestamps, and boot header
57db06e Merge pull request #37 from abhi-vmlinuz/fix/bluetooth-condition-dropin
5fd9991 docs(arch): package bluetooth drop-in and record polkit root cause (I-124, I-126)
