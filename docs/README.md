# runix architecture and comparison guide

> [!WARNING]
> `runix` is under active development and bare-metal testing. Expect breaking changes to CLI flags, unit handling, and defaults. Keep a fallback boot entry (such as `init=/usr/lib/systemd/systemd`) when testing on real hardware.

This document defines what `runix` owns as PID 1 and service supervisor, what it leaves to external tools, how it handles processes and unit files, and how its design compares to `systemd`, `runit`, `dinit`, `s6`/`s6-rc`, and `OpenRC`.

For CLI flags and wire protocol details, see [CLI.md](CLI.md) and the man pages (`man/runix.8`, `man/runixctl.1`, `man/runix.service.5`). For measured bare-metal numbers against `systemd`, see [BENCHMARKS.md](BENCHMARKS.md).

## Scope and responsibilities

`runix` is a single-threaded, static-musl Rust PID 1 and service supervisor (`~949 KiB` for `runix`, `~613 KiB` for `runixctl` on `x86_64-unknown-linux-musl`). Its design boundary stays narrow on purpose: PID 1 handles booting, reaping, supervising, recovering, and shutting down processes while reading standard systemd `.service`, `.socket`, and monotonic `.timer` unit files directly.

### What `runix` owns

- **Early PID 1 setup:** mount `/proc`, `/sys`, `/run`, `/sys/fs/cgroup`, `/dev/pts`, and `/dev/shm`; configure the persistent log file (`/run/runix/runix.log`); set up signal handling (`signalfd`) and the `epoll` + `timerfd` loop.
- **Zombie reaping:** wait on adopted orphaned processes in PID 1 mode, or via `PR_SET_CHILD_SUBREAPER` when tested as an unprivileged host process.
- **Unit loading and compatibility:** parse concrete `.service`, `.socket`, and monotonic `.timer` files (`OnBootSec=`, `OnStartupSec=`, `OnUnitActiveSec=`, `Unit=`) with drop-in overrides (`*.service.d/*.conf`), `%` specifier expansion, `ConditionPathExists=` / `ConditionPathIsDirectory=` (including `!` negation and leading `|` OR triggers), `RuntimeDirectory=`/`StateDirectory=`/`CacheDirectory=`/`LogsDirectory=` (+ `*Mode=`), and `UMask=`.
- **Dependency graph and state machine:** resolve `After=`, `Before=`, `Requires=`, and `Wants=` as a DAG (rejecting cycles), auto-order `Type=dbus` units `After=` the loaded system D-Bus bus unit (`dbus.service`, `dbus-broker.service`, or `dbus-daemon.service`), and drive each unit through `Stopped`, `Starting`, `Running`, `Stopping`, and `Failed`.
- **Process lifecycle and containment:** place each service in its own cgroup v2 directory under `/sys/fs/cgroup/runix/<unit>`, run `ExecStartPre=`, `ExecStart=`, `ExecReload=`, `ExecStop=`, and `ExecStopPost=`, enforce `TimeoutStartSec=`/`TimeoutStopSec=` and restart backoff with start limits, enforce core sandboxing (`NoNewPrivileges=`, `PrivateTmp=`, `PrivateDevices=`, `ProtectSystem=`, `ProtectHome=`, `ReadWritePaths=`, `CapabilityBoundingSet=`), track readiness via `NOTIFY_SOCKET` (`READY=1`, `STATUS=`, `MAINPID=`), and clean up process trees with `cgroup.kill`.
- **Socket activation:** bind Unix stream/datagram (filesystem and `@abstract`) and TCP/UDP listeners declared in `.socket` units, disarm on activity, pass fds starting at fd 3 with `LISTEN_FDS`, `LISTEN_PID`, and `LISTEN_FDNAMES`, and re-arm when the target service stops.
- **Failure recovery:** ignore unrecognized bare kernel command-line words (such as `splash`, `rhgb`, or `single`) with warnings, skip missing or malformed individual enabled units so healthy services still boot (degraded boot), and enter emergency recovery mode (`/sbin/sulogin`, falling back to `/bin/sh`, reaping orphans) on unrecoverable PID 1 errors or panics. Emergency lines bypass `runix.log_level=quiet` and write to the console and `/dev/kmsg`. Automatic reboot/poweroff is opt-in via `runix.on_fatal=`.
- **Logging:** capture service stdout/stderr through non-blocking pipes with bounded per-line buffers and dropped-byte counters, retain the last lines per unit for `runixctl status <unit>` (encoded as structured `RUNIX-STATUS/1`), print to `/dev/console` according to `runix.log_level=` (falling back to `/dev/console` directly before `/proc` is mounted), and append `info` and above to `/run/runix/runix.log` (rotating to `<path>.1` at 4 MiB).
- **Control plane:** serve line-based requests on `/run/runix/control.sock` (`status`, `blame`, `why`, `start`, `stop`, `restart`, `reload`, `enable`, `disable`, `cat`, `override`, `poweroff`, `reboot`) plus client-side `runixctl notify`, `runixctl check`, and `runixctl graph`. PID 1 creates `/run/runix` at `0755 root:root` and binds `control.sock` at `0666`, using `SO_PEERCRED` to allow non-root read-only `status`, `blame`, and `why` from in-memory state only; subreaper uses a private `0700` directory and `0600` socket.
- **Shutdown:** stop services in parallel reverse-dependency waves with graceful `SIGTERM` + `TimeoutStopSec=` escalation to `cgroup.kill`, unmount early filesystems, and call `reboot(2)`.

