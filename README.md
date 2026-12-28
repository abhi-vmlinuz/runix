<img src="docs/assets/runix-logo.svg" alt="runix" width="176" height="56">

`runix` is a minimal Linux init system and service supervisor written in Rust. It reads systemd `.service` and `.socket` unit files directly, compiles to static musl binaries (`runix` ~865 KiB, `runixctl` ~410 KiB), and runs PID 1 without D-Bus, a binary journal, or an async runtime.

I built this to learn Linux internals while running something real every day. It boots my Acer laptop into Arch Linux with niri, DMS, NetworkManager, keyd, Bluetooth, and Docker.

## Highlights

- **Upstream unit compatibility:** reads `.service` and `.socket` files (`Type=simple|oneshot|forking|notify`, `idle`/`exec`/`dbus`/`notify-reload` mappings, `ExecStart/Pre/Stop/Reload`, `Restart=` with backoff and start limits, `User/Group`, `Environment/EnvironmentFile`, `WorkingDirectory`, `PIDFile`, `ConditionPathExists=`/`ConditionPathIsDirectory=`, `RuntimeDirectory`/`StateDirectory`/`CacheDirectory`/`LogsDirectory`, `UMask`, tty stdio, `[Install] Also=`, and `@` template instances).
- **Dependency DAG and parallel teardown:** resolves `After`/`Before`/`Requires`/`Wants` with cycle detection, implicit `Type=dbus` ordering after the loaded D-Bus bus unit, and parallel reverse-dependency shutdown with per-unit (`>=200ms`), total, and `sync()` timing logs.
- **Cgroups v2 and readiness:** supervises each unit in its own cgroup under `/sys/fs/cgroup/runix/`, tears down via `cgroup.kill`, supports `NOTIFY_SOCKET` (`READY=1`, `STATUS=`, `MAINPID=`), and handles minimal `.socket` activation (`LISTEN_FDS`/`LISTEN_PID`/`LISTEN_FDNAMES`).
- **Logging and event loop:** single-threaded `epoll` + `signalfd` + `timerfd` loop; captures stdout/stderr through non-blocking pipes with bounded buffers and rotates persistent logs at 4 MiB in `/run/runix/runix.log`.
- **Control CLI (`runixctl`):** `status [--all] [UNIT]` (with `UPTIME`, `MEM`, and `SYSTEM`/`USER` grouping), `start`, `stop`, `restart`, `reload`, `enable [--now]`, `disable`, `cat`, `override`, `poweroff`, `reboot`, `halt`, `shutdown`, and `notify`. Supports `argv[0]` multi-call dispatch when symlinked as `poweroff`, `reboot`, `halt`, or `shutdown`, and honours `NO_COLOR`.
- **Dual mode:** runs as PID 1 for early mounts, reaping, and shutdown, or as an unprivileged child subreaper (`PR_SET_CHILD_SUBREAPER`) for host tests without root or a reboot.

Networking, seats, sessions, D-Bus, and authorization stay in standalone daemons: `NetworkManager`/`dhcpcd`, `seatd`, `elogind`, classic `dbus-daemon`, and on-demand D-Bus-activated `polkitd`/`accounts-daemon`.

## Benchmarks (bare metal)

