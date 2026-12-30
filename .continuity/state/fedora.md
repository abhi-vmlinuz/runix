# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-30T19:22:33Z
- branch: release/prepare-v0.1.5-beta
- head: 60cfdc5 Merge pull request #46 from abhi-vmlinuz/fix/supervisor-lifecycle-bugs
## Changed files (staged or unstaged)
 M .continuity/PROGRESS.md
M  Cargo.lock
 M README.md
M  crates/runix-core/Cargo.toml
M  crates/runix/Cargo.toml
M  crates/runixctl/Cargo.toml
 M packaging/arch/PKGBUILD
## Recent commits
60cfdc5 Merge pull request #46 from abhi-vmlinuz/fix/supervisor-lifecycle-bugs
1e67906 docs(service): document RemainAfterExit= and close I-130..I-137
0b9d934 fix(supervisor): resolve I-130..I-137 lifecycle and RemainAfterExit bugs
fd86ce6 Merge pull request #45 from abhi-vmlinuz/docs/stop-no-cascade
9c234cb docs(continuity): record D-079 non-cascading stop semantics
c63d4aa docs(man): document non-cascading stop for Requires= units
cfa383d Merge pull request #44 from abhi-vmlinuz/chore/drop-watch-json
369a936 docs(runixctl): update watch docs and completions, log I-130..I-137
