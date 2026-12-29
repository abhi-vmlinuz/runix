# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-29T12:05:56Z
- branch: feat/structured-protocol
- head: c567b7e Merge pull request #24 from abhi-vmlinuz/feat/sandbox-enforcement
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  crates/runix-core/src/protocol.rs
M  crates/runix/src/supervisor.rs
M  crates/runixctl/src/main.rs
## Recent commits
c567b7e Merge pull request #24 from abhi-vmlinuz/feat/sandbox-enforcement
5aa70e4 test(sandbox): verify sandbox parsing, fixtures, and NoNewPrivileges
7c9aa2d feat: enforce core sandboxing directives (I-009, D-069)
e2a8ffa Merge pull request #23 from abhi-vmlinuz/feat/timer-units
9f9a0bf test(timer): add timer parsing, scheduling, and subreaper tests
c7ef819 feat: add minimal monotonic .timer unit support (I-003, D-068)
8920f48 Merge pull request #22 from abhi-vmlinuz/release/prepare-v0.1.3-beta
62a961f chore(arch): bump PKGBUILD and progress notes for v0.1.3-beta
