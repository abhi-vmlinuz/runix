# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-29T15:57:48Z
- branch: feat/runixctl-why
- head: 6fc97a3 Merge pull request #29 from abhi-vmlinuz/feat/runixctl-check-graph
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
 M .continuity/PROGRESS.md
M  crates/runix-core/src/protocol.rs
M  crates/runix/src/supervisor.rs
M  crates/runixctl/src/main.rs
M  crates/runixctl/src/offline.rs
 M docs/CLI.md
 M man/runix.8
 M man/runixctl.1
## Recent commits
6fc97a3 Merge pull request #29 from abhi-vmlinuz/feat/runixctl-check-graph
d90e25e docs: update man pages and CLI reference for PRs #26-#29
676499f docs: refresh PROGRESS.md sections through PR #29
6bd3b45 docs: record positioning principles and D-074 offline tooling
55109e0 feat(runixctl): add offline check and graph commands
44fc729 Merge pull request #28 from abhi-vmlinuz/feat/degraded-boot
12cb9d0 docs: record D-073 degraded boot and restart-limit audit
865e843 feat(supervisor): skip missing or malformed enabled units in degraded boot
