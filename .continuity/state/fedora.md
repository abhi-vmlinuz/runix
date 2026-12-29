# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-29T15:21:27Z
- branch: fix/refresh-unit-on-start-restart
- head: 288eb96 fix(supervisor): reload edited units on explicit start and restart (I-122)
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
## Recent commits
288eb96 fix(supervisor): reload edited units on explicit start and restart (I-122)
7710ec8 Merge pull request #26 from abhi-vmlinuz/fix/pid1-error-recovery
c851927 docs: add PID 1 resilience motto and record D-071 verification (I-120, I-121)
0c9b709 fix(pid1): ignore unknown kernel args, add emergency mode, fix early console log (I-120, I-121)
fe0011b Merge pull request #25 from abhi-vmlinuz/feat/structured-protocol
76b607c test(protocol): verify RUNIX-STATUS/1 roundtrip and update docs
9046c58 feat: add structured RUNIX-STATUS/1 wire format (I-096, D-070)
c567b7e Merge pull request #24 from abhi-vmlinuz/feat/sandbox-enforcement
