# Auto state (machine-written; do not edit)
- host: fedora
- time: 2026-12-29T11:17:35Z
- branch: release/prepare-v0.1.3-beta
- head: 64c6a0f Merge pull request #21 from abhi-vmlinuz/fix/pid1-runtime-safety
## Changed files (staged or unstaged)
M  Cargo.lock
M  crates/runix-core/Cargo.toml
M  crates/runix/Cargo.toml
M  crates/runixctl/Cargo.toml
## Recent commits
64c6a0f Merge pull request #21 from abhi-vmlinuz/fix/pid1-runtime-safety
441f029 docs(arch): remove control-socket permissions shim and document access policy
cabf6b9 fix(runix): harden PID 1 control access and runtime failure handling
b6b417b docs(audit): record PID 1 safety findings at v0.1.2-beta
638d699 Merge pull request #20 from abhi-vmlinuz/release/prepare-v0.1.2-beta
f1f709b chore(arch): bump PKGBUILD and progress notes for v0.1.2-beta
23efeb1 chore: bump workspace crates to 0.1.2-beta
9faaabf Merge pull request #19 from abhi-vmlinuz/fix/log-file-mode
