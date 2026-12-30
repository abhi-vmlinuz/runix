# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-30T10:36:51Z
- branch: chore/arch-socket-activated-dbus
- head: 4b1a83d Merge pull request #40 from abhi-vmlinuz/feat/debian-vm-expand
## Changed files (staged or unstaged)
 M .continuity/PROGRESS.md
 M docs/README.md
 M packaging/arch/PKGBUILD
 M packaging/arch/README.md
M  scripts/arch/dbus-broker.service
A  scripts/arch/dbus.socket.d/10-runix-service.conf
D  scripts/arch/runix-dbus-broker.sh
M  scripts/build-arch-desktop.sh
M  scripts/ci.sh
M  scripts/install-runix-on-arch.sh
M  scripts/patch-runix-on-existing-arch.sh
## Recent commits
4b1a83d Merge pull request #40 from abhi-vmlinuz/feat/debian-vm-expand
6db2ef2 docs(sockets): document expanded Debian 13 checks and close I-129
bcc2786 fix(sockets): default omitted SocketMode to 0666 and expand Debian VM test (I-129)
44c5c19 Merge pull request #39 from abhi-vmlinuz/feat/debian-vm-test
bfdb482 docs(debian): document Debian 13 VM testbed and close I-128
ca836c6 feat(vm): add Debian 13 trixie testbed and fix early log_level read (I-128)
7228ed9 Merge pull request #38 from abhi-vmlinuz/feat/debug-logging
92abdb6 docs(log): document debug logging and log I-127 notify helper race
