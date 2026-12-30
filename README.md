<img src="docs/assets/runix-logo.svg" alt="runix" width="176" height="56">

> [!WARNING]
> `runix` is under active development and bare-metal testing. Expect breaking changes to CLI flags, unit handling, and defaults. Keep a fallback boot entry (for example `init=/usr/lib/systemd/systemd` on Arch) if you test it on real hardware.

`runix` is a minimal Linux init system and service supervisor written in Rust. It reads systemd `.service`, `.socket`, and monotonic `.timer` unit files directly, builds to static musl binaries (`runix` ~949 KiB, `runixctl` ~613 KiB), and runs PID 1 without D-Bus, a binary journal, or an async runtime.

It is built around three principles: minimal by architecture, observable by design, and recoverable by default. It currently boots Arch Linux on real hardware (`niri`, DMS, `NetworkManager`, `keyd`, Bluetooth, Docker) as well as Arch and Void Linux VMs.

## Key features

- **Direct `.service`, `.socket`, and `.timer` support:** parses `Type=simple|oneshot|forking|notify` (`idle`, `exec`, `dbus`, and `notify-reload` mapped with warnings), `ExecStart/Pre/Stop/Reload`, `Restart=` with backoff and start limits, `User/Group`, `Environment/EnvironmentFile`, `WorkingDirectory`, `PIDFile`, `ConditionPathExists=` / `ConditionPathIsDirectory=`, runtime/state/cache/logs directories, `UMask`, tty stdio, `[Install] Also=`, `@` template instances, and monotonic `.timer` directives (`OnBootSec=`, `OnStartupSec=`, `OnUnitActiveSec=`, `Unit=`).
- **Dependency-driven startup and parallel shutdown:** resolves `After`, `Before`, `Requires`, and `Wants` as a DAG with cycle detection, orders `Type=dbus` units after the loaded system D-Bus bus, and stops services in parallel reverse-dependency waves with timing logs.
- **Cgroups v2, readiness, and socket activation:** tracks each unit in `/sys/fs/cgroup/runix/`, cleans up with `cgroup.kill`, supports credential-authenticated `NOTIFY_SOCKET` (`READY=1`, `STATUS=`, `MAINPID=`), and handles minimal `.socket` activation (`LISTEN_FDS`/`LISTEN_PID`/`LISTEN_FDNAMES`).
- **Core sandboxing:** enforces `NoNewPrivileges=`, `PrivateTmp=`, `PrivateDevices=`, `ProtectSystem=` (`off`/`yes`/`full`/`strict`), `ProtectHome=` (`no`/`yes`/`read-only`/`tmpfs`), `ReadWritePaths=`, and `CapabilityBoundingSet=` in child setup without external libraries. Remaining systemd hardening directives (`SystemCallFilter=`, `RestrictAddressFamilies=`, `MemoryDenyWriteExecute=`, etc.) are parsed and logged as compatibility warnings.
- **Failure recovery in PID 1:** ignores unrecognized bare kernel command-line words (such as `splash`, `rhgb`, or `single`) with warnings, skips missing or malformed individual enabled units so healthy services still boot (degraded boot), and drops into an emergency maintenance shell (`/sbin/sulogin`, fallback `/bin/sh`) with zombie reaping on unrecoverable errors or panics. Emergency output bypasses `runix.log_level=quiet` and writes to the console and `/dev/kmsg`. Automatic reboot/poweroff is strictly opt-in via `runix.on_fatal=`.
- **Single-threaded, non-blocking runtime:** `epoll` + `signalfd` + `timerfd` loop; captures stdout/stderr through bounded non-blocking pipes and rotates text logs at 4 MiB in `/run/runix/runix.log`.
- **No `daemon-reload` needed:** explicit `runixctl start` (when stopped/failed) and `runixctl restart` re-read edited units and newly added `Requires=`/`Wants=` dependencies from disk, validate the graph before mutating state, stop using the old definition so `ExecStop=` matches the running process, and keep automatic `Restart=` on the cached definition.
- **Control client (`runixctl`):** manages units over `/run/runix/control.sock` (`status [--all] [UNIT]`, `blame`, `why [--failed] [--json] [UNIT]`, `watch [--json]`, `start`, `stop`, `restart`, `reload`, `enable [--now]`, `disable`, `cat`, `override`, `poweroff`, `reboot`, `halt`, `shutdown`, and `notify`), plus offline `check [--root PATH] [--unit-dir DIR]... [--enabled-dir DIR] [--json]` and `graph [--format ascii|dot|mermaid|json] [UNIT]` that reuse `runix-core` without touching PID 1. PID 1 checks `SO_PEERCRED` and allows non-root read-only `status`, `blame`, `why`, and `watch`. Also works as a multi-call applet when symlinked as `poweroff`, `reboot`, `halt`, or `shutdown`, and honours `NO_COLOR`.
- **Dual mode:** runs as PID 1 on a real rootfs, or as an unprivileged child subreaper (`PR_SET_CHILD_SUBREAPER`) for host tests without root or a reboot.

