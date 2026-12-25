# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
All Milestones 1-5 plus post-MVP graphical validation are complete and committed (latest: 80a1098). 139 Rust tests pass, clippy clean, Tier 2 initramfs VM 21/21, Tier 3 Void rootfs VM 28/28, sway WM VM test 19/19, niri WM VM test 20/20. Live domains: `runix-wm-live` (sway on 2D SPICE) is running; `runix-void` (daemon-only) is shut off.

## Current task
- Goal: none in flight; graphical validation finished.
- In scope (files/dirs): none (ready for the user's next request).
- Out of scope: none.
- Done when: n/a.
- Status: complete.

## Last session
- Done:
  - Initialized `.continuity/` (VISION/PROTECTED/DECISIONS/PROGRESS/ISSUES, AGENTS.md bootstrap, opencode adapter) and committed it in c25b30b.
  - Added live VM viewing: `runix.boot_test=1` cmdline gate, `scripts/virsh-live.sh`, docs/milestone5 update.
  - Investigated WM support: Hyprland not packaged in Void; niri and sway are. Added DRM kernel modules to rootfs, mesa/seatd/nginx/chrony/socat/curl/sway/foot/niri/grim packages, WM units and configs, `scripts/virsh-wm-test.sh`, `units/boot-demo.service` style demo.
  - Found and fixed: `/dev/pts` + `/dev/shm` missing (foot pty failure), log lines split by printk (now single write(2)), Void base ROOTFS ABI mismatch (run `xbps-install -Syu -y`), niri rejecting software EGL, QEMU screendump failing on virtio-gpu-gl, `[ -s cgroup.procs ]` false, xbps index refresh, socat UNIX-DGRAM absent, guest `lo` down, empty cgroup dirs on fatal paths.
  - Verified niri (virgl, in-guest grim capture) and sway (pixman, virsh screenshot) with foot showing RUNIX_WM_OK and runixctl status; wrote docs/milestone6.tex/pdf.
- Half-finished (files touched, what's missing): none in code. Live sway domain `runix-wm-live` is running for the user to inspect; `target/rootfs*.qcow2` are built artifacts (gitignored).

## Next up
1. Wait for user feedback / questions.
2. If continuing: address open issues in `.continuity/ISSUES.md` (I-001..I-012, I-024..I-026), especially unprivileged compositor session, getty/login, Type=notify timeout, drop-in line mapping, socket/timer units.

## Open questions / blockers
- None blocking.

## Noticed, not touched
- `virsh screenshot` cannot capture virgl scanout (QEMU/libvirt limitation); handled with in-guest grim for niri.

## Don't redo
- Do not use `rustix::process::set_child_subreaper(None)` (clears the flag); use `libc::prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)`.
- Do not use `[ -s ]` on cgroupfs/procfs virtual files; read content instead.
- Do not put `<serial>` outside `<devices>` in libvirt XML.
- Void `socat` has no `UNIX-DGRAM`; use `UNIX-SENDTO` (and `-u` for one-way send).
- Do not assert on `mode Pid1` in serial logs; kernel printk can split it. Log lines are now single-write, but keep assertions on stable substrings.
- Do not boot a test VM directly from a base qcow2 that a live domain uses; create an overlay.
- Niri requires hardware EGL (virgl); it skips software EGL. Sway works with `WLR_RENDERER=pixman` on 2D virtio-gpu.
