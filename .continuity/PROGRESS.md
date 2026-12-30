# Progress

## Last known state
On branch `feat/debian-vm-test` from `main` at `7228ed9` (PR #38 merged). Added `scripts/virsh-debian-test.sh` and `scripts/debian-boot-test.sh` using the official Debian 13 (`trixie`) `nocloud` qcow2 image (`392M`, SHA512 verified). Confirmed unmodified upstream socket-activated `dbus.service` + `dbus.socket` (`User=messagebus`), `dash` `/bin/sh`, `uuidd.socket`, `systemd-modules-load.service`, and `systemd-sysctl.service` all work on first boot, and fixed `I-128` (`log::init()` called after `mounts::mount_early()` so `runix.log_level=` works on initramfs-less PID 1 boots).

## Current task
- Goal: verify Debian 13 VM test + `./scripts/ci.sh` and merge `feat/debian-vm-test`.
- Status: rebuilding static musl and re-running `./scripts/virsh-debian-test.sh`.
- In scope: `crates/runix/src/main.rs`, `scripts/virsh-debian-test.sh`, `scripts/debian-boot-test.sh`, `docs/README.md`, `.continuity/`.
- Out of scope: bare-metal Void `nvme0n1p4`, `Overview.md`, `units/mod.rs`, `protocol.rs`, `state.rs`.

## Last session
- Done (2026-12-30):
  - **PR #35 (`a1b53f7`, `I-009`, `D-077`)**: enforced `ProtectHome=` (`no`/`yes`/`read-only`/`tmpfs`) and `PrivateDevices=` in the existing mount namespace; confirmed working on bare-metal Arch `p6` (`power-profiles-daemon.service` started and stayed running; `splash` ignored cleanly).
  - Read Arch agent handoff (`/mnt/archroot/home/arch/runix-native-session-brief.md`) and `/mnt/archroot/var/log/runix.log`. Caught that `niri --session` does NOT execute `~/.config/autostart/*.desktop` (only `dbus-update-activation-environment`).
  - Updated live Arch `p6` user configs (`~/.config/fish/config.fish` -> `exec dbus-run-session -- niri --session`, `~/.config/niri/config.kdl` -> `spawn-at-startup` for `pipewire`, `pipewire-pulse`, `wireplumber`, `oo7-daemon`, `polkit-gnome-authentication-agent-1`).
  - Verified upstream `systemd-modules-load.service` + `runix-order.conf` drop-in in a throwaway Arch KVM overlay (inserted `crypto_user`, `uinput`, `overlay`, `nf_tables`, `veth`, `bridge`, `br_netfilter`, `ip_tables`, `nf_conntrack`, `iptable_nat`; `/dev/uinput ok`, `docker run ok`, `INTERACTIVE_TEST: PASSED`).
  - Logged `I-124` (`bluetooth.service` skipped before `udev-trigger`), `I-125` (`elogind.service` SIGKILL at shutdown), and `I-126` (polkit 128 / elogind `allow_active=yes`).
- Verification: Arch KVM overlay test passed for `systemd-modules-load.service`.
- Half-finished: `./scripts/ci.sh` + PR merge for `chore/native-arch-session`.

## Next up
1. Finish CI check and merge `chore/native-arch-session`.
2. User deletes stale root-owned `/usr/local/bin/runix-*` copies on `p6` (or re-runs `sudo ./scripts/patch-runix-on-existing-arch.sh /mnt/archroot`), narrows `/etc/polkit-1/rules.d/49-runix-wheel-powerprofiles.rules`, and tests the native niri login + `systemd-modules-load.service`.
3. Investigate `I-124` (`bluetooth.service` ordering drop-in), `I-125` (`elogind.service` shutdown SIGKILL), and `I-126` (polkit/elogind session properties).
4. Cut `v0.1.5-beta` when ready after daily-drive verification.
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