Measured on the same Arch partition (`nvme0n1p6`, Acer Aspire 7, kernel `7.3.11-arch1-2`, 60s idle sample). Full methodology and caveats are in [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

| Metric | `runix` | `systemd` |
|---|---|---|
| PID 1 `VmRSS` | 828 KiB | 16,692 KiB |
| PID 1 `PSS` | 820 KiB | 6,741 KiB |
| PID 1 `Private_Dirty` | 176 KiB | 4,536 KiB |
| PID 1 open fds | 32 | 185 |
| PID 1 idle CPU (60s) | 10.0 ms | 50.0 ms |
| Init stack total `PSS` | 16.1 MiB | 22.2 MiB |
| Status CLI median (`n=20`) | 3.22 ms | 9.57 ms |

## Building and installing

Requires Rust (with `x86_64-unknown-linux-musl` target and `musl-gcc` for static builds) and GNU Make.

```sh
make help          # list available targets
make build-musl    # static x86_64-unknown-linux-musl binaries
make test          # workspace unit and integration tests
make check         # fmt, clippy -D warnings, tests, musl build, docs
make install       # installs to PREFIX (default ~/.local), supports DESTDIR
```

On Arch Linux, [packaging/arch/PKGBUILD](packaging/arch/PKGBUILD) builds two split packages:

- `runix`: installs `/usr/bin/runix`, `/usr/bin/runixctl`, man pages, shell completions, and reference glue under `/usr/share/runix/arch/` without changing `/sbin/init`.
- `runix-init`: replaces `systemd-sysvcompat` (`depends=('runix')`, with `systemd` and `eudev` as `optdepends`), symlinks `/usr/bin/init -> runix`, and links `poweroff`, `reboot`, `halt`, and `shutdown` to `runixctl`. No `init=/sbin/runix` flag is needed in GRUB, `systemd-boot`, or `os-prober`; `/usr/lib/systemd/systemd` remains available via `init=/usr/lib/systemd/systemd` as a rescue fallback.

VM tests require KVM and libvirt (`qemu:///session`):

```sh
./scripts/virsh-test.sh                   # Tier 2 initramfs VM test (21/21)
./scripts/virsh-arch-interactive-test.sh  # Arch interactive VM test (55/55)
./scripts/virsh-arch-bootloader-test.sh   # UEFI systemd-boot disk test (49/49)
```

## Status

- **Latest release:** [`v0.1.1-beta`](https://github.com/abhi-vmlinuz/runix/releases/tag/v0.1.1-beta) (signed static-musl tarball, `checksums.txt`, `checksums.txt.minisig`).
- **Host CI:** 192 Rust tests, `clippy -D warnings`, `cargo fmt --check`, static musl build, man pages, shell completions.
- **Arch Linux:** daily-driven on real hardware (`p6`), running unmodified upstream `power-profiles-daemon`, `sshd`, `sshdgenkeys`, `keyd`, `containerd`, `docker`, `docker.socket`, and `bluetooth` units; VM overlay verified booting with `/usr/bin/init -> runix` and no `init=` flag (`shutdown -h now`: 62 ms teardown, 15 ms sync).
- **Void Linux:** previously booted nginx, sshd, chronyd, niri (virgl), and sway (pixman).
- **Key open gaps:** `.timer` units (`I-003`, deferred), sandboxing enforcement (`I-009`), and GRUB VM boot test (`I-060`). See [.continuity/ISSUES.md](.continuity/ISSUES.md).

## Layout

```text
crates/
  runix-core/   .service/.socket parser, DAG, state machine (no syscalls)
  runix/        PID 1 and supervisor daemon (including socket activation)
  runixctl/     control client + multi-call power applets + notify helper
packaging/arch/ split PKGBUILD (runix, runix-init)
units/          sample .service files
scripts/        musl build, installers, rootfs builders, virsh VM tests, bench-init.sh
man/            runix(8), runixctl(1), runix.service(5)
completions/    bash, zsh, fish, nushell
docs/           README.md, BENCHMARKS.md, CLI.md, assets/, milestone1..15 (.tex/.pdf)
```

## Documentation

- [docs/README.md](docs/README.md): architecture boundaries, process lifecycle, Arch unit layout, and comparison with `systemd`, `runit`, `dinit`, `s6`/`s6-rc`, and `OpenRC`.
- [docs/BENCHMARKS.md](docs/BENCHMARKS.md): bare-metal `runix` vs `systemd` measurements from `scripts/bench-init.sh`.
- [docs/CLI.md](docs/CLI.md): CLI reference, multi-call applets, and control socket protocol.
- [packaging/arch/README.md](packaging/arch/README.md): Arch packaging and rescue fallback notes.
- `docs/milestone1.tex` through `docs/milestone15.tex` (with PDFs): chronological build notes.
- [Overview.md](Overview.md): original architecture specification.
- Man pages: `man/runix.8`, `man/runixctl.1`, `man/runix.service.5`.

## License

Not decided yet. This is a personal learning project; ask before using it for anything serious.
