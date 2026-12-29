# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-29T18:58:30Z
- branch: feat/protect-home-private-devices
- head: 56987d5 Merge pull request #34 from abhi-vmlinuz/feat/watch-event-stream
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
 M .continuity/ISSUES.md
 M .continuity/PROGRESS.md
 M README.md
M  crates/runix-core/src/units/mod.rs
M  crates/runix-core/tests/real_units.rs
M  crates/runix/src/children.rs
 M docs/README.md
## Recent commits
56987d5 Merge pull request #34 from abhi-vmlinuz/feat/watch-event-stream
af5b752 docs: add watch completions, man pages, and CLI reference
3158b08 feat(watch): add bounded NDJSON event stream and runixctl watch --json (D-076)
b40aa29 Merge pull request #33 from abhi-vmlinuz/fix/completions-why-sigpipe
3330e2f docs: add dev warning banner and sync README/docs with v0.1.4-beta
b83240a docs: update CLI docs, man page, and close I-123
73df796 fix(cli): add missing completions, sharpen why output, fix BrokenPipe (I-123)
3fadb84 Merge pull request #32 from abhi-vmlinuz/feat/runixctl-check-root
