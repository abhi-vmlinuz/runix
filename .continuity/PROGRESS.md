# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
Installer and real-bootloader test complete (commit after d826701 in this session; push to PR #3 branch feat/arch-dev-ready). `scripts/install-runix-on-arch.sh` idempotently installs runix binaries/docs/units/enabled symlinks into `/` or mounted target, keeps `/sbin/init` untouched, and generates separate `init=/sbin/runix` entries for systemd-boot and GRUB. `scripts/virsh-arch-bootloader-test.sh` builds a GPT disk with vfat ESP + ext4 root and boots it via OVMF UEFI + systemd-boot (no direct kernel boot): 43 in-guest assertions PASS (18 units, udev, sysctl, cgroups, DHCP/DNS, pacman, Docker hello-world, getty, runixctl poweroff) and a second normal-entry boot reached `runix-arch login:` (`target/runix-arch-bootloader-login.png`). Rust suite 153 tests; clippy clean; `scripts/ci.sh` passes.

Host disk state (for next step): Fedora on nvme0n1 with GRUB; `nvme0n1p4` is btrfs Void (26% used, 133.4G free) and can be shrunk to create a new Arch partition; GRUB is independent of init system and can boot stock systemd Arch or runix via `init=/sbin/runix` entry.

## Current task
- Goal: installer + real-bootloader verification.
- In scope (files/dirs): `scripts/install-runix-on-arch.sh`, `scripts/virsh-arch-bootloader-test.sh`, `docs/milestone14.tex`, `.continuity`.
- Out of scope: destructive host partition changes (user will perform with creds).
- Done when: installer implemented and disk boot tested via real bootloader.
- Status: complete.

## Last session
- Done:
  - Implemented `scripts/install-runix-on-arch.sh` with idempotent install of binaries, docs/completions, native units, enabled symlinks, bootloader entries (systemd-boot + GRUB snippet), /sbin/init untouched, env knobs.
  - Implemented `scripts/virsh-arch-bootloader-test.sh`; built GPT disk with systemd-boot ESP + ext4 root from fresh Arch rootfs; ran installer; booted with OVMF UEFI (no direct kernel boot).
  - Fixed installer default `rootflags` detection when target is a directory (explicit `RUNIX_ROOTFLAGS=""` override), generic dhcpcd interface handling, missing NIC in test XML, and udev renaming eth0 (test entry uses `net.ifnames=0`).
  - Verified 43 in-guest assertions PASS + normal boot login screenshot; wrote docs/milestone14.tex/pdf.
- Half-finished (files touched, what's missing): none.

## Next up
1. Apply the updated runix binary/image to the real Arch partition (the user already booted it once; timer tick spam is fixed in the new interactive image) and verify interactive login/Docker/DMS.
2. Real 50GB partition test (no-USB path available: `sudo scripts/write-arch-image-to-partitions.sh /dev/nvme0n1p6 /dev/nvme0n1p5`): shrink `nvme0n1p4` btrfs (Void) by e.g. 50G, create new partition, install Arch via archinstall, mount and run `sudo scripts/install-runix-on-arch.sh /mnt`; reboot via Fedora GRUB runix entry.
2. Verify GRUB boot entry path on real hardware and unprivileged desktop login (I-052), niri+DMS (I-053/I-057), and 50GB storage tests.
3. Merge PR #3 when user approves.

## Open questions / blockers
- User needs to perform host partition changes; script and disk-boot path ready.

## Noticed, not touched
- GRUB entry generated but not boot-tested (I-060).
- Real 50GB partition not done yet (I-061).

## Don't redo
- Do not modify `/sbin/init` in the target; keep stock systemd bootable and add separate boot entries.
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
