# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
Interactive Arch console fixed on branch `feat/arch-dev-ready` (PR #3, still OPEN). `runix` now supports `StandardInput=`/`StandardOutput=`/`StandardError=`/`TTYPath=` (runix-core parser + `children.rs` pre-exec session/tty setup), `RUNIX_LOG_LEVEL` and kernel `runix.log_level=` console log levels (`crates/runix/src/log.rs`), and `scripts/arch/getty-tty1.service` now runs the canonical `agetty --noreset - linux` on `/dev/tty1` in its own session with no `After=` dependency on elogind/D-Bus/journald; it is the first unit dispatched. Docker/containerd units discard stdout/stderr and use quiet daemon log levels. Generated Arch boot entries use `quiet loglevel=0 runix.log_level=warn` (kernel and info/service console noise hidden). Verified: `scripts/ci.sh` passes (157 Rust tests), `scripts/virsh-arch-interactive-test.sh` 43/43 PASS with 0 getty restarts and 0 Docker log lines on serial, real `virsh send-key` login as `root`/`runix` on tty1 reached a shell (`uid=0(root)`), `scripts/virsh-arch-bootloader-test.sh` UEFI systemd-boot test PASSED, post-menu boot to getty ~4.9s (first runix line 4.85s, getty 4.90s, event loop 4.93s; ~4.2s of that is kernel + Arch's stock 53MB initramfs).

## Current task
- Goal: make the interactive console login prompt immediate and usable on real hardware, with heavy services quiet in the background.
- In scope (files/dirs): `crates/runix-core/src/units/mod.rs`, `crates/runix/src/{children,event_loop,log,main,supervisor}.rs`, `crates/runix-core/tests/real_units.rs`, `crates/runix/tests/supervisor.rs`, `scripts/arch/{getty-tty1,docker,containerd}.service`, `scripts/{install-runix-on-arch,write-arch-image-to-partitions,virsh-arch-bootloader-test}.sh`, `man/runix*.5`, `man/runix.8`, `docs/milestone15.tex`, `.continuity`.
- Out of scope: `.socket` unit activation (D-027), host partition changes, DMS/niri desktop session.
- Done when: getty stays running on tty1, login works, console is not flooded, tests pass.
- Status: complete in code and VM tests; real-laptop retest pending.

## Last session
- Done:
  - Added `StandardInput`, `StandardOutput`, `StandardError`, `TTYPath` to the unit IR/parser with warnings for unsupported values; updated the upstream `getty@.service` test to assert parsed tty fields.
  - Implemented tty stdio in `ChildTable::spawn`: `setsid`, open `TTYPath`, `TIOCSCTTY`, `dup2` before dropping privileges; `capture` keeps the non-blocking log pipe, `null` discards, `inherit` passes through.
  - Added `RUNIX_LOG_LEVEL`/`runix.log_level=` log levels; generated Arch boot entries use `runix.log_level=warn`.
  - Updated getty to `StandardInput=tty`, `TTYPath=/dev/tty1`, `agetty --noreset - linux`, no `After=elogind`, `Before=` heavy daemons, one-shot sh `exec` for hostname. Docker/containerd units use `StandardOutput=null`/`StandardError=null` and quiet log levels.
  - Rebuilt `target/arch/runix-desktop-interactive.qcow2`; wrote `docs/milestone15.tex`/`.pdf`; updated man pages D-038/D-039.
  - Verified pty stdin test, log-level test, 157 Rust tests, 43/43 interactive VM test, real root login via `virsh send-key`, and UEFI systemd-boot bootloader test.
- Half-finished (files touched, what's missing): none. Changes need to be committed/pushed in this session.

## Next up
1. User rewrites p6/p5 with the rebuilt image (`sudo ./scripts/write-arch-image-to-partitions.sh /dev/nvme0n1p6 /dev/nvme0n1p5`) and tests on the real laptop; if getty still exits 0, capture the exact console lines and `/sys/class/tty/tty0/active` / `agetty --version`.
2. Optional boot-time optimization: build a leaner initramfs on the target or implement `.socket` activation (D-027) to make Docker/containerd really on-demand; both are outside this fix.
3. Merge PR #3 when the user approves.

## Open questions / blockers
- The exact hardware-only getty loop was not reproduced in QEMU (QEMU agetty stayed alive); fix removes the non-canonical `/dev/null` stdin setup and matches systemd getty@.service.
- Real laptop confirmation of the login prompt and console cleanliness is pending.

## Noticed, not touched
- GRUB boot path not boot-tested (I-060).
- 50GB bare-metal partition validation (I-061).
- niri + DMS session (I-053/I-057).
- No persistent log sink / no `.socket` activation (I-065, I-003).

## Don't redo
- Do not modify `/sbin/init` in the target; keep stock systemd bootable and add separate boot entries.
- Do not spawn agetty with stdin `/dev/null` and pipe stdout/stderr; use `StandardInput=tty` + `TTYPath=/dev/tty1` and `agetty --noreset - linux`.
- Do not add `After=elogind.service` (or any daemon dependency) to getty; it must start first.
- Do not put `quiet`/`runix.log_level=warn` on VM test entries that assert info lifecycle lines; the bootloader test appends `runix.log_level=info` last (last occurrence wins).
- Do not use `rustix::process::set_child_subreaper(None)` (clears flag); use `libc::prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)`.
- Do not use `[ -s ]` on cgroupfs/procfs virtual files; read content instead.
- Do not put `<serial>` outside `<devices>` in libvirt XML.
- Do not boot a test VM directly from a base qcow2 that a live domain uses; create an overlay.
- Niri requires hardware EGL (virgl); sway works with `WLR_RENDERER=pixman` on 2D virtio-gpu.
- guestfish: one command per line, no `;` chaining; use `stat`, not `ls -l`.
- Arch `sshd.service` is `Type=notify-reload` and requires `sshdgenkeys.service` for host keys.
- pacman in user-namespace chroot: comment `DownloadUser = alpm`, `CheckSpace`, set `SigLevel = Never` (test image only).
- `dbus-broker-launch` needs journald socket + inherited listener; wrapper clears NOTIFY_SOCKET for systemd-socket-activate and sends READY after chmod 0666.
- Xorg needs `-keeptty -logfile /dev/stderr` when supervised without a tty; `/tmp/.X11-unix` and `/tmp/.ICE-unix` must be 1777.
- In Arch VM boot tests, wait for `eth0` explicitly (`docker0` may appear first) and for non-127.0.0.53 resolv.conf/DNS before running pacman/docker.
- If using udev with the test boot test, append `net.ifnames=0` to cmdline or the interface is renamed from eth0.
