# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-29T18:37:54Z
- branch: feat/watch-event-stream
- head: b40aa29 Merge pull request #33 from abhi-vmlinuz/fix/completions-why-sigpipe
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
 M .continuity/PROGRESS.md
 M completions/bash/runixctl
 M completions/fish/runixctl.fish
 M completions/nushell/runixctl.nu
 M completions/zsh/_runixctl
M  crates/runix-core/src/protocol.rs
M  crates/runix/src/control.rs
M  crates/runix/src/event_loop.rs
A  crates/runix/src/events.rs
M  crates/runix/src/main.rs
M  crates/runix/src/supervisor.rs
M  crates/runix/tests/control.rs
M  crates/runixctl/src/main.rs
 M docs/CLI.md
 M man/runix.8
 M man/runixctl.1
## Recent commits
b40aa29 Merge pull request #33 from abhi-vmlinuz/fix/completions-why-sigpipe
3330e2f docs: add dev warning banner and sync README/docs with v0.1.4-beta
b83240a docs: update CLI docs, man page, and close I-123
73df796 fix(cli): add missing completions, sharpen why output, fix BrokenPipe (I-123)
3fadb84 Merge pull request #32 from abhi-vmlinuz/feat/runixctl-check-root
8b116e1 docs: document check --root and log I-123 BrokenPipe panic
ad3734b feat(runixctl): add --root override to offline check
2212610 Merge pull request #31 from abhi-vmlinuz/release/prepare-v0.1.4-beta
