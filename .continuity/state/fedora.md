# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-29T15:48:08Z
- branch: feat/runixctl-check-graph
- head: 44fc729 Merge pull request #28 from abhi-vmlinuz/feat/degraded-boot
## Changed files (staged or unstaged)
 M .continuity/DECISIONS.md
 M .continuity/PROGRESS.md
M  crates/runixctl/src/main.rs
A  crates/runixctl/src/offline.rs
## Recent commits
44fc729 Merge pull request #28 from abhi-vmlinuz/feat/degraded-boot
12cb9d0 docs: record D-073 degraded boot and restart-limit audit
865e843 feat(supervisor): skip missing or malformed enabled units in degraded boot
dccc69d Merge pull request #27 from abhi-vmlinuz/fix/refresh-unit-on-start-restart
79d9e9a docs: record I-122 and D-072 no-daemon-reload unit refresh
288eb96 fix(supervisor): reload edited units on explicit start and restart (I-122)
7710ec8 Merge pull request #26 from abhi-vmlinuz/fix/pid1-error-recovery
c851927 docs: add PID 1 resilience motto and record D-071 verification (I-120, I-121)
