# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
Arch Linux cloud image boots with runix as PID 1 and now resolves Arch's own `/usr/lib/systemd/system` units directly through the systemd-compatible default search path. Native namespace is `/etc/runix/system` (with `/run/runix/system`, `/usr/lib/runix/system`), followed read-only by `/etc/systemd/system`, `/run/systemd/system`, `/usr/lib/systemd/system`; enablement stays `/etc/runix/enabled/` symlinks; `runixctl cat` and `runixctl override` added; `/dev/null` symlink masking supported. 151 Rust tests pass (32 runix unit, 4 control integration, 4 subreaper integration, 18 supervisor integration, 78 runix-core unit, 10 real_units, 5 runixctl unit), clippy clean. VM tests: Tier 2 initramfs 21/21, Void Tier 3 rootfs 28/28, sway WM 19/19, niri WM 20/20, Arch cloud image 25/25. Latest commit: see git log (this session's commit "feat: add /etc/runix/system namespace and runixctl cat/override").

## Current task
- Goal: none in flight; service search hierarchy and identity question resolved.
- In scope (files/dirs): none (awaiting next request).
- Out of scope: none.
- Done when: n/a.
- Status: complete.

## Last session
- Done:
  - Answered the "systemd wrapper vs runix identity" question: no sync daemon; native `/etc/runix/system` namespace first, systemd unit dirs as read-only fallback; added `runixctl cat` and `runixctl override`; mask support; updated scripts/docs to `/etc/runix/system`.
  - Verified Arch test (25/25) uses real Arch `sshd.service`/`sshdgenkeys.service` from `/usr/lib/systemd/system` with enabled symlinks; Tier 2 (21/21), Void Tier 3 (28/28), sway WM (19/19), niri WM (20/20) all re-run green.
  - Updated docs/milestone8.tex/pdf with service discovery and XFCE/compositor guidance.
- Half-finished (files touched, what's missing): none.

## Next up
1. Arch desktop: install a compositor/DE (Hyprland/niri/sway or XFCE) into the Arch VM and verify with a screenshot.
2. Add getty/login, network (systemd-networkd), udev/dbus/polkit for a usable Arch installation.
3. Address open issues: I-001, I-002, I-003, I-004, I-007, I-008, I-024, I-025, I-026, I-032, I-034, I-035, I-036, I-037, I-038, I-039.
4. Push these local commits (`57a6400`, `83e519a`, and this commit) via a PR/merge if desired.

## Open questions / blockers
- None blocking.
- XFCE unprivileged Xorg on Arch: no official elogind; needs testing with root Xorg / lightdm / AUR elogind.

## Noticed, not touched
- `runixctl override` does not copy drop-ins (I-038); systemd `.wants` dirs not read (I-037).

## Don't redo
- Do not add a background sync agent between systemd and runix directories (D-023).
- Do not use `rustix::process::set_child_subreaper(None)` (clears the flag); use `libc::prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)`.
- Do not use `[ -s ]` on cgroupfs/procfs virtual files; read content instead.
- Do not put `<serial>` outside `<devices>` in libvirt XML.
- Do not boot a test VM directly from a base qcow2 that a live domain uses; create an overlay.
- Niri requires hardware EGL (virgl); sway works with `WLR_RENDERER=pixman` on 2D virtio-gpu.
- guestfish: one command per line, no `;` chaining; use `stat`, not `ls -l`.
- Arch `sshd.service` is `Type=notify-reload` and requires `sshdgenkeys.service` (Wants=) for host keys.