### What `runix` deliberately leaves out

Keeping these outside PID 1 keeps the runtime small, testable without root, and distro-agnostic:

| Concern | Handled by | Why outside PID 1 |
|---|---|---|
| D-Bus message bus | `dbus-daemon` (classic) | Works with zero systemd dependency and activates `polkitd`, `accounts-daemon`, `upowerd`, and `wpa_supplicant` on demand from `/usr/share/dbus-1/system-services/` |
| Device events and nodes | `systemd-udevd` (Arch) or `eudev` (Void) | Hardware hotplug and rule evaluation do not belong in PID 1 |
| Kernel modules and sysctl | Upstream `systemd-modules-load.service` (with ordering drop-in) and `sysctl --system` | Keeps distro-specific config handling out of PID 1 without custom wrappers |
| Seats, sessions, power | `elogind` or `seatd` | Session management varies by desktop and distro |
| Networking | `NetworkManager` or `dhcpcd` | Network policy changes often and fails independently of PID 1 |
| Authorization | `polkitd` (D-Bus activated) | On-demand activation avoids duplicate-daemon races with `dbus-daemon` |
| Binary journal | None (text log `/run/runix/runix.log`) | Plain text rotates cleanly at 4 MiB and needs no custom reader |
| User-level session bus / units | `dbus-run-session -- niri --session` + compositor `spawn-at-startup` | `runix` does not implement `systemd --user` |
| Full `OnCalendar=` timers | Not implemented (`cron` or external schedulers) | Monotonic `.timer` units cover boot delays and periodic intervals without a calendar parser |

## Process handling

### Startup and ordering

`runix` builds its dependency graph before entering the event loop. Ordering is event-driven on `epoll` rather than sleep-based polling:

1. Units with no pending predecessors launch in parallel immediately (on Arch, `getty-tty1.service` has zero daemon `After=` or `Before=` dependencies so the login prompt appears right away and shuts down in parallel with `elogind.service`).
2. `Type=notify` units stay in `Starting` until `READY=1` arrives on their per-unit `NOTIFY_SOCKET` (or `TimeoutStartSec=` expires).
3. `Type=dbus` units are automatically ordered `After=` the loaded system D-Bus bus unit when one exists (unless an explicit `Before=`/`After=` would create a cycle). Because `dbus-broker.service` on Arch runs as `Type=notify`, waiting D-Bus clients launch in parallel the moment `dbus-daemon` binds `/run/dbus/system_bus_socket`.
4. `Type=oneshot` units remain blocking to dependents until their final `ExecStart=` line exits with code 0.
5. `Type=forking` units validate `PIDFile=` liveness (non-blocking, bounded 64-byte reads with scheduled retries) when the parent exits, relabel the tracked PID, preserve `started_at` for uptime, and check cgroup emptiness when no `PIDFile=` is given.
6. `NOTIFY_SOCKET` senders are authenticated with kernel credentials (`SO_PASSCRED`); `MAINPID=` and `PIDFile=` PIDs are accepted only when they are positive, alive, and belong to the unit (its cgroup, or its process tree when cgroups are unavailable). Notifications from outside the unit are ignored.

### Unit discovery, live edits, and package installs

`runix` searches these directories in precedence order (`crates/runix-core/src/paths.rs`):

1. `/etc/runix/system` (native overrides and local distro glue)
2. `/run/runix/system` (runtime units)
3. `/usr/lib/runix/system` (packaged runix units)
4. `/etc/systemd/system`
5. `/run/systemd/system`
6. `/usr/lib/systemd/system` (created by distro packages themselves, e.g. `pacman -S openssh`)

