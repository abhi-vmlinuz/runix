# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-30T19:02:58Z
- branch: fix/supervisor-lifecycle-bugs
- head: fd86ce6 Merge pull request #45 from abhi-vmlinuz/docs/stop-no-cascade
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
 M .continuity/ISSUES.md
 M .continuity/PROGRESS.md
M  crates/runix-core/src/units/mod.rs
M  crates/runix/src/control.rs
M  crates/runix/src/supervisor.rs
M  crates/runix/tests/supervisor.rs
 M docs/README.md
 M man/runix.service.5
## Recent commits
fd86ce6 Merge pull request #45 from abhi-vmlinuz/docs/stop-no-cascade
9c234cb docs(continuity): record D-079 non-cascading stop semantics
c63d4aa docs(man): document non-cascading stop for Requires= units
cfa383d Merge pull request #44 from abhi-vmlinuz/chore/drop-watch-json
369a936 docs(runixctl): update watch docs and completions, log I-130..I-137
6135d30 chore(runixctl): drop --json flag from watch
521c2a2 Merge pull request #43 from abhi-vmlinuz/feat/exec-stop-post
12a47cd docs(service): document ExecStopPost= and update session state
