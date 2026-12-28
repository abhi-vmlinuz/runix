# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-28T04:09:04Z
- branch: polish/status-ui
- head: 562c8d9 Merge pull request #9 from abhi-vmlinuz/fix/parallel-shutdown
## Changed files (staged or unstaged)
M  .continuity/PROGRESS.md
 M Cargo.lock
M  crates/runix/src/supervisor.rs
M  crates/runixctl/src/main.rs
M  docs/CLI.md
## Recent commits
562c8d9 Merge pull request #9 from abhi-vmlinuz/fix/parallel-shutdown
a4bcf7f fix: stop services in parallel reverse-DAG waves during shutdown
1d613ed chore(release): v0.1.0-beta.1
58b5326 Merge pull request #8 from abhi-vmlinuz/docs/bare-metal-benchmarks
7f36ada docs: add bare-metal runix vs systemd benchmarks and bench-init.sh
49b2d20 Merge pull request #7 from abhi-vmlinuz/feat/upstream-units-and-dbus-guard
46b6811 feat: upstream docker/containerd/bluetooth compat, I-032 reboot, and D-Bus Also= guard
111382d chore(release): v0.1.0-beta