`runix` does not create or copy files into `/usr/lib/systemd/system/`. Packages install their own `.service`, `.socket`, and `.timer` files there. When a user runs:

```bash
sudo runixctl enable --now sshd.service
# equivalent to:
sudo runixctl enable sshd.service
sudo runixctl start sshd.service
```

`runixctl enable` creates a symlink `/etc/runix/enabled/sshd.service -> /usr/lib/systemd/system/sshd.service` (creating `/etc/runix/enabled/` if missing), accepts instantiated `@` templates such as `getty@tty2.service` (rejecting bare `getty@.service`), and recursively enables units listed in `[Install] Also=` (with specifier expansion and cycle protection).

There is no `daemon-reload` command. On explicit `runixctl start` (when stopped/failed) and `runixctl restart`, `runix` re-reads the unit and any new or inactive `Requires=`/`Wants=` dependencies from disk, checks that `.service` units define `ExecStart=`, and validates the combined dependency graph before mutating supervisor state. On `restart`, it runs `ExecStop=` with the old definition, swaps only `service.unit` (preserving PID, cgroup, logs, and start limiter), and starts the new definition. A `start` issued while a unit is stopping queues a start after the stop completes, retrying a failed `Requires=` unit clears stale `failed` state across the queued closure, and start-limit refusals return an explicit error to the caller. Automatic `Restart=` on crash keeps the cached definition so a half-edited file never goes live unexpectedly.

`Type=oneshot` units with `RemainAfterExit=yes` stay `running` after a clean exit so `ExecStop=` and `ExecStopPost=` run on stop or shutdown instead of immediately.

`runixctl stop` only stops the named unit and does not cascade to reverse `Requires=` dependents (matching `runit`/`s6` semantics). Stop dependent units explicitly when you want them down too.

### D-Bus activation race lesson (`I-097`)

When classic `dbus-daemon` runs without systemd integration, it launches any service in `/usr/share/dbus-1/system-services/` that has a direct `Exec=` line whenever a client queries that bus name. If `runix` also enables a boot unit for the same daemon and a client requests it first, `dbus-daemon` claims the bus name and the supervised copy exits 1 in a restart loop.

For daemons that ship working direct `Exec=` D-Bus launchers (`polkitd`, `accounts-daemon`), letting `dbus-daemon` activate them on demand (matching `runit`/Void) avoids custom units and removes the double-launch race completely.

### Service teardown, explainability, and failure

- On `stop`, `runix` runs `ExecStop=` lines (if defined), sends `SIGTERM` to the unit's cgroup, waits up to `TimeoutStopSec=` (default 2000 ms), falls back to `cgroup.kill`, and runs `ExecStopPost=` lines after process teardown (also run after unexpected main-process exit, skipping only on shutdown hard-deadline forced stop).
- On `reload`, `runixctl reload <unit>` runs `ExecReload=` lines asynchronously with `$MAINPID` expanded.
- When a start fails inside `ExecStartPre=`, `last_exit` preserves the hook's exit code or signal; spawn failures and start timeouts record `None` so status never shows a stale exit code from a previous run.
- After `StartLimitBurst` restarts within `StartLimitIntervalSec`, `runix` marks the unit `Failed` and stops retrying; backoff is capped at 60 seconds.
- `runixctl why [--failed] [--json] [UNIT]` reports the recorded origin/duration, exit/signal, condition skip, start-limit hit, or missing/failed `Requires=` blocker.
- `runixctl` honours `NO_COLOR`, strips ANSI escapes when stdout is not a TTY, and exits cleanly on `BrokenPipe`.

### Hardening and stdio

- Children spawn with a clean environment (`DEFAULT_SERVICE_PATH` plus unit `Environment=`/`EnvironmentFile=`), default umask `0022` (overridable by `UMask=`), and `User=`/`Group=` including supplementary groups via `setgroups`.
- Interactive gettys use `StandardInput=tty`, `StandardOutput=tty`, `StandardError=tty`, and `TTYPath=/dev/tty1` so `agetty --noreset - linux` receives a real controlling terminal in a fresh session.
- `StandardOutput=null` and `StandardError=null` discard noisy daemon streams.
- Core sandboxing (`NoNewPrivileges=`, `PrivateTmp=`, `PrivateDevices=`, `ProtectSystem=`, `ProtectHome=`, `ReadWritePaths=`, `CapabilityBoundingSet=`) is enforced in child setup via raw `libc` syscalls and private mount namespaces. Remaining directives (`SystemCallFilter=`, `RestrictAddressFamilies=`, `MemoryDenyWriteExecute=`, etc.) are logged at `info` as compatibility warnings.

