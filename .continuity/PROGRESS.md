# Progress

## Last known state
On branch `feat/exec-stop-post` from `main` at `6a40735` (PR #42 merged). Added `ExecStopPost=` parsing (`runix-core`, `D-078`) and async execution (`StopPhase::ExecStopPost`) after stop/crash teardown in `supervisor.rs`, unit test `exec_stop_post_parses_and_resets`, subreaper test `exec_stop_post_runs_after_stop_and_crash`, and docs (`man/runix.service.5`, `docs/README.md`).

## Current task
- Goal: run `./scripts/ci.sh`, merge PR #43, and hand off cleanly for the next session.
- Status: edits done; running `./scripts/ci.sh`.
- In scope: `crates/runix-core/src/units/mod.rs`, `crates/runix/src/supervisor.rs`, `crates/runix/tests/supervisor.rs`, `man/runix.service.5`, `docs/README.md`, `.continuity/`.
- Out of scope: NVIDIA bare-metal install/test (deferred to user), `p4` (Void), installing Debian on `p6`.

## Last session
- Done (2026-12-30):
  - **PR #36 (`495c748`)**: replaced custom `modules-load.service` / `runix-modules-load.sh` with upstream `systemd-modules-load.service` + ordering drop-in (verified in Arch KVM overlay and live `p6` boot with 12 probe threads), removed `runix-niri-session`/`runix-wm-demo`/`runix-niri-capture` from desktop installers, removed `OnlyShowIn=XFCE;` from `polkit-agent.desktop`.
  - **PR #37 (`57db06e`)**: wired `scripts/arch/bluetooth.service.d/10-runix-no-condition.conf` into installers and `PKGBUILD` (closed `I-124`); logged proven `I-126` root cause (`libpolkit-gobject-1.so.0` -> `libsystemd.so.0` vs `elogind` `0::/1` cgroup).
  - **PR #38 (`7228ed9`)**: added `log::debug`/`is_debug`, monotonic `[+S.MMMs]` timestamps under `runix.log_level=debug`, `=== boot ... ===` separator on persistent log open, and debug sites in `supervisor.rs`.
  - **PR #39 (`44c5c19`)**: added Debian 13 (`trixie`) `nocloud` VM testbed (`scripts/virsh-debian-test.sh`, `scripts/debian-boot-test.sh`); caught and fixed `I-128` (`log::init()` re-run after `mount_early()` so `runix.log_level=` works on initramfs-less boots).
  - **PR #40 (`4b1a83d`)**: expanded Debian 13 VM test (live `uuidd.socket` activation, `systemd-tmpfiles-clean.timer`, `dbus.service` `ExecReload=`, `polkitd` D-Bus activation, two-boot persistent debug logs); caught and fixed `I-129` (`DEFAULT_SOCKET_MODE = 0o666` per `systemd.socket(5)` when `SocketMode=` is omitted). Also ran throwaway Debian 13 networking/`apt`/`cron`/non-root `runixctl`/`elogind` conflict probe (all green; `elogind` conflicts `systemd` on Debian 13).
  - **PR #41 (`66a0759`)**: retired `scripts/arch/runix-dbus-broker.sh` in favor of upstream `dbus.socket` + `scripts/arch/dbus.socket.d/10-runix-service.conf` + socket-activated classic `dbus-daemon` (verified in Arch KVM overlay).
  - **PR #42 (`6a40735`)**: fixed `I-127` in `scripts/build-rootfs.sh` (`notify-demo.service` keeps `socat` alive briefly via `sleep 1` without weakening `I-105` or breaking self-dropping daemons); verified `ROOTFS TEST PASSED` in Void VM overlay (13 ms shutdown).
  - Live Arch `p6` user configs updated: `~/.config/fish/config.fish` (`exec dbus-run-session -- niri --session`) and `~/.config/niri/config.kdl` (`spawn-at-startup` for `pipewire`, `pipewire-pulse`, `wireplumber`, `oo7-daemon`, `polkit-gnome-authentication-agent-1`).

## Next up
1. Patch Arch `p6` with latest `main` (`sudo ./scripts/patch-runix-on-existing-arch.sh /mnt/archroot`) and optionally enable `runix.log_level=debug runix.log_file=/var/log/runix.log`.
2. Daily-drive Arch `p6` (including optional `nvidia-open` + `nvidia-utils` test for `nvidia-persistenced.service` / `nvidia-powerd.service` / `elogind` sleep hooks).
3. Cut signed `v0.1.5-beta` when ready.
4. Open follow-ups: `I-125` (`elogind.service` shutdown SIGKILL), `I-126` (`polkit`/`libsystemd` vs `elogind` on Arch), `I-060` (GRUB VM test), low-priority whole-repo code audit.

## Open questions / blockers
- Bare-metal `p6` still runs `v0.1.3-beta` (`d29ab6fff38b...`); it has not been patched with PRs #26-#29 yet.
- Historical `docs/milestone9.tex`, `docs/milestone10.tex`, and `docs/milestone14.tex` retain old `control-socket-perms.service` descriptions as historical snapshots.

## Noticed, not touched
- GRUB boot path not boot-tested (I-060).
- 50GB bare-metal partition validation (I-061).
- DMS doctor optional/gap items (I-081).
- `.timer` units deferred to Phase 2 (I-003).

## Don't redo
- Do not modify `/sbin/init` in the target; keep stock systemd bootable and add separate boot entries.
- Do not resurrect `scripts/arch/control-socket-perms.service` or a late oneshot that chmods/chgrps the control socket; `control.rs` owns its directory/socket modes and authorization.
- Do not make the PID 1 control socket root-only: non-root `status`/`blame`/loaded-status are intentional read-only operations.
- Do not let non-root `STATUS <unit>` call `ensure_unit_loaded` or read unit files; it must use in-memory supervisor state only.
- Do not use `rustix::process::set_child_subreaper(None)` (clears flag); use `libc::prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)`.
- Do not use `[ -s ]` on cgroupfs/procfs virtual files; read content instead.
- Do not put `<serial>` outside `<devices>` in libvirt XML.
- Do not boot a test VM directly from a base qcow2 that a live domain uses; create an overlay.
- Do not spawn agetty with stdin `/dev/null` and pipe stdout/stderr; use `StandardInput=tty` + `TTYPath=/dev/tty1` and `agetty --noreset - linux`.
- Do not add `After=elogind.service` (or any daemon dependency) to getty; it must start first.
- Do not put `quiet`/`runix.log_level=warn` on VM test entries that assert info lifecycle lines; the bootloader test appends `runix.log_level=info` last (last occurrence wins).
- Do not clear setuid bits by running chown after chmod in permission-restoring scripts; chown first, then chmod.
- Do not change `Overview.md`; it is frozen.
