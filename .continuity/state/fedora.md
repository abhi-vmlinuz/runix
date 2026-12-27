# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-27T19:29:48Z
- branch: feat/upstream-units-and-dbus-guard
- head: 111382d chore(release): v0.1.0-beta
## Changed files (staged or unstaged)
M  .continuity/DECISIONS.md
M  .continuity/ISSUES.md
M  .continuity/PROGRESS.md
M  Cargo.lock
M  crates/runix-core/src/units/mod.rs
M  crates/runix/src/main.rs
M  crates/runix/src/sockets.rs
M  crates/runix/src/supervisor.rs
M  docs/README.md
M  man/runix.service.5
M  man/runixctl.1
D  scripts/arch/bluetooth.service
D  scripts/arch/containerd.service
D  scripts/arch/docker.service
M  scripts/build-arch-desktop.sh
M  scripts/install-runix-on-arch.sh
M  scripts/patch-runix-on-existing-arch.sh
M  scripts/virsh-arch-bootloader-test.sh
M  scripts/virsh-arch-interactive-test.sh
## Recent commits
111382d chore(release): v0.1.0-beta
d3c854c Merge pull request #6 from abhi-vmlinuz/chore/ship-config
72d3cc5 chore: add ship.toml for signed static-musl releases
d654873 Merge pull request #5 from abhi-vmlinuz/feat/on-demand-dbus-and-enable-ux
d038468 feat: on-demand D-Bus polkit/accounts-daemon, enable --now/@/Also=, and docs/README.md
fa5c7e6 Merge pull request #4 from abhi-vmlinuz/feat/status-polish
a7154e9 fix: order Type=dbus after D-Bus, quiet ignored directives, apply PR #4 review fixes
86fd35d docs: add README
