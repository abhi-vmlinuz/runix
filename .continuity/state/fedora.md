# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-29T16:30:15Z
- branch: fix/completions-why-sigpipe
- head: 3fadb84 Merge pull request #32 from abhi-vmlinuz/feat/runixctl-check-root
## Changed files (staged or unstaged)
 M .continuity/ISSUES.md
 M .continuity/PROGRESS.md
M  completions/bash/runixctl
M  completions/fish/runixctl.fish
M  completions/nushell/runixctl.nu
M  completions/zsh/_runixctl
M  crates/runix/src/supervisor.rs
M  crates/runixctl/src/main.rs
 M docs/CLI.md
 M man/runixctl.1
## Recent commits
3fadb84 Merge pull request #32 from abhi-vmlinuz/feat/runixctl-check-root
8b116e1 docs: document check --root and log I-123 BrokenPipe panic
ad3734b feat(runixctl): add --root override to offline check
2212610 Merge pull request #31 from abhi-vmlinuz/release/prepare-v0.1.4-beta
8429004 chore(arch): bump PKGBUILD and progress notes for v0.1.4-beta
a7bebc6 chore: bump workspace crates to 0.1.4-beta
50ae7e1 Merge pull request #30 from abhi-vmlinuz/feat/runixctl-why
8999b1d docs: document runixctl why in man pages, CLI reference, and PROGRESS
