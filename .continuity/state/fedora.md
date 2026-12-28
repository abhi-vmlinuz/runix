# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-28T03:32:29Z
- branch: fix/parallel-shutdown
- head: 1d613ed chore(release): v0.1.0-beta.1
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
 M Cargo.lock
M  crates/runix/src/event_loop.rs
M  crates/runix/src/supervisor.rs
M  crates/runix/tests/supervisor.rs
M  docs/CLI.md
## Recent commits
1d613ed chore(release): v0.1.0-beta.1
58b5326 Merge pull request #8 from abhi-vmlinuz/docs/bare-metal-benchmarks
7f36ada docs: add bare-metal runix vs systemd benchmarks and bench-init.sh
49b2d20 Merge pull request #7 from abhi-vmlinuz/feat/upstream-units-and-dbus-guard
46b6811 feat: upstream docker/containerd/bluetooth compat, I-032 reboot, and D-Bus Also= guard
111382d chore(release): v0.1.0-beta
d3c854c Merge pull request #6 from abhi-vmlinuz/chore/ship-config
72d3cc5 chore: add ship.toml for signed static-musl releases
