# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
Arch desktop Phase 1 complete and committed in ad8e97b. Official Arch cloud image rootfs boots under runix as PID 1 with `seatd`, `dbus-broker`, and a Wayland compositor as unprivileged `arch` (uid 1000); `/run/user/1000` is created mode 0700 by a oneshot unit; control socket is root:wheel 0660. Verified: `COMPOSITOR=sway ./scripts/virsh-arch-wm-test.sh` -> 28/28 PASS with `virsh screenshot` (`target/runix-arch-wm.png`, OCR RUNIX_WM_OK); `COMPOSITOR=niri ./scripts/virsh-arch-wm-test.sh` -> 28/28 PASS with in-guest `grim` capture (`target/runix-arch-niri.png`). Rust suite: 151 tests pass (32 runix unit, 4 control integration, 4 subreaper integration, 18 supervisor integration, 78 runix-core unit, 10 real_units, 5 runixctl unit), clippy clean. Earlier VM tests remain green: Tier 2 initramfs 21/21, Void Tier 3 28/28, Void sway/niri 19/19 and 20/20, Arch cloud 25/25.

## Current task
- Goal: none in flight; Phase 1 delivered.
- In scope (files/dirs): none.
- Out of scope: none.
- Done when: n/a.
- Status: complete.

## Last session
- Done:
  - Extracted Arch cloud image rootfs and built desktop images with pacman (niri, sway, foot, seatd, mesa, grim).
  - Configured unprivileged `arch` user, groups, machine-id, DRM modules, user-runtime-dir, dbus-broker via systemd-socket-activate, seatd, drm-perms, control-socket-perms, sway/niri units.
  - Verified sway via virsh screenshot + OCR and niri via in-guest grim; both 28/28 assertions; screenshots show foot with RUNIX_WM_OK and runixctl status.
  - Wrote docs/milestone9.tex + milestone9.pdf.
- Half-finished (files touched, what's missing): none.

## Next up
1. Phase 2: XFCE/X11 on Arch with xorg-server, xfce4-session/xfwm4/xfce4-panel/xfce4-settings/thunar, lightdm or startx; elogind (AUR/Artix) as supervised `elogind.service` after dbus-broker + PAM `pam_elogind.so`, polkit, `runixctl poweroff/reboot` if needed.
2. Add udev/eudev so device permissions do not rely on chmod 0666; add getty/login.
3. Address remaining open issues: I-001..I-004, I-007..I-009, I-024..I-026, I-032..I-046.

## Open questions / blockers
- Phase 2 unprivileged X11 on Arch: official repos have no `elogind`; need AUR or Artix binary-compatible package (user suggested either). Test next.

## Noticed, not touched
- dbus-broker needs socket activation (I-044); image build disables pacman SigLevel in chroot (I-045); niri capture timing assumption (I-046).

## Don't redo
- Do not add a background sync agent between systemd and runix directories (D-023).
- Do not put D-Bus/logind into runix PID 1; use seatd for Wayland; use `systemd-socket-activate` for dbus-broker if `.socket` support is absent.
- Do not use `rustix::process::set_child_subreaper(None)` (clears flag); use `libc::prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)`.
- Do not use `[ -s ]` on cgroupfs/procfs virtual files; read content instead.
- Do not put `<serial>` outside `<devices>` in libvirt XML.
- Do not boot a test VM directly from a base qcow2 that a live domain uses; create an overlay.
- Niri requires hardware EGL (virgl); sway works with `WLR_RENDERER=pixman` on 2D virtio-gpu.
- guestfish: one command per line, no `;` chaining; use `stat`, not `ls -l`.
- Arch `sshd.service` is `Type=notify-reload` and requires `sshdgenkeys.service` (Wants=) for host keys.
- `$NOTIFY_SOCKET` in ExecStart is expanded by the unit parser at parse time; use `$$NOTIFY_SOCKET` for shell runtime expansion.
