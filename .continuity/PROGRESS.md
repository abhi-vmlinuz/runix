# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
Phase 2 (XFCE/X11 + elogind) complete and committed in a87b500. Arch runs a full XFCE desktop under runix as PID 1: Artix `elogind-257.16` + `libelogind-257.16` installed, PAM rewired to `pam_elogind.so`, supervised `journald.service`, `dbus-broker.service` (Type=notify wrapper around systemd-socket-activate, socket 0666), `elogind.service` (Type=notify, `org.freedesktop.login1`), `polkit.service` (polkitd), `control-socket-perms.service` (control.sock root:wheel 0660), `xorg.service` (root Xorg :0 modesetting + software glamor), `xfce.service` (User=arch, `dbus-run-session -- startxfce4`), plus real Arch `sshdgenkeys.service`/`sshd.service`. `runixctl poweroff`/`reboot` added to protocol/supervisor/runixctl. `COMPOSITOR=xfce ./scripts/virsh-arch-wm-test.sh` passes 29/29 asserts twice with `target/runix-arch-xfce.png` showing the XFCE desktop and a foot terminal with `RUNIX_WM_OK` + `runixctl status` (journald, dbus-broker, elogind, polkit, sshd, xorg, xfce running). Rust suite: 152 tests pass (32 runix unit, 5 control integration, 4 subreaper integration, 18 supervisor integration, 78 runix-core unit, 10 real_units, 5 runixctl unit), clippy clean. Other VM tests from earlier commits: Tier 2 21/21, Void Tier 3 28/28, Void sway/niri 19/19 and 20/20, Arch cloud 25/25, Arch sway 28/28, Arch niri 28/28.

## Current task
- Goal: none in flight; Phase 2 delivered.
- In scope (files/dirs): none.
- Out of scope: none.
- Done when: n/a.
- Status: complete.

## Last session
- Done:
  - Added `runixctl poweroff`/`reboot` (protocol Request::PowerOff/Reboot, Supervisor::requested_action, event_loop shutdown, runixctl CLI, integration test).
  - Installed Artix elogind + libelogind, rewired PAM, added journald/dbus-broker/elogind/polkit/xorg/xfce/session-check units and XFCE autostart files.
  - Built and ran Arch XFCE desktop image: 29/29 assertions, screenshot verified; wrote docs/milestone10.tex/pdf.
- Half-finished (files touched, what's missing): none.

## Next up
1. Push all local commits (57a6400..latest) as a PR against `main` and leave it unmerged for the user to merge tomorrow.
2. Remaining hardening/OS work: real PAM login session via getty/lightdm and unprivileged Xorg (I-047), udev instead of chmod (I-042), getty/login (I-004/I-043), `.wants` dirs (I-037), start/stop timeouts implemented so update remaining issue statuses, `.socket`/`.timer` (I-003), etc.
3. Address open `.continuity/ISSUES.md` items.

## Open questions / blockers
- None blocking.

## Noticed, not touched
- `polkit-gnome` warns "Unable to determine the session we are in" because no logind session exists yet; PAM wiring is present but login is not yet tested.
- `pm-is-supported` missing warning is harmless.

## Don't redo
- Do not add a background sync agent between systemd and runix directories (D-023).
- Do not put D-Bus/logind into runix PID 1; use seatd for Wayland, and supervise elogind/dbus-broker as normal services for X11/polkit.
- Do not use `rustix::process::set_child_subreaper(None)` (clears flag); use `libc::prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)`.
- Do not use `[ -s ]` on cgroupfs/procfs virtual files; read content instead.
- Do not put `<serial>` outside `<devices>` in libvirt XML.
- Do not boot a test VM directly from a base qcow2 that a live domain uses; create an overlay.
- Niri requires hardware EGL (virgl); sway works with `WLR_RENDERER=pixman` on 2D virtio-gpu.
- guestfish: one command per line, no `;` chaining; use `stat`, not `ls -l`.
- Arch `sshd.service` is `Type=notify-reload` and requires `sshdgenkeys.service` (Wants=) for host keys.
- pacman in user-namespace chroot: comment `DownloadUser = alpm`, `CheckSpace`, set `SigLevel = Never` (test image only).
- `dbus-broker-launch` needs `/run/systemd/journal/socket` (systemd-journald) and an inherited listener socket (systemd-socket-activate); systemd-socket-activate creates sockets 0644, wrapper chmods 0666 before READY.
- Xorg needs `-keeptty -logfile /dev/stderr` when supervised without a tty; `/tmp/.X11-unix` and `/tmp/.ICE-unix` must be 1777.
- Test serial logs: boot with `quiet loglevel=0` to avoid kernel printk splitting runix lines.