## Comparison with other init systems

Each init system optimizes for a different set of constraints. The table compares architectural choices rather than scoring features.

| Aspect | `runix` | `systemd` | `runit` | `dinit` | `s6` / `s6-rc` | `OpenRC` |
|---|---|---|---|---|---|---|
| Primary language / link | Rust, static musl | C, glibc (musl unsupported upstream) | C, static-friendly (glibc or musl) | C++, glibc or musl | C, static-friendly (`skalibs`, musl common) | C, glibc or musl |
| Native unit format | Systemd `.service`, `.socket`, monotonic `.timer` | Systemd `.service`, `.socket`, `.timer`, targets, etc. | `run` shell scripts in service dirs | Custom declarative service files | `execline` / shell scripts + compiled DB (`s6-rc`) | OpenRC shell scripts (`init.d`) |
| Distro package unit reuse | Reads upstream `.service` / `.socket` directly | Native | Needs distro-specific `-runit` packages | Needs distro-specific `-dinit` packages | Needs distro-specific `-s6` packages | Needs distro-specific `-openrc` packages |
| Dependency ordering | Event-driven DAG (`After`/`Before`/`Requires`/`Wants`) | Event-driven DAG + targets | Minimal (no built-in DAG; `sv check` in `run` scripts) | Declarative DAG (`depends-on`, `waits-for`) | Declarative DAG compiled by `s6-rc` | Declarative DAG (`need`, `use`, `before`, `after`) |
| Process tracking | Cgroup v2 (`cgroup.kill`) + `PIDFile=` / `MAINPID=` | Cgroup v2 | Direct child PID (daemons must stay foreground) | Direct child PID (optional `pid-file` / notifications) | Direct child PID via `s6-supervise` | PID files or optional cgroup support |
| Readiness notification | `NOTIFY_SOCKET` (`sd_notify`) | `NOTIFY_SOCKET` (`sd_notify`) | Custom `check` script (`sv check`) | Notification fd (`ready-notification`) | Notification fd (`s6-notifyoncheck` / fd) | `notify` fd / PID file |
| Socket activation | Minimal `.socket` (`LISTEN_FDS`/`PID`/`FDNAMES`) | Full `.socket` | External tool (`chpst`/wrapper) | Not built in | External tool (`s6-ipcserver` / `s6-tcpserver`) | Not built in |
| Logging | Non-blocking pipes + rotating text file `/run/runix/runix.log` | `systemd-journald` (binary journal) | `svlogd` companion process | Log files or external logger | `s6-log` companion process | Syslog / log files |
| D-Bus requirement | None in PID 1 | Integrated (`systemd-logind`, `org.freedesktop.systemd1`) | None | None | None | None |
| Event loop / concurrency | Single-threaded `epoll` + `signalfd` + `timerfd` | Event loop (`sd-event`) | Poll/sleep loop per `runsv` | Single-threaded event loop (`epoll`/`kqueue`) | `iopoll` per `s6-supervise` | One-shot commands + optional `supervise-daemon` |
| Unprivileged test mode | Built-in `PR_SET_CHILD_SUBREAPER` mode | Container/VM only (`systemd-nspawn`/QEMU) | `runsvdir` runs as any user | Runs as user instance | `s6-svscan` runs as any user | Primarily root/container |
| Hardening / sandboxing | Core subset enforced (`NoNewPrivileges`, `PrivateTmp`, `PrivateDevices`, `ProtectSystem`, `ProtectHome`, `ReadWritePaths`, `CapabilityBoundingSet`) | Extensive (seccomp, namespaces, caps, LSM) | Manual via `chpst` | Basic (uid/gid, rlimits, chroot) | External (`s6-applyuidgid`, wrappers) | Basic (`start-stop-daemon` options) |
| Maturity / scope | Active development / testing (Arch + Void) | Industry default across major distros | Production on Void, Artix, Devuan | Production on Chimera Linux, Artix | Production on Artix, containers | Production on Gentoo, Alpine, Artix |

### Trade-offs in plain terms

