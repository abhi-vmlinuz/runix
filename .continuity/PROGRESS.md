# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
Milestone 7 (supervisor hardening: PID 1 never-exit, non-blocking control connections, async ExecStartPre/ExecStop, TimeoutStartSec/TimeoutStopSec, dependency-aware activation) is complete and committed in 337563e. 148 Rust tests pass, clippy clean, static musl build ok, Tier 2 initramfs VM 21/21, Tier 3 Void rootfs VM 28/28, sway WM VM 19/19, niri WM VM 20/20. Zero leftover runix processes/cgroups/temp dirs after a passing test run.

## Current task
- Goal: none in flight; Milestone 7 complete.
- In scope (files/dirs): none (awaiting next user request).
- Out of scope: none.
- Done when: n/a.
- Status: complete.

## Last session
- Done:
  - Implemented Milestone 7: `exit_or_park_in_pid1` in main.rs; non-blocking `ControlConnections` with deadlines and length caps; async hooks with captured logs; `TimeoutStartSec=`/`TimeoutStopSec=` parser + supervisor enforcement; dependency-aware activation with `Requires=` failure propagation.
  - Added tests: core `timeout_directives`; supervisor `dependency_activation_waits_for_predecessors_and_propagates_requires_failure`, `async_pre_hook_does_not_block_other_services`, `start_timeout_kills_notify_service_that_never_signals_ready`, `timeout_stop_sec_overrides_cli_grace`; control `stalled_and_oversized_control_clients_do_not_block_other_requests`; control deadline unit tests.
  - Verified all VM tests with new binaries (rebuilt rootfs images and initramfs).
  - Wrote docs/milestone7.tex + docs/milestone7.pdf.
- Half-finished (files touched, what's missing): none.

## Next up
1. Phase C (usable OS): getty/login on serial console, normal user session, networking (dhcpcd/udhcpc), unprivileged niri/sway via seatd groups, `runixctl poweroff`/`reboot`, and testing on a real small partition.
2. Address open `.continuity/ISSUES.md` items: I-001 (forking exit approximation), I-002 (drop-in line numbers), I-003 (.socket/.timer), I-004 (getty/login), I-007 (MAINPID mismatch), I-008 (control START doesn't start required deps), I-009 (hardening directives), I-011 (nginx reload/restart in VM), I-012 (reproducible rootfs snapshot), I-024 (unprivileged compositor), I-025 (capture script sleep/socket name), I-026 (QEMU virtio-gpu-gl screendump), I-032 (PID 1 parks instead of emergency reboot).

## Open questions / blockers
- None blocking.

## Noticed, not touched
- Test hygiene: a panicking control integration test can leave a `runix` child alive; manually cleaned after observing 3 leaked processes from failed runs. Running tests cleanly leaves none.

## Don't redo
- Do not use `rustix::process::set_child_subreaper(None)` (clears the flag); use `libc::prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)`.
- Do not use `[ -s ]` on cgroupfs/procfs virtual files; read content instead.
- Do not put `<serial>` outside `<devices>` in libvirt XML.
- Void `socat` has no `UNIX-DGRAM`; use `UNIX-SENDTO` (and `-u` for one-way send).
- Do not assert on `mode Pid1` in serial logs; kernel printk can split it. Log lines are now single-write, but keep assertions on stable substrings.
- Do not boot a test VM directly from a base qcow2 that a live domain uses; create an overlay.
- Niri requires hardware EGL (virgl); it skips software EGL. Sway works with `WLR_RENDERER=pixman` on 2D virtio-gpu.
- `$NOTIFY_SOCKET` in ExecStart is expanded by the unit parser at parse time; use `$$NOTIFY_SOCKET` for shell runtime expansion.
