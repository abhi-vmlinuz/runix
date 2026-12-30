# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-30T18:47:57Z
- branch: chore/drop-watch-json
- head: 6135d30 chore(runixctl): drop --json flag from watch
## Changed files (staged or unstaged)
M  .continuity/ISSUES.md
M  completions/bash/runixctl
M  completions/fish/runixctl.fish
M  completions/zsh/_runixctl
M  docs/CLI.md
M  man/runixctl.1
## Recent commits
6135d30 chore(runixctl): drop --json flag from watch
521c2a2 Merge pull request #43 from abhi-vmlinuz/feat/exec-stop-post
12a47cd docs(service): document ExecStopPost= and update session state
7e2b13c feat(service): support ExecStopPost= post-exit cleanup hook (D-078)
6a40735 Merge pull request #42 from abhi-vmlinuz/fix/notify-demo-helper-race
d440924 docs(continuity): close I-127 and record PR #41/#42 verification
55d7c7a fix(test): keep notify-demo socat alive for SO_PASSCRED check (I-127)
66a0759 Merge pull request #41 from abhi-vmlinuz/chore/arch-socket-activated-dbus