- **Compared to `systemd`:** `runix` leaves out `OnCalendar=` timers, `systemd --user`, binary journals, full seccomp/LSM sandboxing, and many unit types in exchange for a static musl PID 1 under 1 MiB with zero D-Bus or `libsystemd` dependency.
- **Compared to `runit` / `s6` / `dinit` / `OpenRC`:** `runix` keeps a small, non-systemd footprint and delegates networking, seats, and D-Bus to standalone daemons, while reading unmodified distro `.service`, `.socket`, and monotonic `.timer` units directly instead of maintaining separate service repositories.
- **Known cost of that trade-off:** `runix` must faithfully match the subset of systemd unit semantics that real packages rely on (such as `Type=dbus` ordering, `ConditionPathExists=|!`, `StateDirectory=`, and `NOTIFY_SOCKET`), and classic `dbus-daemon` does not coordinate activation with PID 1 the way `systemd` does.

## Current Arch unit layout

On Arch Linux, `runix` runs upstream package units directly wherever possible:

- **Running directly from `/usr/lib/systemd/system/`:** `dbus.socket` (with `Service=dbus-broker.service` drop-in under `/etc/runix/system/dbus.socket.d/`), `systemd-modules-load.service` (with ordering drop-in under `/etc/runix/system/systemd-modules-load.service.d/`), `bluetooth.service` (with `ConditionPathIsDirectory=` reset drop-in under `/etc/runix/system/bluetooth.service.d/`), `power-profiles-daemon.service`, `sshd.service`, `sshdgenkeys.service`, `keyd.service`, `containerd.service`, `docker.service`, and `docker.socket`.
- **D-Bus activated on demand (no unit enabled in `runix`):** `polkitd`, `accounts-daemon`, `upowerd`, `nm-dispatcher`.
- **Minimal distro glue in `scripts/arch/`:** `dbus-broker.service` (socket-activated classic `dbus-daemon`, no wrapper script), `elogind.service`, `udev.service`, `udev-trigger.service`, `sysctl.service`, `user-runtime-dir.service`, `getty-tty1.service`, `NetworkManager.service`, `wpa_supplicant.service`, and fallback `network.service` (when NetworkManager is not used).

## Debian 13 (`trixie`) VM testbed

[../scripts/virsh-debian-test.sh](../scripts/virsh-debian-test.sh) boots the official Debian 13 `nocloud` qcow2 image twice with `runix` as PID 1 (`runix.log_level=debug runix.log_file=/var/log/runix.log`), verifying `dash` as `/bin/sh`, unmodified upstream socket-activated `dbus.service` + `dbus.socket` (`User=messagebus`, `ExecReload=`, and D-Bus activation of `polkitd` via a drop-in removing `--systemd-activation`), live `uuidd.socket` activation via `uuidgen -t` (`ProtectSystem=strict`, `ProtectHome=yes`, `PrivateDevices=yes`), `systemd-tmpfiles-clean.timer`, `systemd-modules-load.service`, `systemd-sysctl.service`, `runixctl check | head`, `runixctl why`, multi-boot persistent debug logs (`boot_count=1 -> 2`), and clean poweroff.

## Arch packaging (`runix` + `runix-init`)

[../packaging/arch/PKGBUILD](../packaging/arch/PKGBUILD) builds two split packages for Arch Linux:

- `runix`: installs `/usr/bin/runix`, `/usr/bin/runixctl`, man pages, completions, empty `/etc/runix/{system,enabled}`, and reference Arch glue under `/usr/share/runix/arch/` without modifying `/sbin/init`.
- `runix-init`: replaces `systemd-sysvcompat` (`provides=('systemd-sysvcompat' 'init')`) with only `depends=('runix')` (`systemd` and `eudev` are `optdepends`). Symlinks `/usr/bin/init` (and `/sbin/init`) to `runix`, and `poweroff`/`reboot`/`halt`/`shutdown` to `runixctl`. Bootloaders need no `init=/sbin/runix` flag; on stock Arch, `/usr/lib/systemd/systemd` remains available via `init=/usr/lib/systemd/systemd` as a rescue fallback.

## Known gaps

The full tracker lives in [../.continuity/ISSUES.md](../.continuity/ISSUES.md). Key open items:

- Full `OnCalendar=` syntax for `.timer` units is not yet implemented (monotonic directives work).
- Remaining systemd hardening directives (`SystemCallFilter=`, `RestrictAddressFamilies=`, `MemoryDenyWriteExecute=`, etc.) are logged as warnings rather than enforced.
- `I-037`: `<target>.wants/` auto-discovery is intentionally not enabled so `/etc/runix/enabled/` stays the single explicit source of truth (matching `runit`'s `/var/service/` model).
- `I-002`: drop-in parse errors report line numbers from the concatenated text rather than the originating file.
- `I-060`: GRUB VM boot test is still open.
- Void Linux validation against the latest `main` build (`target/rootfs.qcow2` rebuild and `getty` setup for `I-004`).
