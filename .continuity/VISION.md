# Vision

## What this is
`runix` is a minimal, memory-safe Linux init system and service supervisor written in Rust. It reads standard systemd `.service` unit files natively, supervises services with per-unit cgroup v2 directories, captures logs through non-blocking pipes, implements `Restart=` policies with exponential backoff and start limits, and supports `sd_notify` readiness. It runs either as PID 1 on a real rootfs (validated on Void Linux) or as an unprivileged subreaper for host/CI development.

## Why it exists
runit, s6 and dinit are small and deterministic but each uses its own service description format, while systemd owns the Linux unit-file ecosystem but is large and carries D-Bus and journal dependencies. `runix` takes the runit three-stage lifecycle, the dinit dependency DAG/state machine, s6-style readiness and logging, and systemd `.service` compatibility, so upstream service definitions can run unchanged under a small init.

## Non-goals
- No D-Bus dependency. Control goes over a Unix socket (`/run/runix/control.sock`) using a line protocol.
- No `tokio`/`async-std` in `crates/runix`. The daemon is a single-threaded `epoll` + `signalfd` + `timerfd` loop.
- No binary journal format. Service logs are emitted on the console prefixed with the unit name; log rotation is external.
- No networking, user-session management, `.socket` activation or `.timer` units in the MVP. Those are delegated to dedicated daemons or left for future milestones.
- No custom unit syntax as the primary format. `.service` is the native format; any future native syntax must compile into the same `runix-core::units::Unit` IR.

## Principles
- Real units are the compatibility test. `units/sshd.service`, `chronyd.service`, `getty@.service` and `dbus-broker.service` are verbatim upstream files; unknown directives become warnings, never errors. Example: `RawUnit::parse_service_key` records `ignored directive [Service] ProtectSystem` instead of failing.
- Keep syscalls out of `runix-core`. Parsing, DAG, state machine, start limiter and protocol are pure Rust and unit-tested; OS calls live in `crates/runix`. Example: `parse_unit_with_env_file_reader` takes a callback instead of reading files itself.
- Supervise in subreaper mode first, then prove PID 1 in KVM. Example: every feature is covered by `cargo test --workspace` (subreaper) before `scripts/virsh-test.sh` / `scripts/virsh-rootfs-test.sh` run the same binary as PID 1.
- Never block the supervision loop on a service. Log pipes are non-blocking with bounded per-service buffers and dropped-byte counters (`crates/runix/src/logs.rs`).
- Treat unsupported systemd syntax as a compatibility warning, not a crash. Example: `Type=idle` maps to `Simple`, `Type=notify-reload` maps to `Notify`, each with a warning.
- Document each milestone as LaTeX study notes (`docs/milestone1.tex` ... `docs/milestone5.tex` plus compiled PDFs), including exact commands and observed output.

## Architecture in brief
- `crates/runix-core`: systemd `.service` parser (`units/mod.rs`), specifier/exec/env expansion (`specifiers.rs`, `exec.rs`, `env.rs`), drop-in-aware loader (`loader.rs`), dependency DAG with cycle detection (`graph.rs`), service state machine + restart backoff/start limiter (`state.rs`), control protocol (`protocol.rs`), CLI config (`cli.rs`), well-known paths (`paths.rs`).
- `crates/runix`: PID 1 / subreaper daemon: early mounts (`mounts.rs`), signals via `signalfd` (`signals.rs`), event loop (`event_loop.rs`), supervisor (`supervisor.rs`), cgroup v2 manager (`cgroups.rs`), log pipe registry (`logs.rs`), `NOTIFY_SOCKET` registry (`notify.rs`), control socket server (`control.rs`), child spawning/reaping (`children.rs`), user/group identity (`users.rs`), PID 1 panic guard (`panic_guard.rs`).
- `crates/runixctl`: control client (`status`, `start`, `stop`, `restart`, `enable`, `disable`).
- `scripts/`: static musl build (`build-musl.sh`), initramfs builder (`mk-initramfs.sh`), Tier 2 initramfs VM test (`virsh-test.sh`), Void rootfs builder (`build-rootfs.sh`), Tier 3 Void rootfs VM test (`virsh-rootfs-test.sh`), persistent live-view VM (`virsh-live.sh`).
- `docs/`: `milestone1` through `milestone5` `.tex`/`.pdf` study notes.
- `units/`: real upstream unit fixtures plus `boot-demo.service`, `oneshot.service` and provenance in `units/README.md`.
