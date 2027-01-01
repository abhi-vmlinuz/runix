# Decisions

Append-only. Newest at the bottom. Don't edit old entries; supersede them with a new one.

## D-001: `.service` is the native unit format, with a format-agnostic internal IR
- Date: 2026-12-24
- Chose: Keep systemd `.service` files as the primary/native format through Milestone 5; parse into `runix_core::units::Unit` (`crates/runix-core/src/units/mod.rs`). A second native format is only considered post-MVP.
- Over: Inventing a custom `runix` DSL first or a TOML format as the primary format.
- Because: Ecosystem compatibility is the main differentiator over runit/s6/dinit, and the supervisor already consumes only `Unit`/`UnitGraph`, not INI text. A new format would be a thin parser front-end later.
- Revisit if: `.service` syntax cannot express a needed feature (e.g. structured health checks, typed argv arrays, runit-style hooks) after Milestone 5.

## D-002: No async runtime in `crates/runix`; single-threaded epoll + signalfd + timerfd
- Date: 2026-12-24
- Chose: `rustix` + `libc` with one epoll loop, signalfd for SIGCHLD/SIGTERM/SIGINT/SIGPWR/SIGQUIT, timerfd for periodic tick. No `tokio`, no `async-std`, no threads.
- Over: Async runtime or multi-threaded event handling in PID 1.
- Because: Fork safety and memory overhead in PID 1; the Overview requires it.
- Revisit if: A future subsystem (e.g. many control connections) needs concurrency, but prefer non-blocking state machines first.

## D-003: Dual execution mode; subreaper uses `libc::prctl(PR_SET_CHILD_SUBREAPER, 1)`
- Date: 2026-12-24
- Chose: PID 1 when `pid == 1`, otherwise `prctl(PR_SET_CHILD_SUBREAPER, 1)`. In non-PID-1, SIGTERM/SIGINT/SIGPWR exit cleanly with code 0; in PID 1, SIGTERM/SIGPWR power off, SIGINT/SIGQUIT reboot via the reboot syscall.
- Over: `rustix::process::set_child_subreaper(None)` (which passes 0 and clears the flag in rustix 1.1.7) and over requiring root for tests.
- Because: Discovered the rustix wrapper bug during Milestone 1; using the raw prctl with arg 1 is explicit and correct.
- Revisit if: `rustix` exposes a correct boolean API.

## D-004: Per-unit cgroup v2 placement in `pre_exec`; teardown via SIGTERM/grace/`cgroup.kill`
- Date: 2026-12-25
- Chose: Each service gets its own cgroup directory. The child writes its own pid to `cgroup.procs` between fork and exec (`cgroups::write_self_pid_to`). Stop runs `ExecStop=`, SIGTERM to every pid in `cgroup.procs`, waits `--stop-grace-ms` (default 2000), then writes `1` to `cgroup.kill` for survivors.
- Over: PID-file-only tracking, or spawning then moving the pid afterwards (races with early forks).
- Because: Eliminates PID-file races and guarantees grandchildren are in the unit cgroup.
- Revisit if: kernel without `cgroup.kill` needs a fallback tree-walk.

## D-005: Cgroup base paths by mode
- Date: 2026-12-25
- Chose: PID 1 uses `/sys/fs/cgroup/runix/<unit>`. Subreaper uses `<cgroup2-mount>/<current-cgroup>/runix-<pid>/<unit>` and falls back to no cgroups with a warning if the delegated cgroup is not writable. PID 1 treats cgroup setup failure as fatal.
- Over: Fixed `/sys/fs/cgroup/runix` for subreaper tests (would collide between parallel tests and may not be writable) or skipping cgroups in tests.
- Because: Unprivileged host tests exercise real cgroup v2 via the delegated user cgroup; per-instance pid suffix prevents parallel collisions.

## D-006: Log pipe backpressure policy: non-blocking drain and bounded buffers with drop counter
- Date: 2026-12-25
- Chose: Service stdout/stderr are pipes with `O_NONBLOCK` read ends registered in epoll. Complete lines are emitted as `runix: <unit>: <line>`. Incomplete-line buffers are capped at 64 KiB (`LOG_BUFFER_LIMIT`); oldest bytes are dropped and counted, with a rate-limited warning (`LOG_NOTICE_INTERVAL = 1s`). Log rotation is external.
- Over: Blocking writes from services, unbounded buffers, or per-service logger processes at this stage.
- Because: The supervision loop must never deadlock a service by capturing its logs.
- Revisit if: Tier 5 rootfs usage shows the sink is too slow; fallback is an s6-log-style per-service logger process.

## D-007: Restart/backoff/start-limit policy
- Date: 2026-12-25
- Chose: `RestartSec=` base delay (default 100 ms), exponential backoff `base * 2^(n-1)` capped at 60 s (`MAX_RESTART_DELAY`), stable-uptime reset at 10 s (`STABLE_UPTIME`), start limit default 5 starts / 10 s (`START_LIMIT_BURST`, `START_LIMIT_INTERVAL`). `[Unit] StartLimitBurst=` and `StartLimitIntervalSec=` override per unit; zero interval disables the limit. Hitting the limit marks the unit `Failed` with log `start limit reached for <unit>: N starts within <interval>; giving up`.
- Over: Restarting without delay or without a cap (hot crash loops), or hardcoding limits.
- Because: Matches systemd's common knobs while keeping the supervisor loop responsive; pure logic lives in `runix-core::state` with unit tests.

## D-008: `Type=` compatibility mappings
- Date: 2026-12-25
- Chose: Native `simple`, `oneshot`, `forking`, `notify`. Map `idle` and `exec` to `simple`, `notify-reload` to `notify`, each with a warning. `Type=forking`: parent exit 0 reads `PIDFile=` (20x10ms retry) to set the main pid; `check_cgroups` polls `cgroup.events` `populated` on timer ticks and treats an empty cgroup as a successful exit when no pid is tracked. `Type=notify` stays in `Starting` until `READY=1`.
- Over: Rejecting units with unknown Type values, or treating forking as instantly ready with no pid/cgroup monitoring.
- Because: Real units use `idle` (`getty@.service`), `notify-reload` (`dbus-broker.service`), and forking daemons (`nginx`); compatibility requires tolerating them.
- Revisit if: Better forking exit-status tracking is needed (requires monitoring pid or cgroup exit event).

## D-009: `Type=oneshot` executes every `ExecStart=` line sequentially
- Date: 2026-12-25
- Chose: `Service.pending_exec: VecDeque<ExecCommand>`; the first ExecStart is spawned, and when a oneshot exits 0 the next is spawned in the same cgroup under the same log prefix. Non-zero clears the queue and follows failure/restart logic.
- Over: Warning and using only the first ExecStart (previous behavior).
- Because: systemd allows multiple ExecStart lines only for oneshot and runs them in order.

## D-010: Clean service environment and identity
- Date: 2026-12-25
- Chose: `ChildTable::spawn` calls `env_clear()`, sets `PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`, then applies the unit's `Environment=`/`EnvironmentFile=`. `User=`/`Group=` resolve to `Identity { uid, gid, groups }` via getpwnam/getgrnam/getgrouplist in the parent and are applied in `pre_exec` through `setgroups`/`setgid`/`setuid`.
- Over: Inheriting the supervisor's environment and only setting primary uid/gid via `CommandExt`.
- Because: Matches systemd's controlled environment expectation and gives supplementary groups.

## D-011: Control protocol is a one-request-per-connection line protocol
- Date: 2026-12-25
- Chose: `runixctl` sends one newline-terminated line (max 4096 bytes) to `/run/runix/control.sock` (PID 1) or `--control-socket` path; `runix` replies with `OK` plus zero or more payload lines or `ERR <message>`, then closes the connection (EOF-framed). Commands: `STATUS`, `START`, `STOP`, `RESTART`, `ENABLE`, `DISABLE`. `runixctl` exit codes: 0 success, 1 server/connection error, 2 usage error.
- Over: D-Bus or length-prefixed JSON (both allowed by the Overview; line protocol avoids extra dependencies).
- Because: Trivial to implement, test and debug over the serial console; `runix-core/src/protocol.rs` holds shared parsing with unit tests.

## D-012: `NOTIFY_SOCKET` is per-unit and only exported to `Type=notify`
- Date: 2026-12-25
- Chose: Bind one Unix datagram socket per notify unit (`/run/runix/notify/<unit>.sock` in PID 1, `<tmp>/runix-notify-<pid>/<unit>.sock` in subreaper), lazily creating the directory on first registration, and pass its path as `NOTIFY_SOCKET`. Supported fields: `READY=1`, `STATUS=`, `RELOADING=`, `STOPPING=`, `WATCHDOG=` (accepted/ignored), `MAINPID=` (warns if different from spawned pid).
- Over: A single shared socket requiring `SCM_CREDENTIALS` pid attribution, or a global socket for all service types.
- Because: Per-unit sockets are simple to attribute and clean up; non-notify services don't need a notify socket.

## D-013: Drop-in directories via concatenation before parsing
- Date: 2026-12-25
- Chose: `UnitLoader::dropin_files` collects template drop-ins (`<prefix>@.service.d/*.conf`) then instance drop-ins (`<unit>.d/*.conf`), sorted by filename, with earlier `--unit-dir` directories shadowing same-named files. `UnitLoader::load` concatenates base + drop-ins and parses once, reusing empty-value reset and append semantics.
- Over: Parsing each file into separate structures and merging fields manually.
- Because: systemd drop-in semantics (scalars override, lists append, empty resets) already match the parser's directive rules; concatenation is simple and tested.
- Revisit if: Error line numbers need to point at individual files.

## D-014: VM test strategy (Tier 2 initramfs, Tier 3 Void rootfs, live viewing)
- Date: 2026-12-25
- Chose: Tier 2: `scripts/mk-initramfs.sh` + `scripts/virsh-test.sh` (21 serial assertions). Tier 3: `scripts/build-rootfs.sh` builds a Void rootfs qcow2 from the official tarball (SHA-256 verified) with nginx/chrony/socat/curl installed via xbps in a user-namespace chroot; `scripts/virsh-rootfs-test.sh` boots it with `init=/sbin/runix` (28 assertions). The boot-test script is spawned only when kernel cmdline has `runix.boot_test=1`. `scripts/virsh-live.sh` starts a persistent domain with SPICE/VGA console for live viewing.
- Over: Boot-only checks without assertions, or requiring host root to build images.
- Because: Unprivileged fakeroot + mke2fs -d + qemu-img + unshare enables complete real-rootfs testing without host root; `runix.boot_test=1` lets the same image be inspected live.

## D-015: Early PID 1 mounts include /dev/pts, /dev/shm and a /dev/ptmx fallback
- Date: 2026-12-25
- Chose: `mounts.rs` mounts `devpts` on `/dev/pts` (`mode=0620,ptmxmode=0666`), `tmpfs` on `/dev/shm` (`mode=1777`), and symlinks `/dev/ptmx -> /dev/pts/ptmx` if missing.
- Over: Leaving only devtmpfs on `/dev`.
- Because: Real software (foot terminal) fails with `failed to open PTY: No such file or directory` without `/dev/pts`; `/dev/shm` is expected by many POSIX shm users.
- Revisit if: A kernel/devtmpfs setup already provides these and mounting fails (mount_early handles EBUSY as already mounted; errors are currently fatal for other errno).

## D-016: Graphical VM validation strategy (niri on virgl + sway on pixman)
- Date: 2026-12-25
- Chose: Void rootfs images install `sway swaybg foot seatd mesa mesa-dri kmod libdrm niri grim`. `ENABLE_WM=1 WM_COMPOSITOR=sway|niri` enables seatd, drm, and the compositor. `scripts/virsh-wm-test.sh` defaults to sway (2D virtio-gpu + pixman, `virsh screenshot` works, 19 assertions) and supports `COMPOSITOR=niri` (virtio-vga-gl + spice gl=on, niri renders via virgl; QEMU screendump cannot read GL scanout so `runix-niri-capture` uses in-guest `grim` and emits base64 through the captured hook log, 20 assertions). The VM boot-test script is gated by kernel cmdline `runix.boot_test=1`.
- Over: Hyprland (not packaged in Void); niri with software EGL (niri explicitly skips software EGL renderers); relying only on `virsh screenshot` for niri (impossible with virgl).
- Because: Demonstrates a real Wayland compositor + terminal + runixctl status inside a real Void rootfs, with automated visual evidence for both niri and sway.
- Revisit if: QEMU/libvirt gains readable virtio-gpu-gl screendump or Void packages Hyprland.

## D-017: Log lines are written with a single write(2)
- Date: 2026-12-25
- Chose: `log.rs` assembles each line into a String and calls `stderr().lock().write_all(...)` once.
- Over: `writeln!` with `format_args!` (multiple small writes).
- Because: Kernel printk output could interleave between fragments and split a line (e.g. `started sshd.service (pid[ 1.028] Console: switching ...\n 175, ...)`), breaking serial-log assertions and making the console harder to read.

## D-018: PID 1 never exits on fatal errors (parks forever)
- Date: 2026-12-25
- Chose: `main.rs::exit_or_park_in_pid1(mode, code)` logs the fatal error and parks forever when `mode == RunMode::Pid1`; subreaper mode returns the code normally. All early returns after mode detection use it.
- Over: Returning `ExitCode::from(1)` from PID 1 (which causes a kernel panic: "Attempted to kill init").
- Because: An init system must never die. `panic_guard.rs` handles Rust panics; this covers startup/mount/event-loop errors.
- Revisit if: We want a bounded emergency poweroff/reboot attempt before parking.

## D-019: Control socket connections are non-blocking epoll state machines; stop/restart are async
- Date: 2026-12-25
- Chose: `ControlConnections` (tokens from 10_000_000) with 5s `CONNECTION_TIMEOUT`, 4096-byte `MAX_REQUEST_LEN`, partial read/write handling, and EPOLLOUT on WouldBlock. `STOP`/`RESTART` return `stop requested`/`restart requested` and complete in the event loop; `restart_after_stop` triggers start after stop finalization.
- Over: Blocking `handle_connection` with 5s socket timeouts inside the single-threaded event loop.
- Because: A stalled local client must never pause reaping, restarts or logging.
- Revisit if: Control plane needs synchronous job completion.

## D-020: Hooks are asynchronous and timeouts are per-unit
- Date: 2026-12-25
- Chose: `ExecStartPre=` and `ExecStop=` are spawned through the same captured log pipe mechanism and tracked by `pre_pid` / `stop_exec_pid`; `TimeoutStartSec=` defaults to 90s, `TimeoutStopSec=` overrides `--stop-grace-ms` per unit. Provides `advance_stops` phases ExecStop -> Terminate{deadline} -> Kill{deadline}.
- Over: Blocking `run_hook` loops with a fixed 10s/grace timeout.
- Because: A slow hook must not freeze supervision; real units (nginx/sshd/chrony) rely on start/stop timeouts.
- Revisit if: Hooks need per-hook timeouts beyond TimeoutStartSec/TimeoutStopSec.

