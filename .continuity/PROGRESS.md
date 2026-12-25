# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
Interactive Arch console fixed on branch `feat/arch-dev-ready` (PR #3, still OPEN). `runix` now supports `StandardInput=`/`StandardOutput=`/`StandardError=`/`TTYPath=` (runix-core parser + `children.rs` pre-exec session/tty setup), `RUNIX_LOG_LEVEL` and kernel `runix.log_level=` console log levels (`crates/runix/src/log.rs`), and `scripts/arch/getty-tty1.service` now runs the canonical `agetty --noreset - linux` on `/dev/tty1` in its own session with no `After=` dependency on elogind/D-Bus/journald; it is the first unit dispatched. Docker/containerd units discard stdout/stderr and use quiet daemon log levels. Generated Arch boot entries use `quiet loglevel=0 runix.log_level=warn` (kernel and info/service console noise hidden). Verified: `scripts/ci.sh` passes (161 Rust tests); `scripts/virsh-arch-interactive-test.sh` 49/49 PASS with 0 getty restarts, 0 Docker log lines on serial, DHCP on eth0 via generic dhcpcd manager mode, root bash completions, dynamic on-demand unit start + detailed per-unit status, `/var/log/journal` 2755 root:systemd-journal, and ARCHESP boot sync via loop vfat image; real `virsh send-key` login as `root`/`runix` on tty1 reached a shell (`uid=0(root)`); `scripts/virsh-arch-bootloader-test.sh` UEFI systemd-boot test PASSED (44 PASS lines); post-menu boot to getty ~4.9s (first runix line 4.85s, getty 4.90s, event loop 4.93s; nearly all of the delay before the first runix line is kernel + Arch's stock 53MB initramfs); warn-level boot has only 12 pre-getty parser warnings and VGA OCR is clean `runix-arch login:`. `linux-firmware` is installed in the image (453 MB rootfs) and the ESP sync/pacman hook is installed.

## Current task
- Goal: make the interactive console login prompt immediate and usable on real hardware, with heavy services quiet in the background.
- In scope (files/dirs): `crates/runix-core/src/units/mod.rs`, `crates/runix/src/{children,event_loop,log,main,supervisor}.rs`, `crates/runix-core/tests/real_units.rs`, `crates/runix/tests/supervisor.rs`, `scripts/arch/{getty-tty1,docker,containerd,network}.service`, `scripts/arch/runix-network.sh`, `scripts/arch/interactive-boot-test.sh`, `scripts/{build-arch-desktop,install-runix-on-arch,write-arch-image-to-partitions,virsh-arch-bootloader-test,virsh-arch-interactive-test,ci}.sh`, `man/runix*.5`, `man/runix.8`, `docs/milestone15.tex`, `.continuity`.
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
  - Replaced the QEMU-specific image `network.service` with generic `scripts/arch/runix-network.sh` (modprobe USB tether modules + `dhcpcd -B -4 -q -Z 'docker* veth* virbr* br-* dummy*'` manager mode) and installed it from both build and installer scripts.
  - Installed `bash-completion` in the Arch image so root's login shell loads `runix`/`runixctl` completions; added an installer hint if missing.
  - Changed `waiting for READY=1 on NOTIFY_SOCKET` from warning to info so warn-level console output ends before getty clears the screen.
  - Added on-demand unit loading (`ensure_unit_loaded`) and per-unit `runixctl status UNIT` (protocol `STATUS <unit>`), restored `/var/log/journal` 2755 root:systemd-journal, added `linux-firmware`, and added `runix-sync-boot` + `95-runix-esp-sync.hook` to mirror kernel/initramfs from rootfs `/boot` onto the ARCHESP partition.
  - Fixed setuid/setgid preservation by extracting the Arch cloud image under fakeroot (sudo was failing with `must be owned by uid 0 and have the setuid bit set`); added `uinput` to modules-load so `/dev/uinput` exists for keyd.
  - Fixed default service umask to 0022 (elogind session creation and `XDG_RUNTIME_DIR=/run/user/1000` now work), made ESP sync use mtools `mcopy`, and added service failure exit-reason + last-output diagnostics.
  - Redesigned status overview (table + summary + Failed causes) and per-unit status (including Last exit and Recent output); fixed patch script to chown before chmod so setuid restoration actually sticks.
  - Verified pty stdin test, log-level test, 161 Rust tests, 49/49 interactive VM test (DHCP, completions, dynamic unit/status, journal perms, boot sync via mtools, sudo setuid, /dev/uinput), serial getty login with active elogind session and niri tty1 start, and UEFI systemd-boot bootloader test (44 PASS lines).
- Half-finished (files touched, what's missing): none. Changes need to be committed/pushed in this session.

## Next up
1. User rewrites p6/p5 with the rebuilt image (`sudo ./scripts/write-arch-image-to-partitions.sh /dev/nvme0n1p6 /dev/nvme0n1p5`), then on first boot runs `sudo mkinitcpio -P` once so the initramfs is rebuilt with the laptop's hardware + newly installed firmware and synced to ARCHESP; retest login prompt, USB tethering, completions, `sudo`, `runixctl status <unit>`, and keyd after installing it (`modprobe uinput` / modules-load already provided).
2. Optional boot-time optimization: build a leaner initramfs on the target or implement `.socket` activation (D-027) to make Docker/containerd really on-demand; both are outside this fix.
3. Merge PR #3 when the user approves.

## Open questions / blockers
- The exact hardware-only getty loop was not reproduced in QEMU (QEMU agetty stayed alive); fix removes the non-canonical `/dev/null` stdin setup and matches systemd getty@.service.
- DMS + niri confirmed working on the real laptop (user screenshot); `/home/arch/doctor.txt` read via udisks (p6) and its 9 warnings recorded as I-081.
- Real laptop confirmation of the login prompt, USB tethering and root completions is pending.
- Exact hardware-only getty loop was not reproduced in QEMU; real tty1 login works in the VM.
- Prebuilt ESP initramfs is still the cloud-image one until `mkinitcpio -P` is run on the laptop (I-073).
- Service failure logs at warn level lack exit code/stderr (I-076).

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
