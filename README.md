<img src="docs/assets/runix-logo.svg" alt="runix" width="176" height="56">

`runix` is a minimal Linux init system and service supervisor written in Rust. It reads systemd `.service` and `.socket` unit files directly, builds to static musl binaries (`runix` ~865 KiB, `runixctl` ~410 KiB), and runs PID 1 without D-Bus, a binary journal, or an async runtime.

It is designed to stay small and predictable like `runit`, `dinit`, and `s6`, while letting unmodified distro unit files run without maintaining separate service repositories. It currently boots Arch Linux on real hardware (niri, DMS, NetworkManager, keyd, Bluetooth, Docker) as well as Arch and Void Linux VMs.

## Key features

- **Direct `.service` and `.socket` support:** parses `Type=simple|oneshot|forking|notify` (`idle`, `exec`, `dbus`, and `notify-reload` mapped with warnings), `ExecStart/Pre/Stop/Reload`, `Restart=` with backoff and start limits, `User/Group`, `Environment/EnvironmentFile`, `WorkingDirectory`, `PIDFile`, `ConditionPathExists=` / `ConditionPathIsDirectory=`, runtime/state/cache/logs directories, `UMask`, tty stdio, `[Install] Also=`, and `@` template instances.
- **Dependency-driven startup and parallel shutdown:** resolves `After`, `Before`, `Requires`, and `Wants` as a DAG with cycle detection, orders `Type=dbus` units after the loaded system D-Bus bus, and tears services down in parallel reverse-dependency waves with timing logs.
- **Cgroups v2, readiness, and socket activation:** tracks each unit in `/sys/fs/cgroup/runix/`, cleans up with `cgroup.kill`, supports `NOTIFY_SOCKET` (`READY=1`, `STATUS=`, `MAINPID=`), and handles minimal `.socket` activation (`LISTEN_FDS`/`LISTEN_PID`/`LISTEN_FDNAMES`).
- **Simple, non-blocking runtime:** single-threaded `epoll` + `signalfd` + `timerfd` loop; captures stdout/stderr through bounded non-blocking pipes and rotates text logs at 4 MiB in `/run/runix/runix.log`.
- **Control client (`runixctl`):** manages units over `/run/runix/control.sock` (`status [--all] [UNIT]`, `blame`, `start`, `stop`, `restart`, `reload`, `enable [--now]`, `disable`, `cat`, `override`, `poweroff`, `reboot`, `halt`, `shutdown`, and `notify`). PID 1 allows non-root `status`/`blame` and requires root for other commands. Also acts as a multi-call applet when symlinked as `poweroff`, `reboot`, `halt`, or `shutdown`, and honours `NO_COLOR`.
- **Dual mode:** runs as PID 1 on a real rootfs, or as an unprivileged child subreaper (`PR_SET_CHILD_SUBREAPER`) for host tests without root or a reboot.

Networking, seats, sessions, D-Bus, and authorization are delegated to standalone daemons (`NetworkManager`/`dhcpcd`, `seatd`, `elogind`, classic `dbus-daemon`, and D-Bus-activated `polkitd`/`accounts-daemon`).

## Status and platforms

- **Arch Linux:** daily-driven on bare metal (`p6`) with unmodified upstream units for `power-profiles-daemon`, `sshd`, `sshdgenkeys`, `keyd`, `containerd`, `docker`, `docker.socket`, and `bluetooth`. VM-verified booting directly via `/usr/bin/init -> runix` with no `init=` kernel parameter.
- **Void Linux:** previously booted `nginx`, `sshd`, `chronyd`, `niri`, and `sway` in KVM.
- **Latest release:** [`v0.1.1-beta`](https://github.com/abhi-vmlinuz/runix/releases/tag/v0.1.1-beta) (signed static-musl binaries, `checksums.txt`, `checksums.txt.minisig`).
- **Bare-metal PID 1 vs `systemd`** (same Arch partition, 60s idle; full data in [docs/BENCHMARKS.md](docs/BENCHMARKS.md)): `820 KiB` vs `6,741 KiB` PSS, `176 KiB` vs `4,536 KiB` `Private_Dirty`, `32` vs `185` open fds, `10.0 ms` vs `50.0 ms` idle CPU, `3.22 ms` vs `9.57 ms` status CLI median.
- **Open gaps:** `.timer` units (`I-003`, deferred), sandboxing enforcement (`I-009`), and GRUB VM test (`I-060`). See [.continuity/ISSUES.md](.continuity/ISSUES.md).

## Building and installing

Requires Rust (with `x86_64-unknown-linux-musl` and `musl-gcc` for static builds) and GNU Make.

```sh
make help          # list targets
make build-musl    # build static x86_64-unknown-linux-musl binaries
make check         # fmt, clippy -D warnings, tests, musl build, docs
make install       # install to PREFIX (default ~/.local), supports DESTDIR
```

For Arch Linux, [packaging/arch/PKGBUILD](packaging/arch/PKGBUILD) builds split `runix` (side-by-side install) and `runix-init` (replaces `systemd-sysvcompat`, links `/usr/bin/init -> runix` and `{poweroff,reboot,halt,shutdown} -> runixctl`, with `systemd` and `eudev` as `optdepends`). See [packaging/arch/README.md](packaging/arch/README.md).

VM tests require KVM and libvirt (`qemu:///session`):

```sh
./scripts/virsh-test.sh                   # initramfs VM test (21/21)
./scripts/virsh-arch-interactive-test.sh  # Arch interactive VM test (55/55)
./scripts/virsh-arch-bootloader-test.sh   # UEFI systemd-boot disk test (49/49)
```

## Documentation

- [docs/README.md](docs/README.md): architecture boundaries, process handling, Arch unit layout, and comparison with `systemd`, `runit`, `dinit`, `s6`/`s6-rc`, and `OpenRC`.
- [docs/CLI.md](docs/CLI.md): `runixctl` commands, multi-call applets, and control socket protocol.
- [docs/BENCHMARKS.md](docs/BENCHMARKS.md): bare-metal `runix` vs `systemd` measurements.
- Manual pages: `man/runix.8`, `man/runixctl.1`, `man/runix.service.5`.
- Build notes: `docs/milestone1.tex` through `docs/milestone15.tex` (with PDFs).
- Design spec: [Overview.md](Overview.md).

## License

Copyright 2026 Abhishek Vincent.

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE) for the full text.
