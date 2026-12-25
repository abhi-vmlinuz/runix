# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
Arch Linux cloud image boot with runix as PID 1 is validated and committed in 57a6400 (after PR #1 merge a4c30c1). All previous checks remain green: 148 Rust tests, clippy clean, static musl builds, Tier 2 initramfs VM 21/21, Tier 3 Void rootfs VM 28/28, sway WM VM 19/19, niri WM VM 20/20, and new Arch cloud image test 25/25. Decision D-022: Arch is the primary full-system/systemd-unit test bed; Void remains for initramfs and second-distro coverage.

## Current task
- Goal: none in flight; Arch base boot validated, awaiting next request (likely Arch desktop / Phase C).
- In scope (files/dirs): none right now.
- Out of scope: none.
- Done when: n/a.
- Status: complete.

## Last session
- Done:
  - Initialized continuity after PR #1 merge; downloaded/verified Arch cloud image; injected runix via guestfish; booted Arch btrfs root with host kernel and `init=/sbin/runix`; verified Arch sshdgenkeys + sshd (READY=1), systemd-notify demo, oneshot, runixctl, clean poweroff.
  - Wrote scripts/virsh-arch-test.sh + scripts/arch-boot-test.sh and docs/milestone8.tex/pdf.
  - Verified Arch official repos have hyprland 0.57.2, niri 26.04, sway 1.12.
- Half-finished (files touched, what's missing): none.

## Next up
1. Arch desktop test: install/inject Hyprland (or niri/sway) + Mesa + DRM modules into Arch image and verify graphical session via `virsh screenshot` / in-guest capture.
2. Arch usable-OS basics: getty/login, network (systemd-networkd or dhcpcd), udev/dbus/elogind, unprivileged user session.
3. Keep Void tests green (Tier 2, Tier 3, WM) as second distro/initramfs coverage.
4. Remaining supervisor issues: I-001, I-002, I-003, I-004, I-007, I-008, I-024, I-025, I-026, I-032, I-034, I-035, I-036.

## Open questions / blockers
- None blocking.

## Noticed, not touched
- `Wants=` units are not auto-started (I-034); `BARRIER=1` notify field logged noisily (I-035).

## Don't redo
- Do not use `rustix::process::set_child_subreaper(None)` (clears the flag); use `libc::prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)`.
- Do not use `[ -s ]` on cgroupfs/procfs virtual files; read content instead.
- Do not put `<serial>` outside `<devices>` in libvirt XML.
- Do not boot a test VM directly from a base qcow2 that a live domain uses; create an overlay.
- Niri requires hardware EGL (virgl); sway works with `WLR_RENDERER=pixman` on 2D virtio-gpu.
- guestfish: one command per line, no `;` chaining; use `stat`, not `ls -l`.
- Arch `sshd.service` is `Type=notify-reload` and requires `sshdgenkeys.service` (Wants=) for host keys.
