# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-29T18:38:16Z
- branch: feat/watch-event-stream
- head: 3158b08 feat(watch): add bounded NDJSON event stream and runixctl watch --json (D-076)
## Changed files (staged or unstaged)
M  .continuity/PROGRESS.md
M  completions/bash/runixctl
M  completions/fish/runixctl.fish
M  completions/nushell/runixctl.nu
M  completions/zsh/_runixctl
M  docs/CLI.md
M  man/runix.8
M  man/runixctl.1
## Recent commits
3158b08 feat(watch): add bounded NDJSON event stream and runixctl watch --json (D-076)
b40aa29 Merge pull request #33 from abhi-vmlinuz/fix/completions-why-sigpipe
3330e2f docs: add dev warning banner and sync README/docs with v0.1.4-beta
b83240a docs: update CLI docs, man page, and close I-123
73df796 fix(cli): add missing completions, sharpen why output, fix BrokenPipe (I-123)
3fadb84 Merge pull request #32 from abhi-vmlinuz/feat/runixctl-check-root
8b116e1 docs: document check --root and log I-123 BrokenPipe panic
ad3734b feat(runixctl): add --root override to offline check
