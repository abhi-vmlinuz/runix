# Progress

## Last known state
On branch `fix/pid1-error-recovery` from `main` at `fe0011b` (PR #25 merged). Implemented Phase 1 PID 1 failure-recovery hardening (`I-120`, `I-121`, `D-071`): `Config::parse_pid1`, `log::emergency` bypassing `quiet`, `emergency.rs` maintenance shell (no blind auto-reboot; `runix.on_fatal=` opt-in), `panic_guard.rs` routed to emergency mode, and `OnceLock<Console>` `/dev/console` fallback before `/proc` mounts. Added user-approved resilience motto to `Overview.md`. Verified with `./scripts/ci.sh` and 4 real PID 1 KVM fault-injection boots. Next: open/merge PR, Phase 2 (degraded boot for missing/broken optional units + restart-storm audit), and whole-repo code audit.

## Current task
- Goal: complete Phase 1 of the PID 1 audit on its own branch and PR, without combining phases 2-4.
- Status: code, scripts, docs and regression tests complete; final commit and CI rerun pending in this session.
- In scope: `crates/runix-core/src/{units/mod.rs,units/loader.rs,cli.rs}`, `crates/runix/src/{cgroups,children,control,event_loop,log,logs,notify,sockets,supervisor,users,main,epoll_tokens,safe_dir}.rs`, `crates/runix/tests/{control,supervisor}.rs`, `scripts/arch/interactive-boot-test.sh`, `scripts/{build-arch-desktop,install-runix-on-arch,patch-runix-on-existing-arch,virsh-arch-interactive-test,virsh-arch-bootloader-test,virsh-arch-wm-test}.sh`, `packaging/arch/PKGBUILD`, `man/*`, `docs/{CLI.md,README.md}`, `README.md`, `.continuity`.
- Out of scope: Phase 2 `.timer` units (I-003), Phase 3 sandbox enforcement (I-009), Phase 4 structured `runixctl` wire protocol (I-096), DMS session helpers (I-081), GRUB boot testing (I-060), 50GB partition validation (I-061).

## Last session
- Done:
  - Added `SO_PEERCRED` authorization for the control socket (`control.rs`): PID 1 allows UID 0 full access; non-root UIDs get only in-memory `STATUS` overview, loaded-unit `STATUS <unit>` (never loads a unit or touches the filesystem) and `BLAME`; all other commands return `permission denied: root required`. Subreaper accepts only its effective UID.
  - PID 1 creates `/run/runix` as root:root `0755` and binds `control.sock` with an `0111` bind-time mask (born `0666`); subreaper default is `$TMPDIR/runix-<pid>/control.sock` in a `0700` directory with a `0600` socket. Removed `scripts/arch/control-socket-perms.service` and all active Arch packaging/install/build/VM references; updated migration cleanup in install/patch scripts.
  - Bounded control traffic: 8 accepts per event, 32 clients total, 8 per UID, 256 KiB response cap, 5s connection lifetime, 250ms listener backoff with timer resume, terminal read/write error retirement, and nonblocking partial writes.
  - Ended unit-name path traversal via core basename validation in the parser, loader and every control request; validated `Also=`/`WantedBy=`/dependency names and stored directories through descriptor-anchored no-follow traversal (`safe_dir.rs`).
  - Hardened notify/PID handling: `SO_PASSCRED` sender PID authentication (`notify.rs`), unit-membership validation for `MAINPID=` and `PIDFile=`, nonblocking bounded `PIDFile` reads with scheduled retries, checked cgroup attachment `EINTR` writes, pre-fork argv/envp arrays, and pre-exec process-group setup.
  - Hardened lifecycle and resources: recursive cgroup PID/population checks, no sleeping on cgroup `EBUSY`, retained cgroup state on failures with timer retry, repeated stop preserves an active `ExecStop`, shutdown cancels queued restarts and blocks new starts, stop hooks reuse the start-time identity, UTF-8-safe recent-log truncation, one 4 KiB log read per dispatch, nonblocking console output for pipe/tty, safe log rotation that never truncates after a failed rename, injective cgroup/notify names, tagged non-wrapping epoll tokens, and checked timespan/deadline arithmetic.
  - Updated `man/runix.8`, `man/runixctl.1`, `docs/CLI.md`, `docs/README.md`, `README.md`, `crates/runix-core/src/cli.rs`, and `scripts/arch/interactive-boot-test.sh` (asserts `/run/runix` 0755 root:root, `control.sock` 0666 root:root, non-root `status`/`blame`/loaded status allowed, unloaded status not loaded, and all mutating commands denied).
  - Added regressions for PID 1 non-root control policy, unloaded status non-loading, permission denials, unit-name traversal, multibyte UTF-8 log truncation, unsafe socket parent/symlink handling, failed log rotation preservation, bounded log dispatch, notify sender authentication, bounded/nonblocking PIDFile reads and delayed polling, nested cgroup PIDs, checked timespans, token boundaries, repeated stop idempotence, shutdown restart cancellation, and full-console-pipe nonblocking behavior.
- Verification: `./scripts/ci.sh` passed with exit 0; 216 Rust tests (63 runix unit, 11 control integration, 4 subreaper integration, 29 supervisor integration, 85 runix-core unit, 10 real-unit tests, 14 runixctl unit), clippy `-D warnings`, fmt check, static musl builds, man pages and completions. `sh -n scripts/arch/interactive-boot-test.sh` and `bash -n` on changed shell scripts passed. VM/KVM boot tests were not run.
- Half-finished (files touched, what's missing): none in Phase 1 code; commit/continuity update is the remaining step.

## Next up
1. Finish the two-author Phase 1 commit sequence and open a PR against `main` (merge with `--merge`).
2. Phase 2: implement minimal monotonic `.timer` units (I-003) on a new branch/PR with `DECISIONS.md` entry for `crates/runix-core/src/units/mod.rs`.
3. Phase 3: sandbox enforcement (I-009) and Phase 4: structured control wire protocol (I-096), each on its own branch/PR.

## Open questions / blockers
- The real PID 1 Arch VM/boot test was not run in this environment; unit tests exercise PID 1 authorization with a real Unix socket as a non-root peer, and the interactive boot script contains the bare-metal/VM assertions.
- Historical `docs/milestone9.tex`, `docs/milestone10.tex`, and `docs/milestone14.tex` retain old `control-socket-perms.service` descriptions as historical snapshots.
- No PR/push yet for Phase 1.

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
