# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
Milestones 1-5 complete and committed in 99dfc63: 139 automated tests pass, clippy clean, Tier 2 initramfs VM 21/21 assertions, Tier 3 Void rootfs VM 28/28 assertions. Live-view support (runix.boot_test=1 gate, scripts/virsh-live.sh, persistent domain runix-void) and continuity tracking are in the working tree for this session's commit.

## Current task
- Goal: Set up project continuity tracking (done in this session) and investigate/attempt running a window manager or graphical stack (Hyprland or a fallback) inside the Void + runix VM to demonstrate real-world desktop boot.
- In scope (files/dirs): `.continuity/`, `AGENTS.md`, `.opencode/plugins/continuity.js`, `scripts/virsh-live.sh`, `scripts/build-rootfs.sh`, `scripts/virsh-rootfs-test.sh`, `scripts/rootfs-boot-test.sh`, `docs/milestone5.tex`, and graphics-related rootfs/unit config.
- Out of scope: changing `Overview.md`, changing `.service` parser semantics unless a WM needs a specific fix (then log a DECISION/ISSUE first).
- Done when: continuity files are committed and the WM/graphical test result (working or blocked with exact errors) is recorded with reproducible commands.
- Status: in progress.

## Last session
- Done: Milestones 3, 4 and 5 (supervisor, cgroups, logs, NOTIFY_SOCKET, runixctl, drop-ins, start limits, forking PIDFile/cgroup, hook capture, Tier 2/Tier 3 VM tests, docs milestone3-5). Added live VM viewing (`scripts/virsh-live.sh`, `runix.boot_test=1` gate). Initialized `.continuity/`.
- Half-finished (files touched, what's missing): working tree has uncommitted live-view changes + continuity scaffold; no commit yet.

## Next up
1. Commit live-view changes + continuity setup.
2. Investigate WM/graphical stack in Void rootfs VM (Hyprland first if feasible, else X11 + lightweight WM), with a screenshot via `virsh screenshot`.

## Open questions / blockers
- Does Hyprland run in QEMU without virgl (llvmpipe / software DRM)? Need to test; fallback to Xorg + simple WM.

## Noticed, not touched
- See `.continuity/ISSUES.md` I-001..I-012.

## Don't redo
- Do not use `rustix::process::set_child_subreaper(None)` (clears the flag); use `libc::prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)`.
- Do not use `[ -s ]` on cgroupfs/procfs virtual files; read content instead.
- Do not put `<serial>` outside `<devices>` in libvirt XML.
- Void `socat` has no `UNIX-DGRAM`; use `UNIX-SENDTO` (and `-u` for one-way send).
