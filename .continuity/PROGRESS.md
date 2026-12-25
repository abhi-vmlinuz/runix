# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
Interactive Arch VM is working (hostname now `runix-arch`, login prompt verified; latest commit 43f68a9). PR #2 contains the complete Arch desktop/interactive work and is being merged at the user's request. Continuity refreshed after the architecture discussion (D-027, D-028). Decision: defer `.socket` unit activation for now; niri + DMS needs a session D-Bus and user daemons, not PID 1 socket units. Arch guests remain glibc with static-musl runix. `scripts/virsh-arch-interactive-test.sh` passes 31/31 assertions: tty1 getty login, `/run/user/1000` mode 0700, DHCP lease 10.0.2.15 via `dhcpcd`, `pacman -Sy`, installing `sl`, `runixctl poweroff` and clean PowerOff. Persistent domain `runix-arch-live` is running for use in virt-manager (login root/runix or arch/runix). Rust suite: 152 tests pass; clippy clean; static musl binaries; Tier 2 initramfs 21/21; Void Tier 3 28/28; Arch cloud 25/25; Arch sway 28/28; Arch niri 28/28; Arch XFCE 29/29; interactive Arch 31/31.

## Current task
- Goal: none in flight; continuity updated after design discussion about `.socket` and niri+DMS.
- In scope (files/dirs): none.
- Out of scope: none.
- Done when: n/a.
- Status: complete.

## Last session
- Done:
  - Added `runixctl poweroff`/`reboot` protocol and CLI (committed in a87b500 earlier in this branch).
  - Added Arch interactive image mode (`WM_COMPOSITOR=interactive`): `getty-tty1.service`, `network.service` (dhcpcd), virtio_net/net_failover/failover modules, test passwords, interactive boot test.
  - Fixed dbus-broker wrapper READY ordering (`NOTIFY_SOCKET=` cleared for systemd-socket-activate; wrapper sends READY after chmod 0666) to eliminate polkit restart race.
  - Verified interactive VM: 31/31 assertions, login screenshot `target/runix-arch-login.png`; live domain `runix-arch-live` running.
  - Wrote docs/milestone11.tex/pdf.
- Half-finished (files touched, what's missing): none.

## Next up
1. Build a niri + DankMaterialShell (DMS) session test on Arch: `dbus-run-session` around niri, spawn PipeWire/WirePlumber/portals/polkit agent/DMS (I-053).
2. Verify real PAM login session + unprivileged `startxfce4`/Xorg (I-052), then optional lightdm/display manager.
3. `.socket` activation is deferred (D-027); if needed, implement minimal systemd-compatible subset later (I-003/I-044) or switch guest dbus to `dbus-daemon --system --nofork --nopidfile`.
4. Address remaining open issues: I-001, I-002, I-003, I-004, I-007, I-008, I-009, I-011, I-012, I-024, I-025, I-026, I-032, I-034, I-035, I-036, I-037, I-038, I-042, I-043, I-044, I-045, I-046, I-047, I-048, I-049, I-051, I-052.
4. Merge PR #2 after user reviews.

## Open questions / blockers
- None blocking. Interactive VM uses `(none)` hostname (I-051) and test-only passwords `runix`.

## Noticed, not touched
- QEMU user networking gives DHCP 10.0.2.15/24 and DNS 10.0.2.3; verified in guest.
- Sway/niri/XFCE desktop images still use root-started Xorg for XFCE and root-run compositor units; interactive image has login.
- `.socket` support deferred (D-027); DMS+niri session uses `dbus-run-session`, not PID 1 socket units.

## Don't redo
- Do not add a background sync agent between systemd and runix directories (D-023).
- Do not put D-Bus/logind into runix PID 1 (D-024/D-025).
- Do not use `rustix::process::set_child_subreaper(None)` (clears flag); use `libc::prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)`.
- Do not use `[ -s ]` on cgroupfs/procfs virtual files; read content instead.
- Do not put `<serial>` outside `<devices>` in libvirt XML.
- Do not boot a test VM directly from a base qcow2 that a live domain uses; create an overlay.
- Niri requires hardware EGL (virgl); sway works with `WLR_RENDERER=pixman` on 2D virtio-gpu.
- guestfish: one command per line, no `;` chaining; use `stat`, not `ls -l`.
- Arch `sshd.service` is `Type=notify-reload` and requires `sshdgenkeys.service` for host keys.
- pacman in user-namespace chroot: comment `DownloadUser = alpm`, `CheckSpace`, set `SigLevel = Never` (test image only).
- `dbus-broker-launch` needs journald socket and inherited listener; systemd-socket-activate sends READY too early, wrapper clears NOTIFY_SOCKET for it and sends READY after chmod 0666.
- Xorg needs `-keeptty -logfile /dev/stderr` when supervised without a tty; `/tmp/.X11-unix` and `/tmp/.ICE-unix` must be 1777.
- `$NOTIFY_SOCKET` in ExecStart is expanded by the parser at parse time; use `$$NOTIFY_SOCKET` for shell runtime expansion.
- Boot test must be opt-in (`runix.boot_test=1`) so the same image can be used live; tests use overlays.