Networking, seats, sessions, D-Bus, and authorization are delegated to standalone daemons (`NetworkManager`/`dhcpcd`, `seatd`, `elogind`, classic `dbus-daemon`, and D-Bus-activated `polkitd`/`accounts-daemon`).

## Status and platforms

- **Arch Linux:** daily-driven on bare metal (`p6`) with unmodified upstream units for `power-profiles-daemon`, `sshd`, `sshdgenkeys`, `keyd`, `containerd`, `docker`, `docker.socket`, and `bluetooth`. VM-verified booting directly via `/usr/bin/init -> runix` with no `init=` kernel parameter.
- **Void Linux:** previously booted `nginx`, `sshd`, `chronyd`, `niri`, and `sway` in KVM.
- **Latest release:** [`v0.1.5-beta`](https://github.com/abhi-vmlinuz/runix/releases/tag/v0.1.5-beta) (signed static-musl binaries, `checksums.txt`, `checksums.txt.minisig`).
- **Bare-metal PID 1 vs `systemd`** (same Arch partition, 60s idle; full data in [docs/BENCHMARKS.md](docs/BENCHMARKS.md)): `820 KiB` vs `6,741 KiB` PSS, `176 KiB` vs `4,536 KiB` `Private_Dirty`, `32` vs `185` open fds, `10.0 ms` vs `50.0 ms` idle CPU, `3.22 ms` vs `9.57 ms` status CLI median.
- **Known limitations:** full `OnCalendar=` timer grammar is not implemented yet, remaining systemd hardening directives (`SystemCallFilter=`, `RestrictAddressFamilies=`, `MemoryDenyWriteExecute=`, etc.) are logged as warnings rather than enforced, and GRUB VM boot testing (`I-060`) is still open. See [.continuity/ISSUES.md](.continuity/ISSUES.md).

## Building and installing

Requires Rust (with `x86_64-unknown-linux-musl` and `musl-gcc` for static builds) and GNU Make.

```sh
make help          # list targets
make build-musl    # build static x86_64-unknown-linux-musl binaries
make check         # fmt, clippy -D warnings, tests, musl build, docs
make install       # install to PREFIX (default ~/.local), supports DESTDIR
```

For Arch Linux, [packaging/arch/PKGBUILD](packaging/arch/PKGBUILD) builds split `runix` (side-by-side install) and `runix-init` (replaces `systemd-sysvcompat`, links `/usr/bin/init -> runix` and `{poweroff,reboot,halt,shutdown} -> runixctl`, with `systemd` and `eudev` as `optdepends`). See [packaging/arch/README.md](packaging/arch/README.md).

Before rebooting after unit edits, validate the configuration offline:

```sh
runixctl check                  # check active system configuration
runixctl check --root /mnt/arch # check a mounted root partition
runixctl graph --format mermaid # export the dependency graph
```

VM tests require KVM and libvirt (`qemu:///session`):

```sh
./scripts/virsh-test.sh                   # initramfs VM test
./scripts/virsh-arch-interactive-test.sh  # Arch interactive VM test
./scripts/virsh-arch-bootloader-test.sh   # UEFI systemd-boot disk test
```

## Documentation

- [docs/README.md](docs/README.md): architecture boundaries, process handling, Arch unit layout, and comparison with `systemd`, `runit`, `dinit`, `s6`/`s6-rc`, and `OpenRC`.
- [docs/CLI.md](docs/CLI.md): `runix` flags, kernel command-line options, `runixctl` commands, multi-call applets, and control socket protocol.
- [docs/BENCHMARKS.md](docs/BENCHMARKS.md): bare-metal `runix` vs `systemd` measurements.
- Manual pages: `man/runix.8`, `man/runixctl.1`, `man/runix.service.5`.
- Build notes: `docs/milestone1.tex` through `docs/milestone15.tex` (with PDFs).
- Design spec: [Overview.md](Overview.md).

## License

Copyright 2026 Abhishek Vincent.

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE) for the full text.