## D-021: Dependency-aware activation semantics
- Date: 2026-12-25
- Chose: `Supervisor::pending_starts` plus ordering predecessors from `UnitGraph`. A unit starts only when required units and After predecessors are not blocking: queued, `Starting`, or a `Type=oneshot` with running main process. A missing or failed `Requires=` unit fails the dependent (`cannot start <unit>: required unit <dep> failed`); an `After=`-only failed predecessor does not block. `advance_starts` runs each event-loop iteration.
- Over: Starting all units in topological order without waiting for readiness/completion.
- Because: Real dependencies (e.g. niri After/Requires seatd+drm, sshd/chronyd Type=notify) need predecessor activation to finish.

## D-022: Arch Linux cloud image is the primary full-system/systemd-unit test bed; Void stays for initramfs and second-distro coverage
- Date: 2026-12-25
- Chose: Use the official `Arch-Linux-x86_64-basic.qcow2` (glibc, btrfs root, full systemd unit catalog) for full-OS/desktop/systemd compatibility testing. Keep the Void ROOTFS image for Tier 2 initramfs boots, minimal rootfs tests and cross-distro coverage.
- Over: Using Void alone for full-system testing, which requires hand-writing a `.service` wrapper for every runit `/etc/sv/<svc>/run` script, and Hyprland is not packaged in Void.
- Because: Arch packages ship real `.service` units, and Arch `extra` has `hyprland` 0.57.2, `niri` 26.04 and `sway` 1.12. The Arch image boots with `init=/sbin/runix` and ran Arch's own `sshdgenkeys.service` + `sshd.service` with ordering, `READY=1`, cgroup placement, control socket and clean poweroff (25/25 assertions, commit 57a6400).
- Revisit if: Arch systemd-unit assumptions become too coupled to systemd internals; Void remains the fallback minimal rootfs.

## D-023: Native unit namespace `/etc/runix/system` first, systemd directories read-only fallback, no sync daemon
- Date: 2026-12-25
- Chose: `DEFAULT_UNIT_DIRS` = `/etc/runix/system`, `/run/runix/system`, `/usr/lib/runix/system`, then `/etc/systemd/system`, `/run/systemd/system`, `/usr/lib/systemd/system` (highest priority first). Enablement stays explicit via `/etc/runix/enabled/` symlinks. Added `runixctl cat <unit>` (shows resolved base + drop-ins with source path header) and `runixctl override <unit>` (copies the resolved unit file into the first/native unit dir so admins can edit a local copy). Symlinks to `/dev/null` in a higher-priority dir mask the unit. No background sync agent/daemon.
- Over: A helper daemon syncing `/etc/systemd/system` into `/etc/runix`, only mirroring systemd directory names (no runix identity), or auto-copying all package units into a single directory.
- Because: Package managers install units naturally (`/usr/lib/systemd/system`), admins override in `/etc/runix/system` (native) or `/etc/systemd/system` (compat), runix keeps an unmistakable footprint, and there is no duplicated state or race with package management. The systemd unit file is only a front-end input format: the init/supervisor/event loop/cgroup/log/notify/control implementation is runix's own, so this is not a wrapper around systemd.
- Revisit if: `.wants` directory compatibility or a package-manager hook is needed.

## D-024: Arch desktop Phase 1 architecture (Wayland + seatd, unprivileged user, no logind/dbus in runix PID 1)
- Date: 2026-12-25
- Chose: Build Arch desktop images from the official cloud image rootfs (extracted with guestfish) in a user-namespace chroot. Packages: niri (26.04), sway (1.12), swaybg, foot, foot-terminfo, ttf-dejavu, mesa (26.3.3), seatd (0.9.3), grim. Unprivileged user `arch` (uid 1000) in groups `wheel,video,input,render,seat`. Units in `/etc/runix/system/`: `user-runtime-dir.service` creates `/run/user/1000` owned 1000:1000 mode 0700; `dbus-broker.service` runs `dbus-broker-launch --scope system --audit` via `systemd-socket-activate -l /run/dbus/system_bus_socket` under `umask 000`; `seatd.service` runs `seatd -g wheel`; `drm.service` modprobes `virtio_gpu`; `drm-perms.service` chmods `/dev/dri/*` and `/dev/input/event*` 0666 (no udev yet); `control-socket-perms.service` sets `/run/runix/control.sock` to root:wheel 0660 so the arch user can use `runixctl`; `sway.service`/`niri.service` run as User=arch Group=arch with XDG_RUNTIME_DIR=/run/user/1000 and LIBSEAT_BACKEND=seatd/SEATD_SOCK=/run/seatd.sock.
- Over: Putting logind/D-Bus session management in runix PID 1; running the compositor as root.
- Because: Keeps PID 1 strictly Unix-philosophy and minimal; seatd grants the seat to an unprivileged compositor; creates the runtime dir that logind normally provides; dbus-broker system bus can run supervised without systemd.
- Verification: `COMPOSITOR=sway ./scripts/virsh-arch-wm-test.sh` -> 28/28 PASS, screenshot `target/runix-arch-wm.png` via `virsh screenshot` + OCR finding RUNIX_WM_OK; `COMPOSITOR=niri ./scripts/virsh-arch-wm-test.sh` -> 28/28 PASS, screenshot `target/runix-arch-niri.png` decoded from in-guest `grim` because QEMU screendump cannot read virgl scanouts.
- Revisit if: udev/logind/elogind integration is added for XFCE (Phase 2).

## D-025: XFCE/X11 Phase 2 uses Artix elogind, systemd-journald for dbus-broker, and runixctl power actions
- Date: 2026-12-25
- Chose: Install Artix `elogind-257.16` + `libelogind-257.16` (glibc, binary compatible) and extract them into the Arch rootfs; rewrite PAM `pam_systemd.so` -> `pam_elogind.so` and drop `pam_systemd_home.so`; supervise `journald.service` (systemd-journald), `dbus-broker.service` (Type=notify wrapper around `systemd-socket-activate` + `dbus-broker-launch`, chmod socket 0666 then `systemd-notify --ready`), `elogind.service` (Type=notify), `polkit.service` (Type=simple, User=polkitd, Group=polkitd), `xorg.service` (root Xorg :0 -ac -keeptty vt1, 2D virtio-gpu modesetting + `LIBGL_ALWAYS_SOFTWARE=1`), `xfce.service` (User=arch Group=arch, `dbus-run-session -- startxfce4`). Added `Request::PowerOff`/`Request::Reboot` (wire `POWEROFF`/`REBOOT`), `runixctl poweroff|reboot`, `Supervisor::requested_action` consumed by the event loop, and shutdown logs `control requested shutdown (PowerOff|Reboot)`.
- Over: Starting polkit as root (exits 1; Arch unit runs User=polkitd), `Type=notify` for polkitd (READY not observed; Type=simple keeps it running), running D-Bus socket with 0644 (clients get EACCES), starting dbus-broker-launch without journald (fatal `launcher_open_journal` error), or running Xorg as root without `-keeptty/-logfile`.
- Because: Keeps D-Bus/logind out of runix PID 1 while providing `org.freedesktop.login1` via elogind on the system bus and a working unprivileged XFCE desktop; `runixctl poweroff/reboot` gives the desktop a clean runix-managed shutdown path.
- Verification: `COMPOSITOR=xfce ./scripts/virsh-arch-wm-test.sh` -> 29/29 PASS twice; screenshot `target/runix-arch-xfce.png` shows XFCE desktop + panel + foot with RUNIX_WM_OK and runixctl status (journald, dbus-broker, elogind, polkit, sshd, xorg, xfce running). Rust suite: 152 tests.
- Remaining: actual PAM login session (getty/login + pam_elogind) not yet tested; Xorg still runs as root while XFCE runs as arch; pm-is-supported warning (pm-utils gone); see issues.

