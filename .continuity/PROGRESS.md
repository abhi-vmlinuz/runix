# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
Merged PR #4 (`fa5c7e6`) into `main`. On `main` with `D-060` (`I-097`: dropped custom `polkit.service` and `accounts-daemon.service` for on-demand D-Bus activation), refreshed `README.md` + new `docs/README.md`, and `D-061` (`runixctl enable --now`, instantiated `@` template enablement, `[Install] Also=`, and closing `I-037` by design) uncommitted. Verified: `./scripts/ci.sh` PASSED (**186 Rust tests**, `clippy -D warnings`, `fmt`, static musl builds, man/completions); Arch `virsh-arch-interactive-test.sh` PASSED (**55 assertions**, `loaded 14 unit(s)`, `dbus activation ok`, `enable --now/template/also ok`, clean poweroff). Real-hardware `p6` confirmed `I-092`, `I-093`, and `I-094`. Closed: `I-001`, `I-007`, `I-037`, `I-065`, `I-090`, `I-091`, `I-092`, `I-093`, `I-094`, `I-097`. Run `sudo ./scripts/patch-runix-on-existing-arch.sh /mnt/archroot` to apply latest binaries and remove `polkit.service`/`accounts-daemon.service` on `p6`.

## Current task
- Goal: keep the runix Arch desktop usable on real hardware and track the next OS-hardening items from DMS doctor.
- In scope (files/dirs): `crates/runix-core/src/units/mod.rs`, `crates/runix/src/{children,event_loop,log,logs,main,supervisor}.rs`, `crates/runix-core/tests/real_units.rs`, `crates/runix/tests/{supervisor,control}.rs`, `crates/runixctl/src/main.rs`, `scripts/arch/*`, `scripts/{build-arch-desktop,install-runix-on-arch,write-arch-image-to-partitions,patch-runix-on-existing-arch,virsh-arch-bootloader-test,virsh-arch-interactive-test,ci}.sh`, `completions/*`, `man/*`, `docs/milestone15.tex`, `.continuity`.
- Out of scope for this completed session: `.timer` units (I-003), DMS doctor/session helper items (I-081), GRUB real boot (I-060), 50GB partition validation (I-061).
- Status: complete; PR #3 merged into `main`.

## Last session
- Done:
  - Added `StandardInput`, `StandardOutput`, `StandardError`, `TTYPath` to the unit IR/parser and implemented tty stdio in `ChildTable::spawn` (`setsid`, open `TTYPath`, `TIOCSCTTY`, `dup2` before privilege drop).
  - Added `RUNIX_LOG_LEVEL`/`runix.log_level=` log levels; generated Arch boot entries use `runix.log_level=warn`.
  - Fixed `getty-tty1.service` to run canonical `agetty --noreset - linux` on `/dev/tty1` with no daemon `After=` dependencies; Docker/containerd units discard stdout/stderr and use quiet daemon log levels.
  - Replaced the QEMU-specific image `network.service` with generic `scripts/arch/runix-network.sh` (USB tether modules + `dhcpcd -B -4 -q -Z 'docker* veth* virbr* br-* dummy*'`).
  - Installed `bash-completion` in the image so root's login shell loads `runix`/`runixctl` completions.
  - Added on-demand unit loading (`ensure_unit_loaded`) and redesigned `runixctl status [UNIT]` (protocol `STATUS <unit>`): overview table + summary + Failed causes; detailed per-unit Last exit and Recent output.
  - Fixed `/var/log/journal` 2755 root:systemd-journal, added `linux-firmware` and `mtools`, and added `runix-sync-boot` + `95-runix-esp-sync.hook` to mirror `/boot` kernel/initramfs onto ARCHESP.
  - Fixed setuid/setgid preservation by extracting the Arch cloud image under fakeroot; fixed default service umask 0022 and `user-runtime-dir.service` `/run/user` 0755; added `uinput` modules-load for keyd.
  - Added `scripts/patch-runix-on-existing-arch.sh` for no-download in-place p6 updates (chown before chmod).
  - Verified: pty stdin test, log-level test, 161 Rust tests, 49/49 interactive VM test, serial getty login with active elogind session and niri tty1 start, UEFI systemd-boot bootloader test (44 PASS lines), real-laptop DMS+niri confirmation.
- Half-finished (files touched, what's missing): none.

## Next up
1. Build a runix-native niri session startup helper for the DMS doctor gaps (I-081): start pipewire/wireplumber, `xdg-desktop-portal` + backend, `gnome-keyring-daemon`, `accounts-daemon`, optionally power-profiles-daemon; configure niri portals.conf; decide NetworkManager vs dhcpcd for DMS network page.
2. Optional boot-time optimization: switch Docker/containerd/sshd (or D-Bus) to `.socket` activation on Arch if desired (`.socket` support landed in D-056).
3. Keep stock systemd boot entry working; test GRUB path (I-060) and 50GB partition validation (I-061) when hardware changes are available.

## Open questions / blockers
- Real laptop confirmation of USB tethering with the generic dhcpcd manager networking and root completions after the latest patch is pending.
- Prebuilt ESP initramfs is the cloud-image one until `mkinitcpio -P` is run on the laptop (I-073); pacman kernel updates now sync to ESP through the hook.
- DMS + niri are confirmed working on the real laptop; `/home/arch/doctor.txt` has 9 warnings recorded in I-081.

## Noticed, not touched
- GRUB boot path not boot-tested (I-060).
- 50GB bare-metal partition validation (I-061).
- DMS doctor optional/gap items (I-081).
- `.timer` units still deferred (I-003).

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
- Do not clear setuid bits by running chown after chmod in permission-restoring scripts; chown first, then chmod.
