# runix

A minimal Linux init system and service supervisor in Rust. It reads systemd `.service` files, but that's where the resemblance ends. No D-Bus requirement, no binary journal, no async runtime in PID 1.

I started this to learn Linux properly while maintaining something real. It now boots my laptop into a niri + DMS session, and it runs Docker on Arch. It is still a personal project, not a systemd replacement pitch.

## What it does

- Parses `.service` units (`Type=simple|oneshot|forking|notify`, `ExecStart/Pre/Stop/Reload`, `Restart=` with backoff and start limits, `User/Group`, `Environment/EnvironmentFile`, `WorkingDirectory`, `PIDFile`, tty stdio via `StandardInput/Output/Error=` and `TTYPath=`)
- Resolves dependencies as a DAG (`After/Before/Requires/Wants`) with a deterministic state machine: Stopped, Starting, Running, Stopping, Failed
- Supervises services in cgroups v2, one cgroup per unit under `/sys/fs/cgroup/runix/`, torn down with `cgroup.kill` instead of PID-file guessing
- Readiness through `NOTIFY_SOCKET` (`READY=1`, `STATUS=`), the sd_notify protocol
- Captures stdout/stderr through non-blocking pipes with a bounded buffer and a dropped-byte counter, so a chatty service can't deadlock itself on a full pipe
- Single-threaded `epoll` + `signalfd` + `timerfd` event loop. No tokio in PID 1, on purpose
- `runixctl` talks to PID 1 over `/run/runix/control.sock`: status (overview table, failed causes, per-unit last exit and recent output), start/stop/restart, enable/disable, cat/override, poweroff/reboot
- Dual mode: as PID 1 it does early mounts, reaping and power; as a normal process it sets `PR_SET_CHILD_SUBREAPER` and runs inside a delegated cgroup, so you can test it on your host without root or a reboot

Networking, seats and sessions are delegated to tools that already do them well: dhcpcd, seatd, elogind, dbus-broker.

## Status

Verified so far, mostly in VMs, some on real hardware:

- Void Linux rootfs booting to nginx, sshd, chronyd with READY notifications; niri (virgl) and sway (pixman) graphical sessions
- Arch Linux: cloud image boot, Wayland desktops (sway, niri via seatd, unprivileged user), XFCE/X11 with elogind and polkit
- Dev-ready Arch: udev, sysctl, cgroup controllers, DHCP/DNS, pacman, and `docker run --rm hello-world` under runix as PID 1
- Real bootloader boot: UEFI + systemd-boot disk image, getty on a real tty with instant login
- Real laptop: DMS + niri session confirmed working
- 161 Rust tests, clippy clean, static musl binaries (`runix`, `runixctl`)

Known gaps: no `.socket` activation yet, no persistent log sink, GRUB boot path not boot-tested. The list lives in `.continuity/ISSUES.md`.

## Layout

```
crates/
  runix-core/   .service parser, dependency DAG, state machine (no syscalls)
  runix/        PID 1 and supervisor daemon
  runixctl/     CLI client for the control socket
units/          sample .service files
scripts/        musl build, initramfs/rootfs builders, virsh VM tests, Arch installer
man/            runix(8), runixctl(1), runix.service(5)
completions/    bash, zsh, fish, nushell
docs/           milestone study notes, milestone1..15 (.tex and .pdf)
Overview.md     the original architecture spec
```

## Building and testing

```bash
cargo test --workspace
./scripts/ci.sh            # fmt, clippy -D warnings, tests, static musl build
./scripts/build-musl.sh    # static x86_64-unknown-linux-musl binaries
./scripts/virsh-test.sh    # initramfs VM boot test
./scripts/virsh-live.sh    # live Void VM you can open in virt-manager
```

The VM tests need KVM and libvirt (`qemu:///session`). The Arch scripts under `scripts/` build desktop/dev images and can install runix alongside a stock systemd boot entry. Keep that stock entry. An escape hatch you never use is still worth having.

## Docs

Each milestone has study notes in `docs/milestoneN.tex` (compiled PDFs alongside), from the first supervisor loop to the real-tty getty work. `Overview.md` is the design spec this all started from. Man pages cover the daemon, the CLI and the unit format.

## License

Not decided yet. This is a personal learning project; ask before using it for anything serious.