## D-026: Interactive Arch VM uses custom getty, dhcpcd and test-only passwords; no .socket implementation yet
- Date: 2026-12-25
- Chose: Add `scripts/arch/getty-tty1.service` running `agetty --noreset --noclear tty1 linux` directly (Arch's `getty@.service` relies on systemd `StandardInput=tty`/`TTYPath`, unsupported in runix), a `network.service` running `dhcpcd -B -4 -q eth0` after loading `virtio_net` (modules `virtio_net`, `net_failover`, `failover` copied from host), and test passwords `root:runix` / `arch:runix` (override with `TEST_PASSWORD`). Add `scripts/virsh-arch-interactive-test.sh` which verifies `/run/user/1000` mode 0700, DHCP `10.0.2.15`, `pacman -Sy`, installing `sl`, and `runixctl poweroff` in the VM. `dbus-broker` wrapper clears `NOTIFY_SOCKET` for `systemd-socket-activate` and sends `READY=1` only after chmod 0666.
- Over: Implementing systemd `.socket` units in runix now; relying on `systemd-socket-activate`'s early READY signal (caused a polkit restart race); using Arch's `getty@.service` without `StandardInput=tty`/`TTYPath`.
- Because: The user wants to log in to the Arch VM in virt-manager, install packages and test interactively; runix stays minimal (no D-Bus/logind, no async runtime, static musl ~717K) while the guest runs normal distro services.
- Verification: `./scripts/virsh-arch-interactive-test.sh` -> 31/31 PASS; login prompt screenshot `target/runix-arch-login.png`; live domain `runix-arch-live` running.
- Revisit if: `.socket` support is implemented in runix (replace wrapper), or udev replaces the chmod workaround.

## D-027: Defer `.socket` unit activation; niri + DMS uses a session D-Bus instead
- Date: 2026-12-25
- Chose: Do not implement systemd `.socket` activation in runix now. Keep the guest-only workarounds (`systemd-socket-activate` + `systemd-journald` for `dbus-broker`, or optionally `dbus-daemon --system --nofork --nopidfile` to avoid systemd helpers). Focus next on a niri + DankMaterialShell (DMS) user session on Arch: launch niri under `dbus-run-session` and start PipeWire/WirePlumber, xdg-desktop-portal backends, a polkit agent and DMS from niri `spawn-at-startup` or a session script. If `.socket` is added later, scope it to a minimal subset (`ListenStream=`, `ListenDatagram=`, `Accept=no`, `Service=`, `SocketMode=`) with parser, fd passing (`LISTEN_FDS`/`LISTEN_PID`), supervisor lifecycle and host+VM tests.
- Over: Implementing full systemd `.socket` unit support now (new unit type and directives, fd protocol, accept loops, service/socket lifecycle, shutdown ordering).
- Because: Socket activation predates systemd (inetd/launchd) and would be a compatibility input format, not a systemd dependency; but niri + DMS needs a session D-Bus and user daemons, not PID 1 socket units. Keep runix PID 1 minimal: static musl (~717K), single-threaded epoll loop, no D-Bus/logind/async runtime.
- Revisit if: we need to run package-provided `*.socket` units (e.g. `dbus.socket`, `systemd-udevd` sockets) without wrappers, or want to remove `systemd-socket-activate`/`systemd-journald` from the guest.

## D-028: Arch guests remain glibc; runix's static musl build is independent of the rootfs libc
- Date: 2026-12-25
- Chose: Keep the Void/Arch guest rootfs glibc so all distro packages (Mesa, niri, XFCE, pacman, etc.) run normally; keep `runix` and `runixctl` as static `x86_64-unknown-linux-musl` binaries (`scripts/build-musl.sh`).
- Over: Trying to run a musl userspace or linking runix dynamically against the guest libc.
- Because: PID 1 must work in any rootfs/initramfs without a dynamic loader; glibc guest userspace gives full app compatibility. Caveat: static musl `getpwnam`/`getgrnam` only reads local files, not glibc NSS modules (SSSD/LDAP).
- Revisit if: a system requires non-local user databases for `User=` resolution.

## D-029: Dev-ready Arch image boots Arch's own kernel/initramfs and supervises udev, modules-load, sysctl and Docker
- Date: 2026-12-25
- Chose: Use the Arch image's own `/boot/vmlinuz-linux` + `/boot/initramfs-linux.img` (kernel 7.3.8-arch1-1 with matching modules) for the interactive/dev test; add supervised `modules-load.service` (`systemd-modules-load`), `udev.service` (`systemd-udevd`), `udev-trigger.service` (`udevadm trigger --action=add; udevadm settle`), `sysctl.service` (`sysctl --system`), `containerd.service` and `docker.service` (`dockerd --host=unix:///var/run/docker.sock --containerd=/run/containerd/containerd.sock`). Add `/etc/modules-load.d/runix-dev.conf` (overlay, br_netfilter, nf_tables, veth, bridge, ip_tables, iptable_nat, nf_conntrack) and `/etc/sysctl.d/99-runix-dev.conf` (ip_forward, bridge-nf-call, inotify limits). In `crates/runix/src/cgroups.rs`, PID 1 now enables all controllers in `/sys/fs/cgroup/cgroup.subtree_control` and `/sys/fs/cgroup/runix/cgroup.subtree_control` at startup.
- Over: Pulling udev/sysctl/Docker logic into runix core; using only the host kernel's mismatched modules; implementing `.socket` activation for Docker (not needed: run dockerd directly instead of `-H fd://`).
- Because: Real dev workloads (Docker/K8s, GPU drivers, hardware hotplug) need matching kernel modules, device management, sysctl values and cgroup controllers. Keeping them as ordinary supervised services preserves the Unix philosophy and leaves PID 1 small.
- Verification: `./scripts/virsh-arch-interactive-test.sh` -> **43/43 PASS**: udev ok, sysctl ip_forward=1 ok, root subtree_control includes cpu/memory/pids, eth0 DHCP, resolv.conf/DNS ok, pacman -Sy ok, install `sl` ok, Docker daemon ok, `docker run --rm hello-world` prints "Hello from Docker!", runixctl poweroff -> clean PowerOff. Rust suite 153 tests pass; clippy -D warnings clean.
- Caveat documented: static musl runix resolves User=/Group= via local /etc/passwd and /etc/group only (no glibc NSS modules like SSSD/LDAP); guest rootfs stays glibc so all applications run normally.
- Revisit if: `.socket` units are needed for systemd packages; then add minimal socket activation rather than embedding systemd.

## D-030: Local offline CI script; DMS/Dux installer requires no change to runix
- Date: 2026-12-25
- Chose: Add `scripts/ci.sh` running `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `./scripts/build-musl.sh`, and (with `--vm`) the Tier 2/Tier 3/interactive VM tests. Keep `.github/workflows/ci.yml` for when GitHub Actions is usable; `ship` is a release pipeline (build/package/sign/publish), not a test CI.
- Chose: Document DMS/Dux installation inside the Arch VM as the normal user flow: log in as `arch` on tty1 (password `runix`, passwordless sudo), run `curl -fsSL https://install.duxlabs.dev | sh` (script refuses root; downloads and sha256-verifies `duxinstall-amd64.gz` from `duxlabs-dev/dux-shell` releases); `extra/dux-shell 2.2.1` also exists in Arch official repos. Since runix has no `systemd --user`, skip `systemctl --user` and use `dbus-run-session -- niri` plus `spawn-at-startup "dms" "run"` in `~/.config/niri/config.kdl`.
- Over: Requiring GitHub Actions for CI, or adding systemd user-linking to runix.
- Because: User cannot run GitHub CI due to billing, and DMS needs a user session bus, not PID 1 changes.
- Revisit if: `.socket` units are implemented or a local CI runner is needed for VM tests.

## D-031: Man pages and shell completions are shipped and validated in local CI
- Date: 2026-12-25
- Chose: Add roff man pages `man/runix.8`, `man/runixctl.1`, `man/runix.service.5`, and completions for bash, zsh, fish and nushell under `completions/`. Add `scripts/install-docs.sh <destdir>` to install them into standard paths, and call it from both `scripts/build-rootfs.sh` (Void) and `scripts/build-arch-desktop.sh` (Arch). Extend `scripts/ci.sh` to validate man pages with `groff -man -Tutf8 -ww` and syntax-check bash/fish (and zsh if installed) completions.
- Over: Shipping undocumented CLI flags, or relying only on `--help` text.
- Because: Users and packagers need man pages, and interactive shells benefit from completions (including unit-name completion via `runixctl status`). Keeping completion generation static avoids adding shell-specific crates to runix.
- Verification: groff exit 0 with zero stderr for all three man pages; `bash -n` and fish source/complete checks pass; `./scripts/ci.sh` prints `== LOCAL CI PASSED` with 153 Rust tests passing.
- Caveat: zsh and nushell are not installed in this dev environment, so their completion files were not executed here (I-058); `scripts/ci.sh` syntax-checks zsh when available.

## D-032: Arch installer script keeps stock /sbin/init and adds separate runix bootloader entries; verified via UEFI systemd-boot disk boot
- Date: 2026-12-25
- Chose: `scripts/install-runix-on-arch.sh [TARGET_ROOT]` (default `/`) installs/updates static `runix` (`/sbin/runix`) and `runixctl` (`/usr/bin/runixctl`), man pages/completions via `scripts/install-docs.sh`, native units in `<target>/etc/runix/system/`, and enabled symlinks in `<target>/etc/runix/enabled/` for: user-runtime-dir, journald, dbus-broker, modules-load, sysctl, udev, udev-trigger, seatd, elogind, polkit, control-socket-perms, getty-tty1, networking (`network.service` dhcpcd by default; optional `iwd.service`/`NetworkManager.service` via `RUNIX_NETWORK`), real Arch sshd/sshdgenkeys when present, containerd/docker when installed, niri when installed. It never modifies `/sbin/init`; it writes `systemd-boot` entry `<ESP>/loader/entries/runix-arch.conf` and GRUB script `<target>/etc/grub.d/41_runix` plus prints a GRUB snippet for the GRUB owning the boot menu (Fedora), all with `init=/sbin/runix`.
- Over: Replacing `/sbin/init` with runix (breaks stock Arch fallback) or shipping only qcow2 images without a real installer.
- Because: User has Fedora GRUB as main bootloader and a btrfs Void partition (`nvme0n1p4`) they can shrink to create an Arch partition; archinstall + this installer is the safest path to bare-metal validation. GRUB is independent of the init system and can select stock systemd vs runix via separate entries.
- Verification: `scripts/virsh-arch-bootloader-test.sh` installs via the script into a fresh Arch rootfs, builds a GPT disk with a vfat ESP (systemd-boot) + ext4 root, boots with OVMF UEFI (no direct kernel boot): 43 in-guest assertions PASS (incl. Docker hello-world, pacman, DHCP/DNS, udev, sysctl, cgroup controllers, getty, runixctl poweroff) and a second normal-entry boot reaches `runix-arch login:` (screenshot `target/runix-arch-bootloader-login.png`). `/sbin/init` remains `../lib/systemd/systemd`.
- Revisit if: GRUB path needs verification on real host (only systemd-boot boot-tested).

## D-033: Direct partition-write script for Arch desktop image (no Arch ISO/USB needed); systemd-boot + stock/runix entries
- Date: 2026-12-25
- Chose: Add `scripts/write-arch-image-to-partitions.sh <root-part> <esp-part> [--yes]` which writes `target/arch/runix-desktop-interactive.qcow2` raw to an existing empty root partition with `dd conv=fsync,notrunc`, runs `e2fsck -f -y` + `resize2fs`, formats the ESP FAT32, installs systemd-boot (`EFI/BOOT/BOOTX64.EFI`), Arch kernel/initramfs, and two entries (`runix-arch.conf` with `init=/sbin/runix`, `arch-stock.conf` without), registers an efibootmgr entry when running on real block devices, and prints a Fedora GRUB snippet.
- Over: Requiring the user to reflash their USB with the Arch ISO and run archinstall just to test Arch + runix; also over leaving only a qcow2 image with manual bootloader setup.
- Because: User already created `/dev/nvme0n1p5` (vfat ARCHESP) and `/dev/nvme0n1p6` (ext4 ARCHROOT); the prebuilt rootfs already contains Arch kernel/initramfs, runix, Docker, niri/sway/XFCE, elogind, getty/login and the dev units. This produces a dual-boot ESP (stock systemd or runix) in one command.
- Verification: Script tested against temporary regular files (6 GiB root, 300 MiB ESP): exit 0, ESP contains systemd-boot + loaders + both entries, ext4 grown 1310720 -> 1572864 4K blocks. Real block-device write not performed in this session.
- Revisit if: User prefers a fresh archinstall base (then Arch ISO is required).

## D-034: GitHub Actions workflow removed; local scripts/ci.sh is the CI
- Date: 2026-12-25
- Chose: Delete `.github/workflows/ci.yml`; run the CI checks with `scripts/ci.sh` (fmt check, clippy `-D warnings`, cargo test, static musl build, man/completion checks; `--vm` for Tier 2/Void Tier 3/Arch interactive VM tests).
- Over: Keeping `.github/workflows/ci.yml` active.
- Because: GitHub Actions fails on the user's account due to GitHub billing issues; the workflow was causing failing checks despite the code being green.
- Revisit if: GitHub Actions becomes available; the same commands can be restored from `scripts/ci.sh`.

## D-035: Timer tick logging is opt-in (RUNIX_LOG_TICKS=1); generated boot entries use timeout 2 and quiet loglevel=3
- Date: 2026-12-25
- Chose: In `crates/runix/src/event_loop.rs`, only log `timer tick N` when `RUNIX_LOG_TICKS` is set. Keep normal info/warn/error logs always on. Set generated systemd-boot timeout to 2s (was 4s) and add `quiet loglevel=3` to generated entry options in `scripts/write-arch-image-to-partitions.sh` and `scripts/install-runix-on-arch.sh`; documented `RUNIX_LOG_TICKS` in `man/runix.8`.
- Over: Logging every tick unconditionally (spams the real console every second and overwrites the getty prompt) or silencing runix entirely.
- Because: The periodic tick line made the interactive Arch VM unusable on tty1; normal startup/warning logs remain visible. `quiet loglevel=3` suppresses only kernel printk; runix writes directly to /dev/console and still prints its own logs.
- Verification: `scripts/ci.sh` passes (153 Rust tests); Tier 2 VM still 21/21 with `RUNIX_LOG_TICKS=1`; rebuilt interactive image + UEFI systemd-boot disk test passed; normal boot serial log has 0 `timer tick` lines and the timed boot reached getty in ~11s (`virsh create` -> first runix line 10.85s, event loop 10.91s, getty 11.02s), dominated by OVMF/systemd-boot/Arch initramfs.

## D-036: Keep systemd-boot menu at 4s and hide kernel printk fully with quiet loglevel=0 (supersedes timeout 2 / loglevel 3 in D-035)
- Date: 2026-12-25
- Chose: Generated boot entries use `timeout 4` and `quiet loglevel=0`. Runix's own logs remain visible (single write to /dev/console); only periodic `timer tick` is gated by `RUNIX_LOG_TICKS=1`.
- Over: `timeout 2` and `quiet loglevel=3` from D-035.
- Because: User wants no kernel messages at all on console, and considers the 4-second boot menu acceptable; only post-menu boot time matters.
- Verification: Full UEFI disk boot with timeout 4s -> getty in 13.06s; post-menu direct boot (kernel + Arch initramfs + 18 services) -> getty in 4.39s, runix first line at 4.23s and event loop at 4.29s; 0 timer tick lines; UEFI systemd-boot bootloader test and local CI pass.

## D-037: write-arch-image-to-partitions.sh deduplicates efibootmgr entries
- Date: 2026-12-26
- Chose: Before `efibootmgr -c`, delete every existing UEFI boot entry whose label matches `* Arch Linux (runix)` (parse `efibootmgr` output with grep/cut/sed and run `efibootmgr -b <num> -B`), then create one entry.
- Over: Letting each run of the script append another `Arch Linux (runix)` entry (duplicates observed as Boot0001 and Boot0005 on the host).
- Because: `efibootmgr -c` is not idempotent; repeated installs produced duplicate NVRAM entries.
- Verification: Dedupe pipeline selects 0001 and 0005 from the current host efibootmgr output; `bash -n` and scripts/ci.sh pass. Existing duplicate can be removed manually with `sudo efibootmgr -b 0001 -B` (keeping Boot0005 in BootOrder).

## D-038: runix implements StandardInput/StandardOutput/StandardError/TTYPath; getty uses canonical tty setup and starts first (supersedes D-026's custom agetty workaround)
- Date: 2026-12-26
- Chose: Extend the `Unit` IR and parser (`crates/runix-core/src/units/mod.rs`, stable path; updated with this decision) with `StandardInput=null|tty|tty-force|tty-fail|inherit`, `StandardOutput=`/`StandardError=` `capture|journal|journal+console|kmsg|kmsg+console|null|tty|inherit`, and `TTYPath=` (default `/dev/console`). `crates/runix/src/children.rs` starts a child in a new session (`setsid`), opens `TTYPath` read/write, makes it the controlling terminal (`TIOCSCTTY`), and dup2's it onto the requested fds before dropping `User=`/`Group=` privileges. `scripts/arch/getty-tty1.service` now sets `StandardInput=tty`, `StandardOutput=tty`, `StandardError=tty`, `TTYPath=/dev/tty1`, has no `After=elogind.service` (only `Before=` edges for heavy daemons), and runs `sh -c 'echo runix-arch > /proc/sys/kernel/hostname; exec /usr/bin/agetty --noreset - linux'` (no `--noclear`, no ExecStartPre wait).
- Over: Systemd's `getty@.service` behavior being unsupported (old D-026 workaround `agetty --noreset --noclear tty1 linux` with stdin `/dev/null` and pipe stdout/stderr), and ordering getty behind elogind -> dbus-broker -> journald notifications.
- Because: On the user's real laptop `getty-tty1.service` printed `runix-arch login:` and then exited with code 0 in a loop while the user could not get a password prompt. Agetty expects a real tty (systemd passes `-` with `StandardInput=tty`/`TTYPath=/dev/%I`); runix was not providing one. Getty must not wait for any daemon to bring up the login prompt.
- Verification: `standard_stream_directives` and `getty_template_instantiates_and_maps_type_idle` parser tests; `standard_input_tty_connects_service_to_tty_and_reads_input` pty integration test (child sees `[ -t 0/1/2 ]`, reads `hello-tty` from master); interactive Arch VM test 43/43 PASS with `getty restarts: 0` and getty started as pid 165 before journald/containerd/docker; real `virsh send-key` login on tty1 reached `Password:` and `uid=0(root)` shell; UEFI systemd-boot bootloader test PASS.

## D-039: Console log level (`RUNIX_LOG_LEVEL` / `runix.log_level=`) and quiet Docker/containerd units; Arch boot entries use runix.log_level=warn
- Date: 2026-12-26
- Chose: Add `crates/runix/src/log.rs` log levels `debug|info|warn|error|quiet`, configured by `RUNIX_LOG_LEVEL` and overridden by kernel cmdline `runix.log_level=` (last wins, default `info`). At `warn` and above, runix lifecycle info lines and forwarded service output are suppressed; warnings/errors stay. Generated Arch boot entries in `scripts/write-arch-image-to-partitions.sh` and `scripts/install-runix-on-arch.sh` include `runix.log_level=warn`. `scripts/arch/docker.service` and `containerd.service` set `StandardOutput=null`, `StandardError=null`, and quiet daemon log levels (`--log-level=warn` / `--log-level warn`). Getty no longer passes `--noclear`, so it clears the VT before drawing the issue and prompt.
- Over: Leaving all lifecycle and service output on `/dev/console` at its default level, or relying only on `quiet loglevel=0` (which hides kernel printk, not runix/service output).
- Because: On hardware where `console=ttyS0` has no real UART, `/dev/console` is tty0 (the active VT). runix and Docker/containerd emitted hundreds of lines after getty started, scrolling/overwriting the login prompt; the user saw the Docker block instead of a usable login field. 18 warning lines still fit above the cleared prompt, while info/service noise is gone.
- Verification: `log_level_warn_suppresses_info_and_service_output` integration test; `scripts/ci.sh` passes with 157 Rust tests; boot with `runix.log_level=warn` writes 18 warning-only serial lines and VGA OCR is exactly `Arch Linux 7.3.8-arch1-1 (tty)` + `runix-arch login:`; interactive VM test has 0 `docker.service: time=` lines in serial; interactive and UEFI bootloader tests pass (they pass `runix.log_level=info` last on the cmdline so serial assertions still work).

## D-040: Generic dhcpcd manager networking for USB tethering, bash-completion in Arch image, and informational READY wait log
- Date: 2026-12-26
- Chose: Add `scripts/arch/runix-network.sh` (`modprobe usbnet rndis_host cdc_ether cdc_ncm cdc_mbim`; `exec /usr/bin/dhcpcd -B -4 -q -Z 'docker* veth* virbr* br-* dummy*'`) and a simple `scripts/arch/network.service` running it; both `scripts/build-arch-desktop.sh` and `scripts/install-runix-on-arch.sh` install them. Install `bash-completion` in the Arch image and hint in the installer when missing. Change `Supervisor::spawn_main_service`'s "waiting for READY=1 on NOTIFY_SOCKET" log from `warn` to `info`.
- Over: The QEMU-specific image unit (`modprobe virtio_net`, wait for `eth0`, `dhcpcd ... eth0`) and the installer's one-shot first-interface selection; also over logging a normal notify wait as a warning after getty has drawn its prompt.
- Because: On the user's laptop, USB tethering produced a different interface (and could appear after boot); `ip -4 addr` showed only `lo` and `docker0`. The root shell also had no completions because the image lacked the `bash-completion` loader (`/usr/share/bash-completion/bash_completion`) even though completion files were installed. The five "waiting for READY=1" warnings were appended to the getty prompt line on tty1, making the prompt look missing.
- Verification: `scripts/ci.sh` passes (157 tests); `virsh-arch-interactive-test.sh` 44/44 PASS including `INTERACTIVE_TEST: net: ... inet 10.0.2.15/24 ... eth0`, `INTERACTIVE_TEST: completions: complete -F _runixctl runixctl` + `complete -F _runix runix`, `bash completion ok`; UEFI systemd-boot bootloader test PASSED (39 PASS lines); warn-level boot serial has 12 parser warning lines only, VGA OCR is `Arch Linux 7.3.8-arch1-1 (tty)` + `runix-arch login:`. Arch modules for usbnet/rndis_host/cdc_ether/cdc_ncm/cdc_mbim are present under `/usr/lib/modules/7.3.8-arch1-1/kernel/drivers/net/usb/`.

## D-041: On-demand unit loading and per-unit `runixctl status UNIT` (protocol `STATUS <unit>`)
- Date: 2026-12-26
- Chose: Add `Request::StatusUnit(String)` to `crates/runix-core/src/protocol.rs` (stable path; updated with this decision) so the wire protocol accepts `STATUS <unit>` as well as `STATUS`. `Supervisor::ensure_unit_loaded` loads an installed-but-unloaded unit through `UnitLoader` when `start`, `stop`, `restart`, `status <unit>` or `enable` names it, recursively loading existing `Requires=`/`Wants=` dependencies and rebuilding the ordering graph/predecessors. `runixctl status [UNIT]` prints detailed per-unit fields (unit, description, state, pid, type, exec, unit-file, enabled, user/group, working-directory, standard streams, tty-path, restart policy/restart-sec, consecutive-restarts, cgroup, requires/wants/after/before); plain `runixctl status` remains the overview.
- Over: Requiring a reboot to load units enabled after boot (or loading the entire `/usr/lib/systemd/system` catalogue at startup), and keeping `STATUS` as an overview-only command.
- Because: The user ran `runixctl enable keyd`, then `runixctl start keyd` failed because `keyd.service` was not in the startup-loaded set; `runixctl status keyd` was rejected with `STATUS takes no arguments`. The supervisor already had the loader and graph code needed to add a unit at runtime.
- Verification: `crates/runix-core` protocol tests updated; `enable_loads_unit_and_status_reports_per_unit_details` in `crates/runix/tests/control.rs` passes (enable loads unit, `START keyd` without suffix starts it, detailed `STATUS keyd`, `START ondemand` without enable); interactive Arch VM test creates `/etc/runix/system/console-probe.service` at runtime and asserts detailed status; `scripts/ci.sh` passes (158 tests).

## D-042: Restore /var/log/journal 2755 root:systemd-journal, install linux-firmware, and keep ARCHESP kernel/initramfs in sync via a pacman hook
- Date: 2026-12-26
- Chose: (1) In `scripts/build-arch-desktop.sh` and `scripts/virsh-arch-bootloader-test.sh`, restore `/var/log/journal` to mode 2755 and group `systemd-journal` (gid read from target `/etc/group`) before `mke2fs`; (2) add `linux-firmware` to the image's pacman package list; (3) add `scripts/arch/runix-sync-boot.sh` and `scripts/arch/runix-esp-sync.hook` installed to `/usr/local/bin/runix-sync-boot` and `/etc/pacman.d/hooks/95-runix-esp-sync.hook` by build and installer scripts, so post-transaction (after `90-mkinitcpio-install.hook`) `/boot/vmlinuz-*` and `/boot/initramfs-*.img` are copied to the vfat partition labelled `ARCHESP`.
- Over: Leaving the unprivileged tar extraction's 755/root:root journal directory (pacman warns on every systemd upgrade), shipping without firmware (mkinitcpio warns for `i915`/`xe`/`nouveau` and GPU firmware is unavailable), and leaving `/boot` on the root filesystem out of sync with the ESP used by systemd-boot.
- Because: The user's screenshots showed the systemd upgrade warning and mkinitcpio missing-firmware warnings; since systemd-boot reads `/vmlinuz-linux` and `/initramfs-linux.img` from the ESP while the image keeps `/boot` on the root partition, kernel/firmware updates would otherwise not take effect (and old modules disappear after a kernel upgrade).
- Verification: `scripts/ci.sh` passes (158 tests); interactive Arch VM test verifies `/var/log/journal` is `2755 root:systemd-journal`, and creates a 128 MB vfat loop image labelled `ARCHESP`, runs `RUNIX_ESP_DEV=<loop> /usr/local/bin/runix-sync-boot`, and compares copied `/vmlinuz-linux` and `/initramfs-linux.img` against `/boot` (47/47 PASS); UEFI systemd-boot bootloader test passes (42 PASS lines). Firmware files for i915, xe and nvidia/nouveau paths are present under the image's `/usr/lib/firmware`.

## D-043: Extract the Arch cloud image under fakeroot to preserve setuid/setgid modes; load uinput at boot
- Date: 2026-12-26
- Chose: Change `scripts/build-arch-desktop.sh` extraction to `guestfish --ro -a "$ARCH_IMAGE" -i tar-out / - | fakeroot -- tar -xf - -C "$ROOTFS_DIR"` so setuid/setgid bits from the cloud image (sudo 4755, su, passwd, mount, unix_chkpwd 6755, wall/write 2755, dbus-daemon-launch-helper, ssh-keysign, ...) are preserved. Add `uinput` to `scripts/arch/modules-dev.conf` and write `/etc/modules-load.d/runix-uinput.conf` in `scripts/install-runix-on-arch.sh` so `/dev/uinput` exists for keyd.
- Over: Extracting with plain non-root `tar` (strips setuid/setgid), then patching only `/var/log/journal` (left `sudo` broken with "must be owned by uid 0 and have the setuid bit set"). Over requiring keyd users to manually create a modules-load entry.
- Because: The user hit `sudo mkinitcpio -P` failing on the real laptop, and `keyd.service` failing to start; running the Arch keyd binary without `/dev/uinput` prints `open uinput: No such file or directory` and exits 255.
- Verification: Rebuilt `target/arch/runix-desktop-interactive.qcow2`; guestfish `statns /usr/bin/sudo` is mode 4755 uid 0 gid 0 and `/var/log/journal` is 2755 gid 981; `scripts/virsh-arch-interactive-test.sh` passes 49/49 PASS including `sudo mode: 4755 root`, `sudo ok` (`su -s /bin/sh arch -c 'sudo -n true'`) and `/dev/uinput ok`; `scripts/virsh-arch-bootloader-test.sh` passes 44 PASS lines; `scripts/ci.sh` passes 158 Rust tests.

## D-044: Supervised children get umask 0022; user-runtime-dir ensures /run/user is 0755
- Date: 2026-12-26
- Chose: Call `libc::umask(0o022)` in `ChildTable::spawn`'s `pre_exec` before exec, and change `scripts/arch/user-runtime-dir.service` (plus the installer-generated copy) to `mkdir -p /run/user/1000 && chmod 0755 /run/user && chown 1000:1000 /run/user/1000 && chmod 0700 /run/user/1000`.
- Over: Letting services inherit PID 1's umask (0000), which made `mkdir -p /run/user/1000` create `/run/user` as 0777.
- Because: elogind refuses a 0777 `/run/user` (`Directory "/run/user" already exists, but has mode 0777 that is too permissive (0755 was requested), refusing`), so `pam_elogind(login:session)` failed with `File exists`, no session was created, `XDG_RUNTIME_DIR` stayed unset, and niri could not start. Xorg/XFCE errors in the user's screenshot were from an XFCE/startx attempt without a session bus, not niri.
- Verification: `services_run_with_default_umask_0022` host test (runix launched with umask 0077, supervised unit prints 0022); serial getty login on the rebuilt image shows `XDG_RUNTIME_DIR=[/run/user/1000]`, `/run/user` 0755, `1 sessions listed`; auto-login tty1 niri run logs `starting version 26.04`, `using as the render node: "/dev/dri/renderD128"`, `listening on Wayland socket: wayland-1` and stays running. Interactive VM test 49/49 PASS; bootloader test PASSED (44 PASS lines).

## D-045: ESP boot sync prefers mtools `mcopy` (added to the image); service failures log exit reason and recent output
- Date: 2026-12-26
- Chose: `scripts/arch/runix-sync-boot.sh` checks for an existing mountpoint, then prefers `mcopy -o -i <esp_dev> <file> ::/<name>` (mtools added to `scripts/build-arch-desktop.sh` packages) and falls back to `mount -t vfat` only if mtools is absent. `LogRegistry` retains the last 20 lines per unit (`RECENT_LINES_PER_UNIT`, `RECENT_LINE_LIMIT=512`) and `Supervisor::on_child_exit` drains log pipes and logs the main process exit reason plus `last output:` lines at error level when a service fails (visible at `runix.log_level=warn`).
- Over: Relying only on `mount -t vfat` (failed with `unknown filesystem type 'vfat'` after the running kernel's modules were upgraded away), and logging only `runix: error: <unit>: failed` without the exit status or stderr.
- Because: The user hit the vfat mount failure during a kernel upgrade and could not see why keyd failed at the default warn level.
- Verification: `./scripts/ci.sh` passes 160 Rust tests (new `recent_lines_are_bounded_and_truncated`, updated failure assertions); interactive VM test 49/49 PASS including `INTERACTIVE_TEST: boot sync ok` through mtools; bootloader test PASSED (44 PASS lines).

## D-046: Patch script must chown before chmod; status overview/detail redesign with failure cause
- Date: 2026-12-26
- Chose: In `scripts/patch-runix-on-existing-arch.sh::set_mode`, run `chown` before `chmod` (root `chown(2)` clears setuid/setgid bits). Redesign `runixctl status` to print an aligned `UNIT STATE PID DESCRIPTION` table, a `Summary: N units (...)` state-count line and `Failed: <unit>: <exit description>` lines. Redesign `runixctl status UNIT` to print a sectioned report including `Last exit:` and `Recent output:` lines from `LogRegistry`'s bounded per-unit ring. Store `last_exit` on `Service`; retain recent output after failure instead of clearing it.
- Over: The old one-line `<unit> state=<state> pid=<pid>` overview and `unit:/description:/...` flat detail format, which hid the exit cause after a failure (keyd showed only `failed`).
- Because: The user reported that the suid error persisted after running the in-place patcher (chown had cleared the restored bit) and that `runixctl status keyd` did not explain why keyd failed.
- Verification: Userns `chown` ordering test leaves `sudo`/`su` 4755, `unix_chkpwd` 6755, `wall` 2755; control test `failed_unit_overview_and_status_show_exit_and_output` passes; `scripts/ci.sh` passes 161 Rust tests; interactive VM test 49/49 PASS (new status labels); UEFI bootloader test 44 PASS lines.

## D-047: Polished per-unit status rendering (glyphs, colors on TTY only) with cgroup metrics and sectioned output
- Date: 2026-12-26
- Chose: Server renders plain structured `STATUS <unit>` lines: header `<glyph> <unit> — <Description>` (`●` running/starting, `◐` stopping, `○` stopped, `✗` failed); line 2 compact state with PID/uptime or exit code/ago (from `Service.last_exit` + `last_exit_at`); line 3 `Unit: <path> (<enabled|disabled>)`; sections `Process` (type/user/exec/streams/restart/last exit/cgroup/live memory/process count), `Dependencies` (all four keys returned), `Recent Output` (last 10 lines prefixed `    │ `). `runixctl` applies ANSI colors only when stdout is a terminal (`std::io::IsTerminal`), strips ANSI otherwise, and hides empty dependency keys/section unless `--all` is passed. Cgroup metrics read `memory.current` and `cgroup.procs` from `service.cgroup_dir` (fallback `/sys/fs/cgroup/runix/<unit>`).
- Over: The previous flat field list (`unit:`, `state:`, `enabled:` etc.) with no glyphs/colors, no uptime/ago, no cgroup RAM/process metrics, and no `--all` dependency filtering.
- Because: The user liked the sectioned direction and asked for crisp/modern visual styling with semantic glyphs, compact metadata, live process metrics, clean sections, and wanted failure causes visible in per-unit status.
- Verification: `cargo test`/`scripts/ci.sh` passes 166 Rust tests, including new runixctl rendering/ANSI/glyph/`--all` tests, server continuation tests, and `recent_output_is_limited_to_last_ten_lines`; interactive VM test 49/49 PASS with live VM checks of the new labels, hidden empty Dependencies, `--all`, and `Processes: 1 active`; UEFI bootloader test PASSED (44 PASS lines); TTY output manually verified contains `\x1b[92m●\x1b[0m` and dim `│` border, while non-TTY output is plain.

## D-048: Added complete CLI reference docs/CLI.md (root CLI.md symlink) and documented runix env/cmdline in --help
- Date: 2026-12-26
- Chose: Create `docs/CLI.md` documenting every `runix`/`runixctl` subcommand, argument, option, default, exit status, env var, kernel cmdline option, status glyph/color/output format, cgroup metrics paths, and the control wire protocol; add a root `CLI.md` symlink to it. Expand `crates/runix-core/src/cli.rs` HELP with the enabled-dir/subreaper defaults, ENVIRONMENT and kernel command line sections (RUNIX_LOG_LEVEL, RUNIX_LOG_TICKS, runix.log_level=, runix.boot_test=1).
- Over: Leaving CLI details only in man pages and `--help`, with no single CLI.md that defines subcommands/arguments.
- Because: User asked to update all docs including CLI.md for sub arguments and argument definitions. There was no CLI.md in the repo before.
- Verification: `./scripts/ci.sh` passes 166 Rust tests; `runix --help` displays the new ENVIRONMENT section; man pages and completions pass groff/bash/fish checks.

## D-049: Use oo7 for the DMS Secret Service/keyring instead of gnome-keyring
- Date: 2026-12-26
- Chose: When implementing the DMS session helper (I-081), use `oo7` (Arch `extra/oo7 0.7.3-2`, provides `org.freedesktop.secrets`) for Secret Service instead of `gnome-keyring`.
- Over: `gnome-keyring` / `gnome-keyring-daemon`.
- Because: User explicitly asked to go with oo7 once the OS/session work is finalized. It is a smaller standalone Secret Service provider with no GNOME session dependency.
- Verification: pending implementation; `pacman -Si oo7` in the Arch rootfs confirms version 0.7.3-2 and `Provides: org.freedesktop.secrets`. I-081 updated.

## D-050: runix-niri-session helper starts session D-Bus services for niri + DMS
- Date: 2026-12-26
- Chose: Add `scripts/arch/runix-niri-session.sh` (installed as `/usr/local/bin/runix-niri-session` by build, installer and patch scripts). It sets/creates `XDG_RUNTIME_DIR`, exports niri session env, runs `dbus-run-session`, starts `pipewire`, `pipewire-pulse`, `wireplumber` (after the PipeWire socket), `/usr/lib/oo7-daemon` (Secret Service), `xdg-desktop-portal-gtk` + `xdg-desktop-portal` (after a `wayland-*` socket appears), optional `polkit-gnome-authentication-agent-1` with `RUNIX_NIRI_POLKIT=1`, then `exec niri -c <config>`. Add optional `scripts/arch/accounts-daemon.service`. Add packages `accountsservice oo7 pipewire pipewire-pulse wireplumber xdg-desktop-portal-gtk xdg-desktop-portal-gnome` to the Arch image build, and include the helper in the installer/patcher.
- Over: Relying on `dbus-run-session -- niri` alone, which leaves pipewire/wireplumber, portals and Secret Service unstarted; and leaving the Niri WM test without coverage of those services.
- Because: User asked whether the p6 files covered the session helper list in the screenshot; they did not. This implements that list while keeping the user's `spawn-at-startup "dms" "run"` line in niri config (not duplicated by the helper).
- Verification: `COMPOSITOR=niri ./scripts/virsh-arch-wm-test.sh` PASSED after `WM_COMPOSITOR=niri ./scripts/build-arch-desktop.sh target/arch/runix-desktop-niri.qcow2`: serial log shows `NIRI_CAPTURE: wayland_display=wayland-1`, `process pipewire=yes`, `wireplumber=yes`, `oo7-daemon=yes`, `xdg-desktop-portal=yes`, `xdg-desktop-portal-gtk=yes`, `grim_rc=0`, `png_bytes=92719`. `scripts/ci.sh` passes.

## D-051: Add Arch entries to Fedora GRUB via /etc/grub.d/41_arch
- Date: 2026-12-26
- Chose: Add `scripts/add-arch-to-fedora-grub.sh` which writes `/etc/grub.d/41_arch` with two entries (`runix on Arch Linux` with `init=/sbin/runix` and `Arch Linux (systemd)` without it), both searching the ESP by filesystem UUID (`A552-FE5E` on `nvme0n1p5`) and loading `/vmlinuz-linux` + `/initramfs-linux.img` with `root=UUID=d33783dc-4566-4c6d-9ce7-90e5e47a75e7`, then runs `grub2-mkconfig -o /boot/grub2/grub.cfg`. Supports `--print` for a dry run.
- Over: Changing firmware boot order to boot the ARCHESP systemd-boot entry just to reach Arch.
- Because: The p5 ESP already has both entries for systemd-boot, but Fedora's GRUB menu did not include them; the user wants to pick Arch from the Fedora GRUB menu without altering boot order.
- Verification: `bash -n` and `scripts/add-arch-to-fedora-grub.sh --print` produce the expected entries with the actual p5/p6 UUIDs; script is added to `scripts/ci.sh` syntax checks. Actual write to `/etc/grub.d` requires the user's sudo password and has not been run from this agent session.

## D-052: Map Type=dbus to simple, order modules-load before module-dependent units, and start niri before session auxiliaries
- Date: 2026-12-26
- Chose: (1) Parse `Type=dbus` as `ServiceType::Simple` with warning `Type=dbus mapped to simple` (runix has no D-Bus in PID 1); updated `man/runix.service.5` and parser tests. (2) Extend `scripts/arch/modules-load.service` with `Before=udev.service sysctl.service keyd.service network.service seatd.service accounts-daemon.service docker.service containerd.service`. (3) Rewrite `scripts/arch/runix-niri-session.sh` so niri is exec'd immediately while PipeWire/PipeWire-Pulse/WirePlumber/oo7/portal run in a background subshell; after the Wayland socket appears, export `WAYLAND_DISPLAY`, call `dbus-update-activation-environment`, then start `xdg-desktop-portal-gtk` and `xdg-desktop-portal`.
- Over: Leaving `Type=dbus` as a parse error; letting keyd start before modules-load due alphabetical tie-breaking; blocking niri launch on PipeWire socket wait and starting portals without `WAYLAND_DISPLAY` (which caused repeated `xdg-desktop-portal-gtk: cannot open display` activation loops).
- Because: User reported keyd failing once despite `uinput` being listed, `runixctl enable power-profiles-daemon` failing on `Type=dbus`, and the runix niri session being >10s slower than launching niri directly.
- Verification: `scripts/ci.sh` passes 166 tests (including Type=dbus mapping); niri WM test with rebuilt image passes with `wayland_display=wayland-1`, pipewire/wireplumber/oo7-daemon/xdg-desktop-portal/gtk process checks all yes and no `cannot open display` errors; niri logs show starting version -> listening on Wayland socket in 0.284s (e.g. 08:08:51.116859Z -> 08:08:51.400913Z); interactive image rebuilt and interactive VM test passes 49/49.

## D-053: Replace dbus-broker-launch with classic dbus-daemon for system bus activation
- Date: 2026-12-26
- Chose: Change `scripts/arch/runix-dbus-broker.sh` to start `/usr/bin/dbus-daemon --system --nofork --nopidfile`, wait for `/run/dbus/system_bus_socket`, chmod 0666, send READY via systemd-notify, preserving the existing unit name `dbus-broker.service` and wrapper path. Restore `/usr/lib/dbus-daemon-launch-helper` to mode 4110 group `dbus` (and wall/write 2755 group `tty`, ssh-keysign 4711 root) in both image builders after the final `chown -R 0:0`.
- Over: `dbus-broker-launch --scope system --audit` behind `systemd-socket-activate`; its manual says it activates all services as systemd units through `org.freedesktop.systemd1`, which runix does not provide.
- Because: Without systemd, D-Bus activation failed: NetworkManager hung after "monitoring kernel firmware directory '/lib/firmware'" while activating hostname1, and accounts-daemon was never available (DMS doctor warning).
- Verification: KVM boot with dbus-daemon + NetworkManager enabled: `nmcli general status` connected/full, `nmcli device status` shows `eth0 ethernet connected "Wired connection 1"`, `ip -4 addr show eth0` has `10.0.2.15/24`; `NetworkManager`, `bluetoothd`, `wpa_supplicant`, `dbus-daemon` running; interactive VM test `INTERACTIVE_TEST: dbus activation ok` (activates org.freedesktop.Accounts without an accounts-daemon unit). `dbus-broker-launch` logs on the old setup showed activations failing/hanging.

## D-054: NetworkManager, Bluetooth and wpa_supplicant runix units; completions list installed units
- Date: 2026-12-26
- Chose: Add `scripts/arch/NetworkManager.service`, `scripts/arch/bluetooth.service`, `scripts/arch/wpa_supplicant.service`; install them via build/installer/patcher. Add `networkmanager`, `bluez`, `bluez-utils` to the image package list. Update bash/zsh/fish/nushell completions to merge loaded units (`runixctl status`) with installed `*.service` files from `/etc/runix/system`, `/run/runix/system`, `/usr/lib/runix/system`, `/etc/systemd/system`, `/run/systemd/system`, `/usr/lib/systemd/system`, filtering `@` templates.
- Over: Relying on the upstream Arch NetworkManager/bluetooth units directly (Type=dbus, StateDirectory=, systemd-specific directives) or only completing currently loaded units.
- Because: User installed NetworkManager and asked how to enable it and Bluetooth, and asked for service-listing completions; Arch now splits BlueZ into `bluez-libs` (installed), `bluez` (daemon) and `bluez-utils` (bluetoothctl).
- Verification: In KVM with NetworkManager enabled, `nmcli` connected eth0 via DHCP; `bluetoothd` and `wpa_supplicant` stayed running; `scripts/ci.sh` passes 166 tests; completion scripts pass bash/fish syntax checks; interactive VM test 50/50 PASS; bootloader VM test 45 PASS lines.


## D-055: Wheel polkit rule for NetworkManager, polkitd config dir group, and kitty memory explanation
- Date: 2026-12-26
- Chose: Install `/usr/share/polkit-1/rules.js`? (actual `/usr/share/polkit-1/rules.d/49-runix-wheel-network.rules`) allowing `org.freedesktop.NetworkManager.*` actions for `subject.isInGroup("wheel")`; restore `/etc/polkit-1/rules.d` to root:polkitd 0750 in image builders; install the rule from build/installer/patcher and copy it into p6 `/home/arch/runix`. Explain kitty 0.51 memory as its own process tree (`kitty` GUI + `kitten __atexit__` + `kitten __watch_conf__` + shell) and document `auto_reload_config -1` to drop the watcher.
- Over: Relying on NetworkManager's default active-session polkit authorization + an unreachable/no graphical agent under the current runix session; and misattributing kitty's Go helper processes to the OS.
- Because: DMS could list Wi-Fi networks but connecting failed with `Not authorized to control networking`; a VM tty1 session test showed polkit returned `auth_admin`/rejected `network-control` despite an active seat0 session and no agent, while the wheel rule makes `pkcheck` return `yes`. The System Monitor screenshot showed 132 MiB for `kitty (4)`, which is kitty's own kitten processes.
- Verification: VM tty1 polkit test: without rule `network-control` returned `auth_admin`, `nmcli networking off` failed "Not authorized"; with rule both `enable-disable-network` and `network-control` returned `polkit.result=yes` (exit 0). Rebuilt image contains `/usr/share/polkit-1/rules.d/49-runix-wheel-network.rules`; `scripts/ci.sh` passes 166 tests.

## D-056: Distro-agnostic .service compatibility batch, runixctl notify, systemd-free Arch shims, and minimal .socket activation
- Date: 2026-12-26
- Chose: (1) Extend `crates/runix-core/src/units/mod.rs` (stable) with `ConditionPathExists=` (supports `!` negation), `RuntimeDirectory=`/`StateDirectory=`/`CacheDirectory=`/`LogsDirectory=` (+ `*Mode=`), `UMask=`, and `[Socket]` (`ListenStream=`, `ListenDatagram=`, `Accept=no`, `Service=`, `SocketMode=`, `DirectoryMode=`, `Backlog=`, `FileDescriptorName=`); extend `UnitLoader::load_all` to also load concrete `*.socket` files. (2) In `crates/runix/src/supervisor.rs` and `load_units`, auto-load/auto-start `Wants=` `.service`/`.socket` dependencies (soft failure) and walk transitive `Requires=`/`Wants=` closure on `START` and `RESTART` (`I-008`, `I-034`). Evaluate `ConditionPathExists=` cleanly before spawn (skip as `Stopped`). Create unit directories with chown-before-chmod and export `RUNTIME_DIRECTORY`/`STATE_DIRECTORY`/`CACHE_DIRECTORY`/`LOGS_DIRECTORY`. Apply unit `UMask=` in `ChildTable::spawn`. (3) Add `crates/runix/src/sockets.rs` implementing minimal `.socket` activation (`FIRST_SOCKET_TOKEN = 20_000_000`), passing fds `3..3+N` with `FD_CLOEXEC` cleared and `LISTEN_FDS`/`LISTEN_PID`/`LISTEN_FDNAMES`; `ChildTable::spawn` uses `pre_exec` + `execve` with an in-place patched `LISTEN_PID=<pid>` slot when `listen_fds` is non-empty. (4) Add `runixctl notify` (client-side Unix datagram sender, filesystem + `@abstract` sockets via stdlib `SocketAddrExt::from_abstract_name`). (5) Clean up Arch guest shims: add portable POSIX `scripts/arch/runix-modules-load.sh`, switch `modules-load.service` to it, switch `runix-dbus-broker.sh` to `runixctl notify`, drop `After=journald.service` from `dbus-broker.service` and stop enabling `journald.service` in image/installer/VM test scripts, and switch `bluetooth.service` to native `StateDirectory=bluetooth` + `StateDirectoryMode=0700`.
- Over: Putting OS/kernel tasks (module loading, sysctl, udev) inside PID 1 (monolith risk and distro lock-in); relying on `/usr/bin/systemd-notify`, `systemd-modules-load`, or `systemd-journald` now that `dbus-daemon` is used; deferring `.socket` activation indefinitely.
- Because: Socket activation (fd passing) predates systemd (`inetd`/`launchd`/`s6`) and requires zero systemd binaries or `libsystemd`. Keeping PID 1 strictly focused on init, supervision, dependency DAG, and lifecycle lets unmodified `.service`/`.socket` units feel native while staying ~740K static musl and distro-agnostic.
- Verification: `runix-core` (80 tests), `real_units` (10), `runixctl` (10), `control` (9), `subreaper` (4), `runix` unit (38), and `supervisor` non-cgroup tests including `wants_dependency_is_auto_started_and_failure_is_soft`, `condition_path_exists_skips_service_cleanly`, `unit_directories_and_umask_are_applied`, and `socket_activation_passes_listen_fds_and_pid` pass. Note: in this sandbox `/sys/fs/cgroup` is read-only and `.git` is read-only, so the 4 cgroup-requiring supervisor tests and `git commit` must be run outside the sandbox.

## D-057: Persistent rotating log sink (/run/runix/runix.log) and ConditionPathExists trigger (|) + skip guard
- Date: 2026-12-26
- Chose: (1) In `crates/runix/src/log.rs`, add a persistent file sink defaulting to `/run/runix/runix.log` in PID 1 mode (opened right after `mounts::mount_early()`), disabled in subreaper mode unless `RUNIX_LOG_FILE` is set, overridable via `RUNIX_LOG_FILE` / `runix.log_file=` (`none`/`off`/empty disables). All lines at `info` and above (including captured service output) are appended regardless of console `runix.log_level=`, rotating to `<path>.1` at 4 MiB (`MAX_LOG_FILE_BYTES`); write errors are ignored. Documented in `man/runix.8`. (2) Fix two real-VM bugs in `ConditionPathExists=` caught by Arch's `sshdgenkeys.service`: add `PathCondition.trigger` for leading `|` (systemd OR-ed triggering conditions) and `Service.condition_skipped` so `Wants=` auto-queuing does not re-queue a skipped unit in an infinite loop. (3) Add in-VM assertions in `scripts/arch/interactive-boot-test.sh` (and matching checks in `virsh-arch-interactive-test.sh` / `virsh-arch-bootloader-test.sh`) for no `systemd-journald`, no `systemd-modules-load`, `/run/runix/runix.log`, `StateDirectory=`+`UMask=`, and live bidirectional `.socket` activation (`accept()` on fd 3 with `LISTEN_FDS=1`, exact `LISTEN_PID`, `LISTEN_FDNAMES`).
- Over: Leaving `runix.log_level=warn` dropping logs with no post-boot record; keeping `ConditionPathExists=` strictly AND-only without `|` support.
- Because: Real hardware defaults to `runix.log_level=warn` to keep `tty1` clean, so operators still need a bounded post-boot log file without running `systemd-journald`. Arch's upstream `sshdgenkeys.service` uses `ConditionPathExists=|!...`.
- Verification: `./scripts/ci.sh` PASSED (178 Rust tests incl. all cgroup tests, clippy `-D warnings`, fmt, static musl build, man/completions); `virsh-arch-interactive-test.sh` PASSED (54 PASS lines, `RUNIX_SOCK_OK|1|965|965|runix-socktest.socket`); `virsh-arch-bootloader-test.sh` PASSED (49 PASS lines + UEFI `systemd-boot` login screenshot). Tier 2 `virsh-test.sh` hit pre-existing `scripts/boot-test.sh` status-format mismatch logged as `I-090`.

## D-058: Close lifecycle/reliability gaps (I-001, I-007, I-090, RELOAD) and switch Arch initramfs to udev hook
- Date: 2026-12-26
- Chose: (1) Fix `I-090` in `scripts/boot-test.sh` (stable), `scripts/rootfs-boot-test.sh` (stable), and `scripts/virsh-test.sh` to match the redesigned `runixctl status` table format. (2) Fix `I-001` (`Type=forking`) in `crates/runix/src/supervisor.rs`: validate `PIDFile=` liveness via `kill(pid, 0)`, relabel via `ChildTable::relabel`, preserve `started_at` for uptime, treat missing/dead `PIDFile=` with an already-empty cgroup as a failed start, and detect vanished tracked PIDs in `check_cgroups`. (3) Fix `I-007` (`MAINPID=`): in `Supervisor::on_notify`, validate `new_pid > 0`, alive (`kill(pid, 0) == 0`), and cgroup membership when cgroups are active, then update `service.pid` and `rt.children.relabel(new_pid, name)`. (4) Add `Request::Reload(String)` (`RELOAD <unit>`) to `crates/runix-core/src/protocol.rs` (stable), `runixctl reload <UNIT>`, and async `ExecReload=` execution with `$MAINPID` expansion in `Supervisor`. (5) Delete dead `scripts/arch/journald.service` and switch `scripts/build-arch-desktop.sh` `mkinitcpio.conf` from `systemd`/`sd-vconsole` to `udev`/`keymap consolefont` (keeping `autodetect` so target initramfs stays ~35 MiB instead of 195 MiB).
- Over: Leaving `I-090` broken; leaving `MAINPID=` ignored; leaving `journald.service` lying around; dropping `autodetect` (which bloated the initramfs to 195 MiB).
- Because: Ensures Arch is reliable and free of removable systemd runtime/initramfs pieces before moving on to Void Linux validation.
- Verification: `./scripts/ci.sh` PASSED (180 Rust tests, clippy `-D warnings`, fmt, static musl build, man/completions); Tier 2 `virsh-test.sh` PASSED (21/21); Arch `virsh-arch-interactive-test.sh` PASSED (55 assertions incl. 35 MiB `udev` initramfs, `boot sync ok`, `socket activation ok`, `reload ok (MAINPID=...)`); Arch `virsh-arch-bootloader-test.sh` PASSED (50 assertions + UEFI `systemd-boot` login screenshot).

## D-059: Distro-agnostic Type=dbus ordering (I-092), quiet ignored-directive logging (I-093), vconsole cleanup (I-094), and PR #4 review fixes
- Date: 2026-12-27
- Chose: (1) Extend `ServiceSection` in `crates/runix-core/src/units/mod.rs` (stable) with `pub is_dbus: bool` (set when `Type=dbus`, reset on other `Type=` values). (2) In `crates/runix/src/supervisor.rs`, add `apply_implicit_dbus_ordering` (run in both `new_with_mode` and `add_loaded_unit`) that orders `Type=dbus` units `After=` the loaded system D-Bus bus unit (`dbus.service`, `dbus-broker.service`, or `dbus-daemon.service`) without adding self-edges or cycles against explicit `Before=`/`After=`. (3) Add `log_unit_warnings` in `crates/runix/src/supervisor.rs` to log `ignored directive` messages at `info` (still persisted in `/run/runix/runix.log`, quiet on `tty1` at `runix.log_level=warn`) while keeping semantic mapping warnings at `warn`. (4) PR #4 review fixes: respect `NO_COLOR` in `crates/runixctl/src/main.rs` via `should_use_color`, eliminate double `strip_ansi` for `StatusUnit`, and pass `exit: Option<ChildExit>` into `fail_start` so `ExecStartPre` failures preserve their real exit code/signal while spawn errors/timeouts pass `None` (preventing stale exit codes). (5) `I-094` Arch cleanup: mask `/etc/udev/rules.d/90-vconsole.rules` -> `/dev/null` in build/installer/patcher scripts and drop unused `consolefont` from `mkinitcpio.conf` in `scripts/build-arch-desktop.sh`. Leave `Brave-Origin`'s normal profile untouched (private window and Firefox work, confirming it is a browser-profile issue, not `runix`).
- Over: Patching `power-profiles-daemon.service` in `scripts/arch/` (which would adapt upstream units to `runix` instead of the opposite); silencing `ignored directive` entirely (losing auditability in `/run/runix/runix.log`); changing `protocol.rs` to replace `render_status_unit` formatting in PR #4 (deferred).
- Because: Real-hardware `p6` boot (`/home/arch/latest.log`) showed `power-profiles-daemon.service` racing `dbus-broker.service`, exiting 1, overwriting the `tty1` login prompt, and emitting 30+ `ignored directive` warnings on console; PR #4 review caught `NO_COLOR`, double ANSI-stripping, and `fail_start` wiping `ExecStartPre`'s exit code.
- Verification: `./scripts/ci.sh` PASSED (184 Rust tests incl. `respects_no_color_and_tty`, `type_dbus_orders_after_dbus_bus_unit`, `type_dbus_does_not_create_cycle_with_explicit_before`, `exec_start_pre_failure_preserves_exit_code`; clippy `-D warnings`; fmt; static musl builds; man/completions). `bash -n` passed on the 3 Arch scripts. Updated `target/arch/runix-desktop-interactive.qcow2` and ran `./scripts/virsh-arch-interactive-test.sh`: all 55 assertions PASSED; `ignored directive` lines logged at `info` (no `warning:` prefix) and zero `systemd-vconsole-setup.service` errors in `target/runix-arch-interactive-serial.log`.

## D-060: Let dbus-daemon activate polkitd and accounts-daemon on demand (drop custom units)
- Date: 2026-12-27
- Chose: Remove custom `scripts/arch/polkit.service` and `scripts/arch/accounts-daemon.service` and stop enabling/installing them in `build-arch-desktop.sh`, `install-runix-on-arch.sh`, and `patch-runix-on-existing-arch.sh` (which also cleans up any stale symlinks/files). Remove `polkit.service` ordering edges from `scripts/arch/getty-tty1.service` and `scripts/arch/session-check.service`, remove `accounts-daemon.service` from `scripts/arch/modules-load.service`, and update Arch VM tests (`loaded 14`/`16 unit(s)`, drop `started polkit.service`).
- Over: Keeping our custom `polkit.service` with `After=elogind.service` (caused `power-profiles-daemon` to beat it and trigger `dbus-daemon` activation first) or pre-starting `accounts-daemon.service` (same D-Bus double-launch risk).
- Because: On `p6` (`latest.log`), `power-profiles-daemon` started cleanly right after `dbus-broker.service` (`I-092`), requested `org.freedesktop.PolicyKit1`, and caused `dbus-daemon` to spawn its own `polkitd` (pid 349). When `elogind` finished, supervised `polkit.service` exited 1 five times and hit `start limit reached` (`I-097`). Letting `dbus-daemon` activate `polkitd` and `accounts-daemon` on demand matches `runit`/Void, eliminates both custom units and the double-launch race, and already passes `dbus activation ok` in the VM.
- Verification: `bash -n` passed on all 6 modified scripts; `./scripts/virsh-arch-interactive-test.sh` PASSED (54 assertions, `loaded 14 unit(s)`, `dbus activation ok`, clean shutdown with zero `polkit.service` errors). Note: `/mnt/archroot/etc/runix/{enabled,system}/{polkit,accounts-daemon}.service` are root-owned; remove on `p6` via `sudo ./scripts/patch-runix-on-existing-arch.sh /mnt/archroot`.

## D-061: runixctl enable --now, @ template instantiation, and [Install] Also=
- Date: 2026-12-27
- Chose: (1) Extend `InstallSection` in `crates/runix-core/src/units/mod.rs` (stable) with `pub also: Vec<String>`, parsed via `apply_list` and specifier-expanded with `compile_unit_list`. (2) Update `Request::Enable` in `crates/runix/src/supervisor.rs` to reject bare template names (`*@.{service,socket}`), symlink instantiated `@` templates (`prefix@instance.service`) directly to their template file (so `load_units` instantiates `%i` on boot), and recursively enable concrete `[Install] Also=` units with a `BTreeSet` cycle guard (warning without failing the primary unit when an `Also=` target is missing or invalid). (3) Add `--now` to `runixctl enable` (`crates/runixctl/src/main.rs`), sending `Request::Start(unit)` right after `Request::Enable(unit)` succeeds. (4) Keep `/etc/runix/enabled/` as the single explicit enablement directory rather than auto-reading `/etc/systemd/system/<target>.wants/` (`I-037`).
- Over: Auto-discovering `<target>.wants/` (which would silently pull in leftover systemd-only or unwanted services on existing Arch installs).
- Because: Completes native upstream `.service`/`.socket` enablement UX (matching `systemctl enable --now`, `getty@tty2.service`, and companion `Also=` units) with minimal code and zero runtime PID 1 overhead.
- Verification: `./scripts/ci.sh` PASSED (186 Rust tests incl. `install_also_parses_expands_and_resets`, `enable_handles_templates_also_and_rejects_bare_template`, and `enable --now` cases in `parses_commands`; `clippy -D warnings`; `cargo fmt --check`; static musl builds; man pages; completions). `bash -n` passed on VM test scripts. Updated `target/arch/runix-desktop-interactive.qcow2` and ran `./scripts/virsh-arch-interactive-test.sh`: all 55 assertions PASSED including `INTERACTIVE_TEST: enable --now/template/also ok` (rejected bare `runix-tmpl@.service`, enabled `runix-tmpl@probe.service` + expanded `Also=runix-tmpl-companion@probe.service`, started immediately with `%i=probe`, clean poweroff).

## D-062: Upstream docker/bluetooth unit compat (TimeoutStartSec=0, SocketUser/Group, ConditionPathIsDirectory) and I-032 emergency reboot
- Date: 2026-12-28
- Chose: (1) Extend `crates/runix-core/src/units/mod.rs` (stable) with `SocketSection.{socket_user,socket_group}`, `UnitSection.condition_path_is_directory`, and `infinity` support for `TimeoutStartSec=`/`TimeoutStopSec=`. (2) In `crates/runix/src/sockets.rs`, apply `SocketUser=`/`SocketGroup=` via `chown` before `chmod`. (3) In `crates/runix/src/supervisor.rs`, treat `TimeoutStartSec=0`/`infinity` as disabled (`None`), matching systemd, and evaluate `ConditionPathIsDirectory=` alongside `ConditionPathExists=`. (4) Fix `I-032` in `crates/runix/src/main.rs`: on fatal PID 1 error, `sync()`, wait 5s so the message stays readable, and call `rustix::system::reboot(RebootCommand::Restart)` before falling back to parking.
- Over: Leaving `TimeoutStartSec=0` expiring immediately (which would kill upstream `docker.service` on boot); ignoring `SocketUser=`/`SocketGroup=` on `docker.socket`; ignoring `ConditionPathIsDirectory=` on `bluetooth.service`; parking forever on fatal PID 1 errors.
- Because: Auditing the 4 remaining custom Arch units against `/usr/lib/systemd/system/` uncovered those exact 3 compatibility gaps (`docker.service` uses `TimeoutStartSec=0` + `docker.socket` with `SocketGroup=docker`; `bluetooth.service` uses `ConditionPathIsDirectory=/sys/class/bluetooth`). Upstream `NetworkManager.service` has `Also=NetworkManager-dispatcher.service` (a direct `Exec=` D-Bus launcher), so keeping `scripts/arch/NetworkManager.service` avoids re-introducing the `I-097` double-launch race until `Also=` skips D-Bus-activated services.
- Verification: `./scripts/ci.sh` PASSED (187 Rust tests incl. `upstream_docker_bluetooth_directives_parse`; `clippy -D warnings`; `cargo fmt --check`; static musl builds; man pages; completions). Deleted custom `scripts/arch/{containerd,docker,bluetooth}.service` and switched build/installer/patcher to unmodified upstream `/usr/lib/systemd/system/{containerd,docker,bluetooth}.service` + `docker.socket` (VM overlay confirmed `bluetooth.service` skips cleanly on `ConditionPathIsDirectory=/sys/class/bluetooth`, `docker.socket` passes fd 3 to `dockerd -H fd://`, `docker run ok`). Clean rebuild `WM_COMPOSITOR=interactive ./scripts/build-arch-desktop.sh`: 1m06s. `./scripts/virsh-arch-interactive-test.sh`: **55/55 PASS** (`loaded 15 unit(s)`). `./scripts/virsh-arch-bootloader-test.sh`: **49/49 PASS** (`loaded 17 unit(s)`, `docker: Hello from Docker!`, clean login screenshot). Also added `dbus_activated_by()` guard in `Request::Enable` (skips D-Bus-activated `Also=` companions with direct `Exec=`, warns if enabled directly; prevents `I-097` on fresh `pacman -S networkmanager` installs).

## D-063: Parallel reverse-DAG shutdown, ExecStop timeout, and shutdown timing logs
- Date: 2026-12-28
- Chose: (1) Replace the serial loop in `Supervisor::stop_all_blocking` (`crates/runix/src/supervisor.rs`) with parallel reverse-dependency wave shutdown driven by `self.predecessors` (every active unit with no active dependents receives `SIGTERM` concurrently, and predecessors start stopping as soon as their last dependent finishes, with a cycle safety fallback). (2) Add `deadline: Instant` to `StopPhase::ExecStop` so hung `ExecStop=` hooks are killed with `SIGKILL` after `stop_timeout(grace)` instead of stalling until the hard deadline. (3) Treat `TimeoutStopSec=0`/`infinity` as `default_grace` in `Service::stop_timeout` so shutdown neither kills immediately on tick 1 nor blocks forever. (4) Log slow unit stops (>=200ms), total `stopped all services in <N>ms`, slow leftover `terminate_all` (>=200ms), and `sync completed in <N>ms` in `event_loop.rs`.
- Over: Keeping serial `self.order.iter().rev()` shutdown (where every slow or stubborn service delayed every service behind it, and `getty-tty1.service` waited until near the end).
- Because: User reported slow bare-metal reboot compared to `systemctl reboot` (`I-098`). Parallel reverse-DAG teardown matches systemd's shutdown model using the DAG `runix` already computes, while timing logs pinpoint any single daemon or kernel `sync()` bottleneck on hardware.
- Verification: `./scripts/ci.sh` PASSED (190 Rust tests incl. `parallel_shutdown_stops_independent_units_concurrently` and `exec_stop_timeout_kills_hung_hook`, `clippy -D warnings`, `cargo fmt --check`, static musl builds, man pages, completions). Injected freshly built static musl `runix`/`runixctl` into an overlay of `target/arch/runix-desktop-interactive.qcow2` and ran `./scripts/virsh-arch-interactive-test.sh`: **55/55 PASS**, with wave 1 (`docker`, `elogind`, `network`, `sshd`, `udev`) and wave 2 (`containerd`, `dbus-broker`, `docker.socket`) stopping concurrently, `stopped all services in 79ms`, `sync completed in 12ms`, clean poweroff.

## D-064: Level 1 native Arch init (multi-call runixctl applets + split PKGBUILD)
- Date: 2026-12-28
- Chose: (1) Add `argv[0]` multi-call dispatch in `crates/runixctl/src/main.rs` (`parse_with_argv0` + `parse_power_applet`) for `poweroff`, `reboot`, `halt`, and `shutdown [-h|-P|-H|-r] [--no-wall] [now|+0] [MSG...]`, rejecting delayed times and `-c` explicitly. Also accept `runixctl halt` and `runixctl shutdown ...` as subcommands. (2) Add split Arch package `packaging/arch/PKGBUILD` (`runix` + `runix-init`, plus `runix-init.install` and `README.md`): `runix` installs `/usr/bin/{runix,runixctl}`, docs, completions, and reference Arch glue under `/usr/share/runix/arch/`; `runix-init` provides/conflicts `systemd-sysvcompat` (with only `depends=('runix')`, listing `systemd` and `eudev` as `optdepends`) and symlinks `/usr/bin/init -> runix` and `{poweroff,reboot,halt,shutdown} -> runixctl`.
- Over: Level 2 (dropping the `systemd` package completely via `eudev`/`opensysusers`/`opentmpfiles`), separate C wrapper binaries for `poweroff`/`reboot`/`halt`/`shutdown`, or replacing `/sbin/init` immediately on `p6`.
- Because: With Level 1, every bootloader (`GRUB`, `systemd-boot`, `os-prober`) boots `runix` with zero `init=` flag without maintaining a distro fork, matching Artix/Void's multi-call power applet pattern inside `runixctl` with zero extra binaries. Keeping `/usr/lib/systemd/systemd` preserves a 1-flag rescue fallback (`init=/usr/lib/systemd/systemd`).
- Verification: `./scripts/ci.sh` PASSED (192 Rust tests incl. `multicall_power_applets`, `clippy -D warnings`, `cargo fmt --check`, static musl builds, man pages, completions). `bash -n packaging/arch/PKGBUILD packaging/arch/runix-init.install` passed. Tested in an Arch VM overlay with `/usr/bin/init -> runix` and `{poweroff,reboot,halt,shutdown} -> runixctl`, booted with **no `init=` kernel flag** (`cmdline=root=/dev/vda rw console=ttyS0 quiet loglevel=0 net.ifnames=0 panic=1 runix.boot_test=1`): `init=/usr/bin/runix`, `applets ok`, `INTERACTIVE_TEST: PASSED`, powered off cleanly via bare `shutdown -h now` (`stopped all services in 62ms`, `sync completed in 15ms`, `calling reboot syscall (PowerOff)`). `p6` untouched.

## D-065: runixctl blame and BLAME protocol request
- Date: 2026-12-28
- Chose: Add `Request::Blame` (`BLAME`, no arguments) to `crates/runix-core/src/protocol.rs` (stable). Record `activation_started_at` in `Supervisor::start_service` and compute `activation_duration` when each unit finishes activating (socket bind, `Type=simple` spawn, `Type=notify` `READY=1`, `Type=forking` parent exit 0, `Type=oneshot` final `ExecStart=` exit 0). Sort slowest-first with unit-name tie-break in `Supervisor::blame_lines`, and add `render_blame` in `runixctl` (plain right-aligned when piped/`NO_COLOR`, bold header + thin rule + duration color thresholds on interactive TTYs).
- Over: Parsing timestamps out of `/run/runix/runix.log` (fragile, unavailable when log sink disabled, misses sub-millisecond precision) or adding a separate `runix-analyze` binary.
- Because: Recording monotonic `Instant` deltas directly in `Supervisor` takes a few bytes per unit, works in both PID 1 and subreaper modes, covers all 5 unit activation types accurately (including `ExecStartPre=` overhead), and gives `systemd-analyze blame` visibility directly inside `runixctl`.
- Verification: pending `./scripts/ci.sh` and Arch interactive VM overlay test.

## D-066: Authorize control operations in PID 1 and restrict lookup to unit names
- Date: 2026-12-29
- PID 1 owns `/run/runix` (root:root, 0755) and creates `control.sock` at 0666. Socket mode allows connection; `SO_PEERCRED` determines access. UID 0 has full access. Other UIDs may request only overview, already-loaded unit status, and blame, from memory. Subreapers accept only their effective UID and use a private directory and socket (0700/0600). The Arch permissions oneshot is obsolete.
- `crates/runix-core/src/units/mod.rs` (stable): unit names at lookup and dependency boundaries must be basenames, including after specifier expansion. Scaled time spans must be representable; invalid durations are configuration errors, never wrapped deadlines. This preserves shorthand names, template instances, escaped names and zero/infinity timeout semantics.
- Verification (D-066): `./scripts/ci.sh` PASSED with `clippy -D warnings`, `cargo fmt --check`, 216 Rust tests, static musl builds, man pages and completions.

## D-067: PID 1 runtime hardening details (I-102 to I-119)
- Date: 2026-12-29
- Chose:
  - PID 1 control directory is `/run/runix` (`root:root`, `0755`), `control.sock` is created with mask `0111` so it is born `0666`; `SO_PEERCRED` is read on accept. UID 0 is admin. Non-root callers may only use `STATUS` overview, `STATUS <unit>` for already-loaded units, and `BLAME`; these read supervisor memory only, never load units or touch files. Every other request returns `permission denied: root required`. Limits: 8 accepts per event, 32 connections total, 8 per UID, 256 KiB response cap, 5s connection lifetime, 1024-byte read chunks, and a 250ms listener backoff resumed on timer; terminal read/write errors retire the client.
  - Subreaper default is `$TMPDIR/runix-<pid>/control.sock`, with a `0700` directory and `0600` socket; only `uid == geteuid()` is accepted. The Arch `control-socket-perms.service` oneshot and its install/build/VM references are removed.
  - Names are validated as one ASCII basename in the parser, loader and every control request. Cgroup and notify names use injective percent escaping; long notify names hash the original unit bytes and reject live collisions. Epoll tokens are 60-bit tagged per registry (control, logs, notify, sockets) and never wrap into another registry.
  - `NOTIFY_SOCKET` uses `SO_PASSCRED` and kernel `SCM_CREDENTIALS`; notifications and `MAINPID=` are accepted only from the unit's main PID or a process in its cgroup (or its process tree when cgroups are unavailable). `PIDFile=` uses a nonblocking, regular-file-only, 64-byte reader with scheduled 10ms retries (20 attempts) instead of sleeping in the event loop, and validates the adopted PID the same way.
  - Filesystem operations use `safe_dir` descriptor-anchored no-follow traversal; socket bind never chmods an existing parent and rolls back on post-bind failure; log opens check type, owner, link count, mode, and never truncate after a failed rotation. Console output for pipes/ttys is nonblocking; log pipes read one 4 KiB chunk per dispatch; UTF-8 retention truncates on a character boundary.
  - Lifecycle: repeated stop preserves an in-flight `ExecStop`, shutdown cancels pending starts/restarts and blocks new ones, cgroup process checks use recursive `cgroup.procs` plus `cgroup.events`, kill/remove errors retain `cgroup_dir` for timer retry, no-cgroup supervision places each service in its own process group, pre-exec argv/envp arrays are prepared before fork, and `cgroup.procs` writes retry `EINTR`. Stop hooks reuse the identity resolved at start. `TimeoutStartSec=`/`TimeoutStopSec=` multiplication and deadline construction are checked.
- Over: making control root-only (would break non-root status/blame), keeping the Arch permission oneshot, trusting unauthenticated notify/PID-file PIDs, blocking the event loop on PIDFile/console/log pipes, and resetting stop state on duplicate stop requests.
- Because: A local unprivileged user must not be able to change services or exhaust PID 1 resources, while read-only status/blame remains useful; ordinary service output and stop sequences must never trigger the I-032 emergency reboot or strand processes.
- Verification: see D-066; all regression tests pass under `./scripts/ci.sh`.

## D-068: Minimal monotonic `.timer` units (`I-003`)
- Date: 2026-12-29
- Chose: Add `TimerSection` (`OnBootSec=`, `OnStartupSec=`, `OnUnitActiveSec=`, `Unit=`) and `Unit::is_timer()` to `crates/runix-core/src/units/mod.rs` (stable), validating `Unit=` and derived target names as single basenames (`valid_unit_name`). Leave full `OnCalendar=` grammar out of scope for v1 (emit a clear warning and ignore). Ignore `OnUnitActiveSec=0` with a warning so a repeating timer cannot busy-loop `epoll`. Schedule active timers through `Supervisor::next_deadline()` and `Supervisor::check_timers()` with zero extra threads, suppress duplicate triggers when the target unit is already queued/starting/running, advance repeating intervals from `now` to avoid missed-deadline busy loops, and cancel deadlines on stop.
- Over: Spawning a timer thread, adding a calendar-expression crate, or using one `timerfd` per timer unit.
- Because: `epoll`'s timeout already wakes `Supervisor` at `next_deadline()`, keeping PID 1 single-threaded, static-musl friendly, and dependency-free while covering common boot-delay and periodic `.timer` units.
- Verification: `./scripts/ci.sh` PASSED (`cargo fmt --check`, `cargo clippy -D warnings`, all unit and integration tests including `timer_unit_parses_monotonic_directives_and_guards`, `timer_deadlines_start_stop_and_skip_active_target`, and `timer_unit_triggers_target_service_in_subreaper`, static musl build, man pages, completions).

## D-069: Core sandboxing enforcement (`I-009`)
- Date: 2026-12-29
- Chose: Parse `NoNewPrivileges=`, `PrivateTmp=`, `ProtectSystem=` (`off`/`yes`/`full`/`strict`), `ReadWritePaths=` (supporting `-` optional prefix and empty reset), and `CapabilityBoundingSet=` (bitmask `0..=40`, supporting `~` inversion across lines and empty reset) in `crates/runix-core/src/units/mod.rs` (stable). Enforce in `crates/runix/src/children.rs` `pre_exec` using pre-allocated `SandboxSpec` data and raw `libc` syscalls only (zero allocations after fork, zero new crates). Order: `unshare(CLONE_NEWNS)` -> `mount("/", MS_REC | MS_PRIVATE)` -> `ProtectSystem=` read-only binds -> `ReadWritePaths=` and unit `RuntimeDirectory=`/`StateDirectory=`/`CacheDirectory=`/`LogsDirectory=` writable binds -> `PrivateTmp=` private `tmpfs` -> `PR_CAPBSET_DROP` -> `PR_SET_NO_NEW_PRIVS` -> `setgroups`/`setgid`/`setuid` -> `exec`. Fail closed in PID 1 on any sandbox error; in unprivileged subreaper mode (`geteuid() != 0`), tolerate `EPERM`/`EACCES` on `unshare(CLONE_NEWNS)` and `PR_CAPBSET_DROP` while still enforcing `NoNewPrivileges=`.
- Over: Adding `libcap`/seccomp crates or enforcing `ProtectSystem=strict` without `ReadWritePaths=` (which would break upstream units such as `chronyd.service`).
- Because: Upstream Arch/Fedora units rely on `ReadWritePaths=` and unit directories under `ProtectSystem=strict`, and `MS_REC | MS_PRIVATE` must happen before any bind/remount so host mount propagation is never mutated.
- Verification: `./scripts/ci.sh` PASSED (`cargo fmt --check`, `cargo clippy -D warnings`, all unit and integration tests including `sandbox_directives_parse_invert_and_reset`, updated `real_units.rs` assertions, and `no_new_privileges_is_enforced_in_child`, static musl build, man pages, completions). Real Arch Linux PID 1 KVM boot (`scripts/virsh-arch-interactive-test.sh` overlay) PASSED with 93ms shutdown and 13ms sync.

## D-070: Structured `STATUS <unit>` wire encoding (`I-096`)
- Date: 2026-12-29
- Chose: Add `UnitStatusReport` and `STATUS_UNIT_HEADER` (`RUNIX-STATUS/1`) to `crates/runix-core/src/protocol.rs` (stable). Encode `STATUS <unit>` payloads as tagged escaped lines (`header`, `state`, `state_summary`, `unit_line`, `process`, `dep <label> <value>`, `log`) inside `Response::Ok(lines)`. Escaping covers `\`, `\n`, `\r`, `\0`, and space so `dep` labels split unambiguously and arbitrary service log output can never inject fields or break framing. Update `render_status_unit` in `crates/runixctl/src/main.rs` to decode `UnitStatusReport` directly instead of scraping section headings or `lines[1]`, keeping the exact TTY and piped output format (with plain passthrough fallback if `RUNIX-STATUS/1` is absent).
- Over: Adding `serde`/`serde_json` or changing the outer `Request`/`Response` framing used by every other command.
- Because: Zero extra dependencies keeps the static musl binaries tiny, avoids touching unaffected commands (`BLAME`, `START`, `STOP`, etc.), and completely removes brittle string scraping between `runix` and `runixctl`.
- Verification: `./scripts/ci.sh` PASSED (`cargo fmt --check`, `cargo clippy -D warnings`, all unit and integration tests including `unit_status_report_roundtrip_escapes_delimiters_and_newlines` and updated `control.rs`/`supervisor.rs`/`runixctl` tests, static musl build, man pages, completions).

## D-071: PID 1 kernel cmdline isolation, emergency mode, and early console fallback (`I-120`, `I-121`)
- Date: 2026-12-29
- Chose:
  - Add `Config::parse_pid1` in `crates/runix-core/src/cli.rs` so PID 1 never treats unrecognized bare kernel cmdline words (e.g. `splash`, `rhgb`, `single`) or unknown flags as service units or fatal errors; warnings are logged after `log::init_file`. Keep `Config::parse` unchanged for subreaper mode.
  - Replace unconditional 5s auto-reboot (`main.rs` / `I-032`) and unconditional `PowerOff` (`panic_guard.rs`) with `crates/runix/src/emergency.rs`: `sync()`, print diagnostics via `log::emergency` (bypassing `runix.log_level=quiet`, writing to console + `/dev/kmsg` + log file via `try_lock`), best-effort `plymouth quit` (2s bounded wait) if present, spawn `/sbin/sulogin` (fallback `/bin/sh`) with unblocked signals on `/dev/console`, and loop reaping zombies until manual `reboot -f`/`poweroff -f`/SysRq (or park if no working shell). Explicit auto-action is opt-in via `runix.on_fatal=emergency|park|reboot|poweroff`.
  - Fix `log::CONSOLE` (`I-121`) to use `OnceLock<Console>` with `/dev/console` fallback when `/proc/self/fd/2` does not exist before `mount_early()`.
  - Return `io::Error::other(...)` with the exact startup error message from `event_loop::run` in PID 1 mode instead of anonymous `Ok(1)`.
  - Add the user's resilience motto to `Overview.md` (with explicit user approval for the frozen file).
- Over: Special-casing `splash` only, keeping blind auto-reboot on fatal PID 1 errors, building a custom auth/policy-engine hierarchy, or coupling Plymouth deeply into PID 1.
- Because: Persistent errors under blind auto-reboot cause unrecoverable bootloops, and `runix.log_level=quiet` hid the fatal error completely on screen.
- Verification: `./scripts/ci.sh` PASSED (`runix` 65, `runix-core` 90, `real_units` 10, `runixctl` 14 + integration tests, static musl build, man pages, completions). Real PID 1 KVM fault-injection tests on `target/rootfs.qcow2` overlays passed: (1) `splash rhgb bogusarg runix.log_file=/nonexistent/nope/runix.log` logged all 3 warnings and booted cleanly (`stopped all services in 12ms`), (2) missing enabled unit with `runix.log_level=quiet` printed emergency reason and spawned `/sbin/sulogin` (no reboot after 12s), (3) `runix.on_fatal=park` printed reason to console + kmsg and parked, (4) missing shells parked cleanly with no kernel panic.

## D-072: Refresh edited unit definitions on explicit `start` and `restart` (`I-122`)
- Date: 2026-12-29
- Chose: On explicit `Request::Start` (when stopped/failed) and `Request::Restart`, re-read the unit and any not-yet-loaded `Requires=`/`Wants=` dependencies from disk via `Supervisor::stage_unit_reload` and validate the combined `UnitGraph` before mutating supervisor state. On `Request::Restart`, store the staged reload on `Service::pending_reload`, stop with the old definition (so `ExecStop=` matches the running process), and apply the swap inside `finalize_stop` via `apply_unit_reload` (swapping only `service.unit`, preserving PID/cgroup/logs/start limiter). `Request::Stop` clears `pending_reload`. Automatic `Restart=` keeps the cached definition so a half-edited unit never activates on crash.
- Over: Adding a `daemon-reload` command or inotify watcher in PID 1.
- Because: Preserves runix's minimal no-daemon-reload PID 1 design while fixing the silent stale-definition bug on edit -> restart and edit -> stop -> start; keeps UX features like `runixctl plan` strictly in `runixctl`.
- Verification: `./scripts/ci.sh` PASSED, including `start_and_restart_pick_up_edited_unit_and_reject_broken_edit` (`sleep 1111`, broken edit rejected with old still running, `sleep 2222` after restart with old `ExecStop` marker verified, `stop` + edit + `start` picking up `sleep 3333`).

## D-073: Degraded boot for missing or malformed enabled units
- Date: 2026-12-29
- Chose: In `supervisor::load_units` (when loading from `enabled_dir`), log an error and skip missing, invalidly named, or malformed units instead of returning early and dropping the entire machine into emergency mode. Still return `Err` if zero enabled units could be loaded (so PID 1 enters emergency mode rather than booting silently with nothing), and keep `UnitGraph` cycle detection strict (`Err(Cycle)` -> emergency mode with the exact cycle path). Keep `crates/runix-core/src/state.rs` unchanged after auditing `StartLimiter` + `MAX_RESTART_DELAY` (60s cap) and confirming restart loops are already bounded.
- Over: Silently ignoring cycles (would hide real ordering bugs) or adding a complex multi-tier policy/state-machine framework to PID 1.
- Because: A single dangling symlink or typoed optional unit must not lock the user out of `getty-tty1.service` / SSH, while units with `Requires=` on a skipped unit still refuse to start cleanly without affecting unrelated services.
- Verification: `./scripts/ci.sh` PASSED (`runix` 67, `control` 12, `subreaper` 4, `supervisor` 31, `runix-core` 90, `real_units` 10, `runixctl` 14, static musl build, man pages, completions). Real PID 1 KVM fault-injection tests on `target/rootfs.qcow2` overlays passed: (1) degraded boot skipped `broken.service` and `missing.service`, refused `needs-missing.service` (`Requires=missing.service`), and ran `good.service` (`GOOD_UNIT_RAN`), (2) `cyca.service <-> cycb.service` under `runix.log_level=quiet` printed the exact cycle path and spawned `/sbin/sulogin` (no reboot loop).

## D-074: Project positioning principles and offline `runixctl check` / `graph`
- Date: 2026-12-29
- Chose:
  - Anchor future feature decisions around three principles: (1) **minimal by architecture** (not merely by binary size), (2) **observable by design** (every service lifecycle decision is explainable), and (3) **recoverable by default** (failures should not unnecessarily compromise system accessibility). Keep `runix` (PID 1) tiny, boring, and unkillable; put tooling and UX in `runixctl`.
  - Add `crates/runixctl/src/offline.rs` providing `runixctl check [--unit-dir <DIR>]... [--enabled-dir <DIR>] [--json]` and `runixctl graph [--format ascii|dot|mermaid|json] [--unit-dir <DIR>]... [--enabled-dir <DIR>] [UNIT]`. Both run 100% offline in `runixctl` reusing `runix_core::units::{UnitLoader, UnitGraph}`, with zero changes to `crates/runix` or `crates/runix-core` and zero new dependencies.
- Over: Moving validation or graph export into PID 1, adding `serde` for JSON output, or building `runix` into a miniature systemd.
- Because: Pre-boot validation catches dangling symlinks, parse errors, cycles, missing `Requires=`, and missing/non-executable `ExecStart=` binaries before reboot while adding 0 bytes to PID 1. Graph export stays composable (`ascii`/`dot`/`mermaid`/`json`).
- Verification: `./scripts/ci.sh` PASSED (`runix` 67, `control` 12, `subreaper` 4, `supervisor` 31, `runix-core` 90, `real_units` 10, `runixctl` 17 incl. 3 offline unit tests, static musl build, man pages, completions). Smoke-tested static `runixctl check` and `runixctl graph` on `units/`.

## D-075: `WHY` control request and `runixctl why` explainability
- Date: 2026-12-29
- Chose: Add `Request::Why(Option<String>)` (`WHY` / `WHY <unit>`) to `crates/runix-core/src/protocol.rs` (stable) and one `last_reason: Option<String>` field on `Service` in `crates/runix/src/supervisor.rs` (recorded on missing/failed `Requires=`, condition skip, start-limit hit, exit/failure/restart scheduling, and explicit control stop/restart). Derive causal blocker explanations dynamically when a stopped/failed unit has a missing or failed `Requires=` dependency. Allow non-root callers via `handle_read_only` using in-memory supervisor state only (never calls `ensure_unit_loaded`). Keep `--failed`, `--json`, and table/single formatting inside `runixctl`.
- Over: Building a full event journal or storing arbitrary decision trees inside PID 1.
- Because: One optional string per unit gives users direct causal answers (`why greetd.service`, `why --failed`, `why --json`) with negligible memory and zero D-Bus/runtime bloat, aligning with D-074 (*observable by design*, *minimal by architecture*).
- Verification: `./scripts/ci.sh` PASSED (`runix` 68, `control` 12, `subreaper` 4, `supervisor` 31, `runix-core` 91, `real_units` 10, `runixctl` 18, static musl build, man pages, completions).

## D-076: Bounded NDJSON lifecycle event stream (`WATCH` / `runixctl watch --json`)
- Date: 2026-12-30
- Chose: Add `Request::Watch` (`WATCH`) to `crates/runix-core/src/protocol.rs` (stable) and a minimal bounded event queue in `crates/runix/src/events.rs` (`MAX_EVENTS = 128`, dropping oldest with a counter). Emit one record per state transition in `supervisor::set_state`, broadcast inside `event_loop.rs` via `ControlConnections::broadcast_events`, cap concurrent watchers at `MAX_WATCHERS = 8` (exempt from the 5s request timeout), and immediately evict any watcher whose queued backlog exceeds `MAX_WATCH_BUF = 32 KiB`. Allow non-root callers via `SO_PEERCRED`. Emit raw NDJSON (`v`, `seq`, `ts_ms`, `unit`, `from`, `to`, optional `reason`) with `runixctl watch --json` and readable lines without `--json`.
- Over: Polling `runixctl status`, introducing D-Bus, or maintaining unbounded per-subscriber ring buffers inside PID 1.
- Because: Gives DMS/Waybar/`jq` scripts instant state updates with zero D-Bus dependency and strict non-blocking guarantees so a stalled subscriber cannot impact PID 1.
- Verification: `./scripts/ci.sh` PASSED (`runix` 69, `control` 13 incl. `watch_streams_ndjson_state_transitions`, `subreaper` 4, `supervisor` 31, `runix-core` 92, `real_units` 10, `runixctl` 20, static musl build, man pages, completions); `bash -n`, `zsh -n`, and `fish -n` passed.

## D-077: Enforce `ProtectHome=` and `PrivateDevices=` in the existing mount namespace (`I-009`)
- Date: 2026-12-30
- Chose: Add `ProtectHome` (`Off`/`Yes`/`ReadOnly`/`Tmpfs`) and `private_devices: bool` to `crates/runix-core/src/units/mod.rs` (stable), reusing the private mount namespace from D-069 in `crates/runix/src/children.rs`. `ProtectHome=` hides/read-only-binds/tmpfs-mounts `/home`, `/root`, and `/run/user`. `PrivateDevices=` opens `O_PATH` handles for `null`, `zero`, `full`, `random`, `urandom`, and `tty`, mounts a minimal `tmpfs` at `/dev`, bind-mounts those nodes from `/proc/self/fd/<fd>` (zero heap allocation, no staging dir, no `CAP_MKNOD`), and restores `/dev/{fd,stdin,stdout,stderr,shm,pts,ptmx}`. Leave `SystemCallFilter=`, `RestrictAddressFamilies=`, and `MemoryDenyWriteExecute=` as warnings to keep PID 1 minimal.
- Over: Implementing a seccomp/BPF compiler inside PID 1.
- Because: Namespace mounts reuse existing D-069 code with tiny surface area, while `runit`/`s6`/`dinit` leave all of these to external wrappers.
- Verification: `./scripts/ci.sh` PASSED (`runix` 69, `control` 13, `subreaper` 4, `supervisor` 31, `runix-core` 93, `real_units` 10, `runixctl` 20, static musl build, man pages, completions). Real PID 1 KVM boot tests on `target/rootfs.qcow2` overlays PASSED: `ProtectHome=read-only` (`HOME_RO=OK`), `ProtectHome=yes` (`HOME_HIDDEN=OK`), and `PrivateDevices=yes` (`DEV_BASIC=OK`, `DEV_DISK_HIDDEN=OK`, `DEV_LIST=fd full null ptmx pts random shm stderr stdin stdout tty urandom zero`).

## D-078: Support `ExecStopPost=` post-exit cleanup hook
- Date: 2026-12-30
- Chose: Add `exec_stop_post: Vec<ExecCommand>` to `ServiceSection` in `crates/runix-core/src/units/mod.rs` (stable), reusing `apply_exec` and `compile_exec`. Execute hooks asynchronously via `StopPhase::ExecStopPost` in `crates/runix/src/supervisor.rs` after process termination and cgroup cleanup on both explicit stop/restart and unexpected main exit (skipping hooks only on shutdown hard-deadline forced stop), using the service's start-time identity (`I-106`) and `stop_timeout` deadline.
- Over: Running `ExecStopPost=` synchronously or adding NVIDIA-specific cleanup logic.
- Because: `ExecStopPost=` is the standard `.service` equivalent of `runit`'s `finish` script and lets upstream units like `nvidia-persistenced.service` clean up runtime state unchanged while keeping the event loop non-blocking.
- Verification: unit test `exec_stop_post_parses_and_resets` in `runix-core`, subreaper integration test in `crates/runix/tests/supervisor.rs`, and `./scripts/ci.sh`.

## D-079: Do not cascade `runixctl stop` to reverse `Requires=` dependents
- Date: 2026-12-31
- Chose: Keep `Request::Stop` scoped strictly to the named unit and document the behavior explicitly in `man/runix.service.5`, `man/runixctl.1`, `docs/CLI.md`, and `docs/README.md`.
- Over: Propagating `stop` to reverse `Requires=` dependents to mirror `systemd`.
- Because: Matches `runit` and `s6` semantics (stopping one service never triggers surprise cascading teardown of shared daemons) and keeps PID 1 stop logic simple and predictable.
- Verification: Docs-only change; `./scripts/ci.sh` not needed beyond `man`/doc checks.

## D-080: Support `RemainAfterExit=` on `Type=oneshot` units (`I-137`)
- Date: 2026-12-31
- Chose: Add `remain_after_exit: bool` to `ServiceSection` in `crates/runix-core/src/units/mod.rs` (stable), parsed via `parse_bool`. On a clean non-stop exit of a `Type=oneshot` unit with `RemainAfterExit=yes`, keep `service.state` as `ServiceState::Running` (with no PID) and defer `ExecStopPost=` until stop. In `begin_stop`, allow `ExecStop=` to spawn when `was_running && remain_after_exit` even without live PIDs.
- Over: Leaving `RemainAfterExit=` ignored (which broke teardown hooks on setup/oneshot units).
- Because: Standard `.service` units rely on `RemainAfterExit=yes` with `ExecStop=` to undo setup on stop and shutdown; reusing the existing `StopPhase::ExecStop`/`ExecStopPost` machinery keeps the diff minimal.
- Verification: `remain_after_exit_parses_and_resets` (`runix-core`), `oneshot_remain_after_exit_runs_exec_stop_on_stop` (`crates/runix/tests/supervisor.rs`), and `./scripts/ci.sh`.

## D-081: Eliminate non-test `.unwrap()`/`.expect()` in `protocol.rs` during panic-hardening audit
- Date: 2027-01-01
- Chose: Replace `parts.next().unwrap()` in `crates/runix-core/src/protocol.rs` (`Request::parse`) with `let Some(first) = parts.next() else { return Err("empty request".to_string()); };` alongside removing the other 55 non-test `.unwrap()`/`.expect()` sites across `runix` and `runix-core`.
- Over: Leaving the invariant-guarded `.unwrap()` in place.
- Because: Allows `cargo clippy --workspace --bins --lib -- -D clippy::unwrap_used -D clippy::expect_used` to pass cleanly with zero wire-format or behavioral change.
- Verification: `./scripts/ci.sh` (`LOCAL CI PASSED`), static-musl sizes unchanged (`runix` `991,984` B, `runixctl` `635,376` B), and Arch VM overlay boot test with bogus cmdline args (`54ms` shutdown).
