# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-29T15:27:55Z
- branch: feat/degraded-boot
- head: dccc69d Merge pull request #27 from abhi-vmlinuz/fix/refresh-unit-on-start-restart
## Changed files (staged or unstaged)
 M .continuity/DECISIONS.md
 M .continuity/PROGRESS.md
M  crates/runix/src/supervisor.rs
## Recent commits
dccc69d Merge pull request #27 from abhi-vmlinuz/fix/refresh-unit-on-start-restart
79d9e9a docs: record I-122 and D-072 no-daemon-reload unit refresh
288eb96 fix(supervisor): reload edited units on explicit start and restart (I-122)
7710ec8 Merge pull request #26 from abhi-vmlinuz/fix/pid1-error-recovery
c851927 docs: add PID 1 resilience motto and record D-071 verification (I-120, I-121)
0c9b709 fix(pid1): ignore unknown kernel args, add emergency mode, fix early console log (I-120, I-121)
fe0011b Merge pull request #25 from abhi-vmlinuz/feat/structured-protocol
76b607c test(protocol): verify RUNIX-STATUS/1 roundtrip and update docs
