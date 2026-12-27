# runix

A minimal Linux init system and service supervisor in Rust. It reads systemd `.service` and `.socket` files directly, compiles to static musl binaries (`runix` ~865 KiB, `runixctl` ~410 KiB), and runs PID 1 without D-Bus, a binary journal, or an async runtime.

I started this to learn Linux properly while maintaining something real. It boots my laptop into a niri + DMS session and runs Docker on Arch. It is a personal project rather than a systemd replacement pitch.

See [docs/README.md](docs/README.md) for architecture boundaries, process lifecycle details, and comparisons with `systemd`, `runit`, `dinit`, `s6`/`s6-rc`, and `OpenRC`.

## What it does

- Parses `.service` and `.socket` units (`Type=simple|oneshot|forking|notify`, with `idle`/`exec`/`dbus`/`notify-reload` mappings, `ExecStart/Pre/Stop/Reload`, `Restart=` with backoff and start limits, `User/Group` with supplementary groups, `Environment/EnvironmentFile`, `WorkingDirectory`, `PIDFile`, `ConditionPathExists=` with `!` and `|`, `RuntimeDirectory`/`StateDirectory`/`CacheDirectory`/`LogsDirectory`, `UMask`, and tty stdio via `StandardInput/Output/Error=` and `TTYPath=`).
- Resolves dependencies as a DAG (`After/Before/Requires/Wants`) with a deterministic state machine (`Stopped`, `Starting`, `Running`, `Stopping`, `Failed`), transitive `Requires=`/`Wants=` handling, and implicit `After=` ordering of `Type=dbus` units after the loaded system D-Bus bus unit.
- Supervises services in cgroups v2 under `/sys/fs/cgroup/runix/`, cleaning up with `cgroup.kill` instead of guessing from PID files.
- Supports `NOTIFY_SOCKET` readiness (`READY=1`, `STATUS=`, `MAINPID=`) and minimal `.socket` activation (`ListenStream=`, `ListenDatagram=`, `Accept=no`, `SocketMode=`, `DirectoryMode=`, `Backlog=`, `FileDescriptorName=`, `LISTEN_FDS`/`LISTEN_PID`/`LISTEN_FDNAMES`).
- Captures stdout/stderr through non-blocking pipes with a bounded buffer and dropped-byte counter, rotates persistent logs at 4 MiB in `/run/runix/runix.log` (`info` and above), and logs `ignored directive` lines at `info` so `tty1` stays quiet at `runix.log_level=warn`.
- Runs a single-threaded `epoll` + `signalfd` + `timerfd` event loop.
- Provides `runixctl` over `/run/runix/control.sock`: `status [--all] [UNIT]`, `start`, `stop`, `restart`, `reload`, `enable [--now]` (with `@` template instantiation and `[Install] Also=`), `disable`, `cat`, `override`, `poweroff`, `reboot`, plus client-side `notify`. Honours `NO_COLOR`.
- Supports dual mode: PID 1 performs early mounts, reaping, and shutdown; subreaper mode uses `PR_SET_CHILD_SUBREAPER` so tests run on a host without root or a reboot.

Networking, seats, sessions, D-Bus, and authorization are delegated to standalone tools: `dhcpcd`/`NetworkManager`, `seatd`, `elogind`, classic `dbus-daemon`, and on-demand D-Bus-activated `polkitd`/`accounts-daemon`.

## Status

Verified across VMs and real hardware:

- **Arch Linux on real hardware (p6):** UEFI/GRUB boot to instant `tty1` getty, niri + DMS session, Docker, `keyd`, `NetworkManager`, `power-profiles-daemon` starting cleanly on try #1 (`Type=dbus` ordering), quiet `tty1` with persistent `/run/runix/runix.log`, `udev` initramfs (no `systemd` hook, no `journald.service`).
- **Arch VM tests:** interactive test (54 assertions covering `.socket` activation, `reload`, `StateDirectory=`+`UMask=`, persistent log, D-Bus activation, Docker `hello-world`, pacman, sudo, uinput, completions, `boot sync`, clean poweroff) and UEFI `systemd-boot` disk test (50 assertions).
- **Tier 2 initramfs VM test:** 21/21 pass.
- **Void Linux rootfs:** booted nginx, sshd, chronyd, niri (virgl), and sway (pixman); full re-validation against current `main` is the next milestone after Arch confirmation.
- **Host CI:** 184 Rust tests, `clippy -D warnings`, `cargo fmt --check`, static musl build, man pages, shell completions.

Key open gaps (full list in [.continuity/ISSUES.md](.continuity/ISSUES.md)): `.timer` units (`I-003`, deferred), sandboxing directive enforcement (`I-009`), and GRUB VM boot test (`I-060`). `/etc/runix/enabled/` is intentionally the single explicit directory for enabled units (matching `runit`).

## Layout

```
crates/
  runix-core/   .service/.socket parser, dependency DAG, state machine (no syscalls)
  runix/        PID 1 and supervisor daemon (including socket activation)
  runixctl/     CLI client for the control socket + notify helper
units/          sample .service files
scripts/        musl build, initramfs/rootfs builders, virsh VM tests, Arch helpers
man/            runix(8), runixctl(1), runix.service(5)
completions/    bash, zsh, fish, nushell
docs/           README.md (architecture & init comparison), CLI.md, milestone1..15 (.tex/.pdf)
Overview.md     original architecture spec
```

## Building and testing

```bash
cargo test --workspace
./scripts/ci.sh            # fmt, clippy -D warnings, tests, static musl build
./scripts/build-musl.sh    # static x86_64-unknown-linux-musl binaries
./scripts/virsh-test.sh    # Tier 2 initramfs VM boot test
./scripts/virsh-live.sh    # live Void VM for virt-manager
```

VM tests require KVM and libvirt (`qemu:///session`). Arch scripts under `scripts/` build desktop/dev images and install `runix` alongside stock `/sbin/init` as a rescue fallback.

## Docs

- [docs/README.md](docs/README.md): responsibilities, process handling, unit search flow, and comparison with `systemd`, `runit`, `dinit`, `s6`/`s6-rc`, and `OpenRC`.
- [docs/BENCHMARKS.md](docs/BENCHMARKS.md): bare-metal `runix` vs `systemd` memory, CPU, fd, and CLI latency measurements from `scripts/bench-init.sh`.
- [docs/CLI.md](docs/CLI.md): CLI reference and control socket protocol.
- `docs/milestone1.tex` through `docs/milestone15.tex` (with PDFs): chronological build notes.
- `Overview.md`: original design specification.
- Man pages: `man/runix.8`, `man/runixctl.1`, `man/runix.service.5`.

## License

Not decided yet. This is a personal learning project; ask before using it for anything serious.
