# Progress

## Last known state
On branch `feat/runixctl-check-graph` from `main` at `44fc729` (PRs #26, #27, and #28 merged). Implemented offline `runixctl check` (`--json`, `--unit-dir`, `--enabled-dir`) and `runixctl graph` (`ascii`/`dot`/`mermaid`/`json`, optional root unit) in `crates/runixctl/src/offline.rs` with zero changes to PID 1 or `runix-core` (`D-074`). Also logged the three positioning principles in `D-074`. Verified with `./scripts/ci.sh` and smoke-tested on `units/`.

## Current task
- Goal: merge PR #29 (`runixctl check` and `runixctl graph`), then build `runixctl why` and `runixctl diff`/`plan`.
- Status: PR #29 open and CI-verified; ready to merge with `--merge`.
- In scope: `crates/runixctl/src/{offline,main}.rs`, `.continuity/`.
- Out of scope: whole-repo code audit (low priority, deferred), `runixctl watch --json`, `generations`/`rollback`, `runixctl run`, DMS session helpers (`I-081`), GRUB boot testing (`I-060`), 50GB partition validation (`I-061`).

## Last session
- Done (2026-12-29):
  - Diagnosed `p6` bare-metal bootloop (`v0.1.3-beta` exact signed binary): caused by bare `splash` kernel arg parsed as `splash.service` + `runix.log_level=quiet` hiding `log::error`.
  - **PR #26 (`7710ec8`, `I-120`, `I-121`, `D-071`)**: added `Config::parse_pid1` (ignores unknown bare args/flags), `log::emergency` (bypasses `quiet`, writes console + `/dev/kmsg` + log file via `try_lock`), `crates/runix/src/emergency.rs` (maintenance shell `/sbin/sulogin` -> `/bin/sh` + zombie reaping; `runix.on_fatal=` opt-in), routed `panic_guard.rs` to emergency mode, fixed `OnceLock<Console>` `/dev/console` fallback before `/proc` mounts (`I-121`), and added the resilience motto to `Overview.md` (`ALLOW_FROZEN=1`). Verified in 4 real PID 1 KVM fault-injection boots.
  - **PR #27 (`dccc69d`, `I-122`, `D-072`)**: explicit `start` (when inactive) and `restart` re-read edited units + new `Requires=`/`Wants=` deps via `stage_unit_reload`/`apply_unit_reload`, keeping the old definition during `ExecStop=` and leaving automatic `Restart=` on the cached definition. Added `start_and_restart_pick_up_edited_unit_and_reject_broken_edit` (`1111 -> broken rejected -> 2222 -> stop/3333/start`).
  - **PR #28 (`44fc729`, `D-073`)**: `supervisor::load_units` skips missing/malformed enabled units with loud errors (degraded boot), still returns `Err` when zero enabled units load, and keeps cycle detection strict. Audited `StartLimiter` + `MAX_RESTART_DELAY` (60s cap; already bounded). Verified in 2 real PID 1 KVM fault-injection boots.
  - **PR #29 (`feat/runixctl-check-graph`, `D-074`)**: added offline `runixctl check` and `runixctl graph` (0 bytes added to PID 1) and logged the three positioning principles (*minimal by architecture*, *observable by design*, *recoverable by default*).
- Verification: `./scripts/ci.sh` passed on all 4 PRs (latest on PR #29: `runix` 67, `control` 12, `subreaper` 4, `supervisor` 31, `runix-core` 90, `real_units` 10, `runixctl` 17, static musl build, man pages, completions).
- Half-finished: `man/runixctl.1` and `docs/CLI.md` have not yet been updated for `check`/`graph`.

## Next up
1. Merge **PR #29** (`--merge`) and update `man/runixctl.1` / `docs/CLI.md` for `check`/`graph` (either before or alongside next PR).
2. Implement **`runixctl why [unit]` / `--failed` / `--json`** (tiny `last_reason` tracking in PID 1 + formatting in `runixctl`).
3. Implement **`runixctl diff` / `plan`** (read-only comparison of disk vs. loaded unit definitions, pairing with `I-122`).
4. Cut `v0.1.4-beta` when ready to patch bare-metal `p6` (so `splash` + Plymouth works cleanly on Arch) and continue daily-driving.
5. Whole-repo code audit (low priority, deferred).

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
