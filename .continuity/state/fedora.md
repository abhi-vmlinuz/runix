# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-30T11:02:46Z
- branch: feat/exec-stop-post
- head: 7e2b13c feat(service): support ExecStopPost= post-exit cleanup hook (D-078)
## Changed files (staged or unstaged)
M  .continuity/PROGRESS.md
M  docs/README.md
M  man/runix.service.5
## Recent commits
7e2b13c feat(service): support ExecStopPost= post-exit cleanup hook (D-078)
6a40735 Merge pull request #42 from abhi-vmlinuz/fix/notify-demo-helper-race
d440924 docs(continuity): close I-127 and record PR #41/#42 verification
55d7c7a fix(test): keep notify-demo socat alive for SO_PASSCRED check (I-127)
66a0759 Merge pull request #41 from abhi-vmlinuz/chore/arch-socket-activated-dbus
55df17e docs(arch): package dbus.socket drop-in and update docs
d64a434 chore(arch): replace runix-dbus-broker.sh with socket-activated dbus-daemon
4b1a83d Merge pull request #40 from abhi-vmlinuz/feat/debian-vm-expand
