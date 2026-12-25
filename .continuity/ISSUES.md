# Issues

_Append-only register of bugs and gaps spotted while working. Never delete an entry: when something is fixed, mark it fixed. `continuity.sh start` prints every open entry, so the next agent knows what is left to patch._

Conventions:
- One entry per issue, numbered sequentially (never renumber or reuse):
  `- [ ] **I-NNN (YYYY-MM-DD)**: short title. Where it shows up, evidence (file:line, command, log line), fix idea if you have one.`
- When fixed, flip `[ ]` to `[x]` and keep the original text:
  `- [x] **I-NNN (fixed YYYY-MM-DD in <commit>)**: ...`
- An entry that no longer matters is closed with the reason, not deleted.

## Open

- [ ] **I-001 (2026-12-25)**: `Type=forking` readiness/exit tracking is still approximate. `crates/runix/src/supervisor.rs` (`on_child_exit` forking branch + `check_cgroups`) reads `PIDFile=` with a 20x10ms retry and polls `cgroup.events` on timer ticks; when no pid is tracked, an empty cgroup is treated as a successful exit because the real exit code cannot be known. Fix idea: use `cgroup.events` plus `PIDFile` presence reporting, or track main pid via cgroup membership when available.

- [ ] **I-002 (2026-12-25)**: Drop-in parse errors report line numbers in the concatenated text (base + drop-ins), not the originating file/line. Evidence: `crates/runix-core/src/units/loader.rs` `UnitLoader::load` concatenates texts before `parse_unit_with_env_file_reader`. Fix idea: parse files with line-offset tracking or a source-map layer.

- [ ] **I-003 (2026-12-25)**: `.socket` activation and `.timer` units are not implemented. `Overview.md` requires neither in the MVP, but real systemd setups (e.g. `dbus.socket`) use them. Evidence: `crates/runix-core/src/units/mod.rs` `UNIT_SUFFIXES` recognizes suffixes, but only `.service` files are parsed. Fix idea: add socket/timer unit types and a watcher subsystem.

- [ ] **I-004 (2026-12-25)**: No getty/login on the Tier 3 Void rootfs image; the live VM console is display-only. Evidence: `scripts/build-rootfs.sh` enabled units are nginx/sshd/chronyd/notify-demo/oneshot; no getty/agetty unit. Fix idea: add a `serial-getty@ttyS0.service` fixture with `Type=simple` + agetty, or a root autologin for interactive testing.

- [x] **I-005 (fixed 2026-12-25 in 80a1098)**: No graphical stack (X11/Wayland/WM) validated yet under runix. Evidence: Void rootfs test only runs daemons; no DRM/graphics packages installed. Fixed by adding DRM modules, seatd, niri (virgl, in-guest grim capture) and sway (pixman, virsh screenshot) to the Void rootfs VM; see docs/milestone6.tex.

- [x] **I-006 (fixed 2026-12-25 in 337563e)**: `Type=notify` readiness has no timeout. Fixed: `[Service] TimeoutStartSec=` parsed (default 90s) and enforced by `Supervisor::check_timers`; `TimeoutStopSec=` overrides `--stop-grace-ms`; expiry kills the unit and applies failure/restart policy.

- [ ] **I-007 (2026-12-25)**: `MAINPID=` in a notify datagram is ignored with a warning if it differs from the spawned pid (`Supervisor::on_notify`). Some notify services fork after sending readiness. Fix idea: reconcile pid tracking with `ChildTable` labels when a different MAINPID is reported.

- [ ] **I-008 (2026-12-25)**: Control `START`/`RESTART` do not start required dependency units; `Requires=` is only checked for missing units. Evidence: `Supervisor::handle_request` (`Request::Start`) checks `missing` but does not recursively start loaded `Requires=` units. Fix idea: compute dependency closure via `UnitGraph` and start in graph order.

- [ ] **I-009 (2026-12-25)**: `SystemCallFilter`, `ProtectSystem`, `CapabilityBoundingSet` and other systemd hardening directives are parsed only as warnings, not enforced. Evidence: `chronyd.service` produces >20 `ignored directive [Service] ...` warnings in Tier 3 boot. Fix idea: implement resource/capability restrictions incrementally (`User=`/`Group=` already supported).

- [x] **I-010 (fixed 2026-12-25 in 337563e)**: `ExecStartPre=`/`ExecStop=` timeouts: now governed by `TimeoutStartSec=`/`TimeoutStopSec=` (with async hook state machine and `stop_all_blocking` at shutdown).

- [ ] **I-011 (2026-12-25)**: Nginx in the Tier 3 rootfs is verified by HTTP marker and `runixctl status`, but graceful reload (`ExecReload=`) and restart (`runixctl restart nginx.service`) are not exercised in the VM. Evidence: `scripts/rootfs-boot-test.sh` never calls `restart` or `ExecReload`.

- [ ] **I-012 (2026-12-25)**: The Tier 3 rootfs image is built into `target/rootfs.qcow2` (gitignored) and is not reproducible from a locked Void snapshot: xbps installs current packages while the rootfs base tarball is pinned to 20250202. Evidence: `scripts/build-rootfs.sh` uses `xbps-install -Sy`. Fix idea: record installed package versions or use a dated repository snapshot.

- [ ] **I-024 (2026-12-25)**: The niri/sway WM demos run as root; an unprivileged compositor session (User=/Group= + video/render/input supplementary groups + seatd socket permissions) is not exercised end to end. Evidence: `units/niri.service` and `units/sway.service` have no `User=`/`Group=`. Fix idea: create a `runix` user, add to video/render/input, run seatd with `-g seat`, and use `User=`/`Group=` in the compositor units.

- [ ] **I-025 (2026-12-25)**: `scripts/runix-niri-capture.sh` waits a fixed `sleep 4` and hardcodes `WAYLAND_DISPLAY=wayland-1` and `XDG_RUNTIME_DIR=/run/user/0`; a slower niri startup or a different socket name would break the niri WM test. Evidence: `scripts/runix-niri-capture.sh` lines with `WAYLAND_DISPLAY=wayland-1` and `sleep 4`; `units/niri.service` sets `NIRI_LOG=info`. Fix idea: read `WAYLAND_DISPLAY` from niri's environment/IPC or retry grim until success.

- [ ] **I-026 (2026-12-25)**: QEMU `virsh screenshot` returns `no surface` for `virtio-vga-gl` GL scanout; the niri test works around it by running `grim` in the guest and base64-encoding the PNG through the captured log. This is a QEMU/GL limitation, not a runix bug, but it means the niri image cannot be inspected via `virsh screenshot` directly. Evidence: `virsh screenshot wm-debug ... -> internal error: unable to execute QEMU command 'screendump': no surface`; `scripts/virsh-wm-test.sh` niri branch decodes base64 lines.

- [ ] **I-032 (2026-12-25)**: PID 1 parks forever on a fatal startup error (`exit_or_park_in_pid1`) instead of attempting a controlled emergency reboot/poweroff; the VM would hang instead of rebooting. Evidence: `crates/runix/src/main.rs::exit_or_park_in_pid1`. Fix idea: on PID 1 fatal error, try `sync()` + `reboot(Restart|PowerOff)` before parking.

- [ ] **I-034 (2026-12-25)**: `Wants=` dependencies are not auto-started. Arch's `sshd.service` has `Wants=sshdgenkeys.service`; the Arch test worked only because `sshdgenkeys.service` was also placed in `/etc/runix/units/` and loaded by `load_all`. In enabled-dir mode you must enable both manually. Evidence: `crates/runix-core/src/units/mod.rs` `UnitSection.wants` and `crates/runix/src/supervisor.rs::advance_starts` only checks `Requires=` and ordering predecessors. Fix idea: enqueue `Wants=` targets (when loaded) before starting the unit, ignoring their failures.

- [ ] **I-035 (2026-12-25)**: `systemd-notify` sends `BARRIER=1` in addition to `READY=1`/`STATUS=`; runix logs it as `notify BARRIER=1` and ignores it (harmless, but noisy). Evidence: Arch test serial log. Fix idea: recognize `BARRIER` silently.

- [ ] **I-036 (2026-12-25)**: The Arch cloud-image test still runs all services as root; no getty/login, no unprivileged user session, no network, and only 4 units are loaded (not the full systemd catalog). Evidence: `scripts/virsh-arch-test.sh` units and `arch-boot-test.sh`. Fix idea: add getty/login, systemd-networkd/dhcpcd, udev, dbus, and an unprivileged Hyprland/niri/sway session.

- [ ] **I-037 (2026-12-25)**: `runix` does not read systemd's `<target>.wants/` / `<target>.requires/` symlink directories or `default.target`; enablement is only `/etc/runix/enabled/`. Evidence: `crates/runix-core/src/units/loader.rs::dropin_files`/`load_units` and `crates/runix/src/supervisor.rs::load_units` only inspect the enabled dir. Fix idea: when the enabled dir is empty (or as an option), enumerate `*.wants/*.service` under the systemd unit dirs for a default target.

- [ ] **I-038 (2026-12-25)**: `runixctl override <unit>` copies only the resolved base unit file into `/etc/runix/system/<unit>.service`; drop-in files (`<unit>.d/*.conf`) stay in their original directories. Evidence: `Supervisor::handle_request` `Request::Override` uses `std::fs::copy(&source, &dest)`. Fix idea: document this clearly or offer copying merged text.

- [x] **I-039 (fixed 2026-12-25 in a87b500)**: XFCE/desktop environment on Arch is not tested yet. Fixed: XFCE 4.20 desktop runs on Arch with runix as PID 1 (Xorg modesetting + software glamor, XFCE as unprivileged `arch`), Artix elogind + libelogind installed, `pam_elogind.so` wired into `/etc/pam.d`, `dbus-broker`, `journald`, `elogind`, `polkit` supervised; `runixctl poweroff`/`reboot` added. `COMPOSITOR=xfce ./scripts/virsh-arch-wm-test.sh` passes 29/29 with a `virsh screenshot` showing the XFCE desktop and terminal with `RUNIX_WM_OK` + `runixctl status`.

- [ ] **I-042 (2026-12-25)**: Arch desktop image has no udev/eudev running; `drm-perms.service` chmods `/dev/dri/card0`, `/dev/dri/renderD128` and `/dev/input/event*` to 0666 as a test workaround. Evidence: `scripts/arch/drm-perms.service`. Fix idea: run `systemd-udevd` or an equivalent device manager with proper rules.

- [ ] **I-043 (2026-12-25)**: Arch desktop image has no getty/login; the compositor is started directly by runix as `User=arch` and `/run/user/1000` is created by a oneshot unit rather than PAM/logind. Evidence: `scripts/arch/user-runtime-dir.service`, `scripts/arch/sway.service`, `scripts/arch/niri.service`. Fix idea: Phase 2 XFCE/login stack (getty + elogind/PAM + `pam_elogind.so`).

- [ ] **I-044 (2026-12-25)**: `dbus-broker-launch` requires an inherited listening socket (systemd `.socket` activation); the desktop image wraps it in `systemd-socket-activate` because runix has no `.socket` support yet. Evidence: `scripts/arch/dbus-broker.service`, log `No listener socket inherited` without the wrapper. Fix idea: implement `.socket` units or start dbus-daemon instead.

- [ ] **I-045 (2026-12-25)**: The Arch desktop build chroot disables pacman signature checking (`SigLevel = Never`) and download sandbox (`DownloadUser = alpm` commented) and `CheckSpace` because of user-namespace/chroot constraints. Evidence: `scripts/build-arch-desktop.sh` pacman.conf edits. Test image only; not signature-verified packages.

- [ ] **I-046 (2026-12-25)**: `scripts/arch/runix-niri-capture.sh` assumes `WAYLAND_DISPLAY=wayland-1` and sleeps 5s before `grim`; a slower niri start or different socket name would break niri capture (same class as I-025 for Void).

- [ ] **I-047 (2026-12-25)**: XFCE runs as unprivileged `arch`, but Xorg itself is started as root by `xorg.service`, and there is no getty/login session through PAM yet; `polkit-gnome` logs `Unable to determine the session we are in: No session for pid ...`. `pam_elogind.so` is installed and configured in `/etc/pam.d`, and `org.freedesktop.login1` is owned by elogind on the system bus (`loginctl list-seats` shows seat0). Evidence: `scripts/arch/xorg.service`, `scripts/arch/xfce.service`, `scripts/arch/session-check.service`. Fix idea: add getty/agetty autologin (or lightdm) and let pam_elogind register a real session, then run `startx`/`Xorg` as the archived user.

- [ ] **I-048 (2026-12-25)**: `xfce4-session` logs `Failed to execute child process "/usr/bin/pm-is-supported"` because `pm-utils` is gone from Arch. Harmless warning; could be silenced by providing a compatible script or a newer package if one exists.

- [ ] **I-049 (2026-12-25)**: `dbus-broker` in the Arch images is run via a wrapper around `systemd-socket-activate` (because runix has no `.socket` units) plus `systemd-journald` as a supervised service; both are workarounds until `.socket` activation exists.

- [x] **I-051 (fixed 2026-12-25 in 43f68a9)**: Arch images had no `/etc/hostname`, so the getty login prompt showed `(none) login:`. Fixed: `build-arch-desktop.sh` writes `/etc/hostname` and `getty-tty1.service` sets `/proc/sys/kernel/hostname` to `runix-arch` before agetty; verified prompt `runix-arch login:` in `target/runix-arch-login.png`.

- [ ] **I-052 (2026-12-25)**: The automated XFCE test runs Xorg as root (`xorg.service`) and only XFCE as the unprivileged `arch` user; starting Xorg unprivileged from a real PAM login session (`pam_elogind` + `startxfce4`/`startx`) is not verified yet, though the interactive image now provides getty/login and `Xorg.wrap` is setuid. Evidence: `scripts/arch/xfce.service`, `scripts/arch/xorg.service`, `scripts/virsh-arch-interactive-test.sh`.

- [ ] **I-053 (2026-12-25)**: niri + DankMaterialShell (DMS) session on Arch is not yet tested. DMS needs a session D-Bus (`dbus-run-session`), PipeWire/WirePlumber, xdg-desktop-portal backends and a polkit agent; `quickshell 0.3.2` is in Arch `extra`, DMS itself is not in official repos (AUR). Evidence: Arch package API queries; `scripts/virsh-arch-wm-test.sh` tests bare niri/sway/XFCE, not DMS. Fix idea: add a niri+DMS image mode or session startup script, wrap niri in `dbus-run-session`, and verify via in-guest `grim` capture.

- [ ] **I-055 (2026-12-25)**: The XFCE/sway/niri Arch images still use `drm-perms.service` `chmod 0666` workaround and do not enable the new udev/modules-load/sysctl services; only the interactive/dev image enables them. Evidence: `scripts/build-arch-desktop.sh` enabled lists. Fix idea: enable udev/modules-load/sysctl for all Arch desktop images and drop `drm-perms.service`.

- [x] **I-056 (fixed 2026-12-25 in f69ed4b)**: `.github/workflows/ci.yml` was added but has not been executed on GitHub; `ship` is a release pipeline tool, not a CI test runner. Fixed by removing the workflow because GitHub Actions fails on this account due to GitHub billing; `scripts/ci.sh` is the canonical local CI. Evidence: commit f69ed4b, `scripts/ci.sh`, D-034.

- [ ] **I-057 (2026-12-25)**: DMS/Dux Shell + niri has not been installed and rendered inside the runix Arch VM yet. Installer `curl -fsSL https://install.duxlabs.dev | sh` (refuses root, downloads sha256-verified `duxinstall-amd64.gz` from `duxlabs-dev/dux-shell`) and `extra/dux-shell 2.2.1` exist; systemd `--user` steps will fail without a user systemd instance. Evidence: fetched installer script and README; no VM run yet. Fix idea: run the installer as `arch` in a VM, start `dbus-run-session -- niri` with `spawn-at-startup "dms" "run"`, capture via grim.

- [ ] **I-058 (2026-12-25)**: The zsh and nushell completion files (`completions/zsh/_runix`, `_runixctl`, `completions/nushell/*.nu`) have not been executed because zsh and nushell are not installed in this build environment; bash and fish were validated. Evidence: `scripts/ci.sh` runs `zsh -n` only if `zsh` exists. Fix idea: install zsh/nushell on a dev host or CI and add them to the completion check.

- [ ] **I-060 (2026-12-25)**: GRUB boot entry generation by `install-runix-on-arch.sh` (target `/etc/grub.d/41_runix` + printed Fedora `40_custom` snippet) has been created but not boot-tested; the real-bootloader VM test verified UEFI systemd-boot. Evidence: `scripts/virsh-arch-bootloader-test.sh`. Fix idea: add a BIOS/GRUB VM test or test on the real 50GB Arch partition.

- [ ] **I-061 (2026-12-25)**: Bare-metal 50GB partition validation has not been performed yet; images tested only in KVM. The Fedora host disk has `nvme0n1p4` (btrfs Void, 26% used, 133.4G free) which can be shrunk to create an Arch partition. Evidence: user `lsblk` output. Fix idea: follow docs/milestone14.tex section on btrfs shrink + archinstall + installer.

- [x] **I-074 (fixed 2026-12-26 in this commit)**: `sudo mkinitcpio -P` as `arch` failed with `sudo: /usr/bin/sudo must be owned by uid 0 and have the setuid bit set`. Root cause: non-root `guestfish | tar` extraction stripped setuid/setgid bits from cloud-image files (sudo, su, passwd, mount, umount, chsh, chfn, gpasswd, newgrp, chage, ksu, unix_chkpwd, wall, write, ssh-keysign, dbus-daemon-launch-helper). Fixed by extracting under fakeroot in `scripts/build-arch-desktop.sh`; verified image `/usr/bin/sudo` is 4755 root:root and in-VM `su -s /bin/sh arch -c 'sudo -n true'` succeeds.

- [x] **I-075 (fixed 2026-12-26 in this commit)**: `keyd.service` failed immediately (`runix: error: keyd.service: failed`) because `/dev/uinput` did not exist; the `uinput` kernel module was never loaded. Running keyd in a chroot without /dev/uinput printed `open uinput: No such file or directory` (exit 255). Fixed by adding `uinput` to `scripts/arch/modules-dev.conf` and writing `/etc/modules-load.d/runix-uinput.conf` in the installer; the VM test asserts `/dev/uinput` is a character device.

- [x] **I-076 (fixed 2026-12-26 in this commit)**: At `runix.log_level=warn` (used by generated Arch boot entries), a service's captured stderr was suppressed and service failure logs only said `runix: error: <unit>: failed` without exit code or last output, which made keyd's `open uinput: No such file or directory` invisible. Fixed: `LogRegistry` retains the last 20 output lines per unit (512 bytes max per line, cleared on start); on main-process failure the supervisor drains log pipes and logs `error: <unit>: main process exited with code N` plus `error: <unit>: last output: <line>` before the existing `failed` line. Host supervisor test `services_run_with_default_umask_0022` and the updated failure assertions cover it.

- [x] **I-077 (fixed 2026-12-26 in this commit)**: Login session creation failed under runix, leaving `XDG_RUNTIME_DIR` unset and `/run/user/1000` missing, which made niri appear stuck after login. Root cause: runix children inherited PID 1's umask `0000`, so `user-runtime-dir.service` created `/run/user` with mode `0777`; elogind refused (`Directory "/run/user" already exists, but has mode 0777 that is too permissive (0755 was requested), refusing`) and `pam_elogind(login:session)` failed with `File exists`. Fixed by setting `libc::umask(0o022)` in `ChildTable::spawn` before exec and explicitly `chmod 0755 /run/user` in `user-runtime-dir.service` (image and installer). Verified by serial getty login: `XDG_RUNTIME_DIR=[/run/user/1000]`, `/run/user` 0755, 1 session listed, and niri 26.04 starts on tty1 as arch (renderD128/card0, wayland-1, IPC socket).

- [x] **I-078 (fixed 2026-12-26 in this commit)**: After a kernel upgrade, the pacman boot-sync hook logged `mount: /run/runix-esp: unknown filesystem type 'vfat'` and skipped copying the new kernel/initramfs to ARCHESP. Root cause: the running old kernel's modules (including vfat) were removed by the kernel package upgrade, so mounting the FAT ESP failed. Fixed by rewriting `scripts/arch/runix-sync-boot.sh` to write directly to the ESP with mtools (`mcopy -o -i <device> <file> ::/<name>`) when `mcopy` exists, falling back to a vfat mount; added `mtools` to the image package list. Verified by the interactive VM test creating a 128MB vfat image labelled ARCHESP, running the sync script through mtools before mounting, then comparing copied files with `/boot` (`INTERACTIVE_TEST: boot sync ok`).

- [x] **I-069 (fixed 2026-12-26 in this commit)**: `runixctl enable keyd` succeeded but `runixctl start keyd` reported the unit was not found because only units enabled at startup were loaded into `Supervisor`. Fixed by loading installed-but-unloaded units on demand in `Supervisor::ensure_unit_loaded` for `start`/`stop`/`restart`/`status <unit>`/`enable` (recursively loading existing `Requires=`/`Wants=` dependencies and rebuilding the graph); verified by host `control.rs` test and in-VM creation/start of `console-probe.service`.

- [x] **I-070 (fixed 2026-12-26 in this commit)**: `runixctl status <unit>` was rejected with `STATUS takes no arguments`; only an overview existed. Fixed by adding protocol `Request::StatusUnit` (`STATUS <unit>`) and detailed per-unit output (state, pid, type, exec, unit-file, enabled, user/group, standard streams, tty path, restart policy, consecutive restarts, cgroup, dependency lists); `runixctl status [UNIT]` wired in CLI, completions and man page; verified by host and VM tests.

- [x] **I-071 (fixed 2026-12-26 in this commit)**: pacman warned `directory permissions differ on /var/log/journal/ filesystem: 755 package: 2755` during systemd upgrades. Root cause: non-root `guestfish | tar` extraction dropped the setgid bit/group; image had 755 root:root instead of 2755 root:systemd-journal. Fixed in `scripts/build-arch-desktop.sh` and `scripts/virsh-arch-bootloader-test.sh`; verified in VM (`journal dir: 2755 root:systemd-journal`).

- [x] **I-072 (fixed 2026-12-26 in this commit)**: `mkinitcpio` warned `Possibly missing firmware for module: 'i915'`, `'xe'`, `'nouveau'` because the image lacked `linux-firmware`. Fixed by installing `linux-firmware` in the Arch image; firmware files for i915, xe and nvidia/nouveau paths now exist under `/usr/lib/firmware`. Also added `scripts/arch/runix-sync-boot.sh` + `/etc/pacman.d/hooks/95-runix-esp-sync.hook` so kernel/initramfs updates on the root filesystem are copied to the `ARCHESP` partition used by systemd-boot; verified with a vfat loop image in the VM (`boot sync ok`).

- [ ] **I-073 (2026-12-26)**: The prebuilt `target/arch/boot/initramfs-linux.img` (and the copy placed on the ESP by `write-arch-image-to-partitions.sh`) was generated by the Arch cloud image before `linux-firmware` was added, so it does not yet contain GPU/Wi-Fi firmware and still has all DRM modules. After booting the rewritten image on the laptop, run `sudo mkinitcpio -P` once to regenerate the initramfs with autodetected hardware and firmware; the new pacman hook (`/usr/local/bin/runix-sync-boot`) copies it to the ESP. Fix idea for the image build: generate the initramfs on the target hardware (or with a controlled config) during first boot.

- [x] **I-063 (fixed 2026-12-26 in this commit)**: Interactive console getty was unusable on real hardware: `getty-tty1.service` printed `runix-arch login:` then exited with code 0 in a loop (Restart=always), and typing `root` never reached a password prompt. Root cause: runix spawned service main processes with stdin `/dev/null` and pipe stdout/stderr, so agetty did not get a real controlling tty; the unit also waited on `After=elogind.service` (and therefore dbus-broker/journald). Fixed by implementing `StandardInput=tty`/`StandardOutput=`/`StandardError=`/`TTYPath=` in runix-core + runix, switching `scripts/arch/getty-tty1.service` to `TTYPath=/dev/tty1`, `agetty --noreset - linux`, no daemon `After=`, and `Before=` heavy daemons; verified by pty integration test, 43/43 interactive VM test with 0 getty restarts, and a real `virsh send-key` root/runix login on tty1.

- [x] **I-064 (fixed 2026-12-26 in this commit)**: On hardware without a real ttyS0, `/dev/console` is tty0/tty1 and runix's own lifecycle logs plus Docker/containerd logs flooded the login console; `agetty --noclear` also left stale output. Fixed by adding `RUNIX_LOG_LEVEL`/`runix.log_level=` (Arch boot entries use `warn`), setting `StandardOutput=null`/`StandardError=null` + quiet log levels in docker/containerd units, and dropping `--noclear` so agetty clears the VT before the prompt. Verified: warn boot has 18 warning lines, VGA OCR clean `runix-arch login:`; 0 docker log lines in interactive serial log.

- [ ] **I-065 (2026-12-26)**: `runix.log_level=warn` (used by generated Arch boot entries) suppresses info and forwarded service output rather than storing it somewhere; runix still has no persistent log sink (no binary journal, no log file). Evidence: `crates/runix/src/log.rs` `service()` returns early when level is below INFO; `VISION.md` says log rotation is external. Fix idea: add an optional log file or journald socket sink so suppressed lines can be inspected after login without flooding tty1. Also `.socket` activation remains unimplemented (I-003/D-027), so Docker/containerd/sshd are still auto-started quietly in the background rather than on first use.

- [x] **I-066 (fixed 2026-12-26 in this commit)**: On real hardware, `ip -4 addr` showed only `lo` and `docker0`; the USB-tethered phone had no DHCP address. Root cause: the interactive image's `scripts/arch/network.service` was QEMU-specific (`modprobe virtio_net`, wait for `eth0`, `dhcpcd ... eth0`). Fixed by adding `scripts/arch/runix-network.sh` (modprobe usbnet/rndis_host/cdc_ether/cdc_ncm/cdc_mbim, then `dhcpcd -B -4 -q -Z 'docker* veth* virbr* br-* dummy*'` in manager mode for all Ethernet interfaces including hotplug) and installing the same unit/script from both `build-arch-desktop.sh` and `install-runix-on-arch.sh`. Verified in the interactive VM test (`inet 10.0.2.15/24 ... eth0`, DNS/pacman/docker pass; dhcpcd logged "no valid interfaces found" before eth0 appeared and still configured eth0, showing hotplug discovery works).

- [x] **I-067 (fixed 2026-12-26 in this commit)**: Root's login shell had no `runix`/`runixctl` bash completions. Root cause: completion files were installed, but the image lacked the `bash-completion` package, so `/usr/share/bash-completion/bash_completion` and `/etc/bash.bashrc`'s loader were absent. Fixed by adding `bash-completion` to the image packages and a hint in `install-runix-on-arch.sh`. Verified inside the VM: `bash -lic` loads `_completion_loader`, and `complete -p runixctl`/`complete -p runix` print `complete -F _runixctl runixctl` and `complete -F _runix runix`.

- [x] **I-068 (fixed 2026-12-26 in this commit)**: On the real laptop, five lines `runix: warning: <unit>.service: waiting for READY=1 on NOTIFY_SOCKET` were appended to the `runix-arch login:` prompt line (because agetty's prompt has no newline), making it look like the prompt had not appeared until Enter was pressed. Root cause: a normal notify wait was logged at `warn` level and printed after getty had drawn its prompt. Fixed by changing that message to `log::info`; at `runix.log_level=warn` the boot serial log now contains only the 12 pre-getty parser warnings and the VGA OCR is exactly `Arch Linux 7.3.8-arch1-1 (tty)` + `runix-arch login:`.

- [ ] **I-062 (2026-12-25)**: Full disk boot to getty in the nested OVMF/systemd-boot Arch VM measured ~11s (first runix line at 10.85s; event loop at 10.91s; getty at 11.02s) versus the ~1.5s kernel-to-initramfs figure. Dominated by OVMF firmware, systemd-boot timeout (now 2s), Arch's 53MB mkinitcpio initramfs, and 18 services incl. Docker. Possible optimizations: loader timeout 0/1, disable docker/containerd/sshd autostart, custom lean initramfs.

## Fixed

- [x] **I-013 (fixed 2026-12-25 in 99dfc63)**: Services inherited the runix process environment instead of a clean one. Evidence: M3 review; `ChildTable::spawn` used `cmd.envs(...)` without `env_clear()`. Fixed with `env_clear()` + `DEFAULT_SERVICE_PATH` + unit env.

- [x] **I-014 (fixed 2026-12-25 in 99dfc63)**: `User=`/`Group=` did not apply supplementary groups. Evidence: M3 review; `CommandExt::uid/gid` only. Fixed with `Identity { uid, gid, groups }` + `setgroups` in `pre_exec`.

- [x] **I-015 (fixed 2026-12-25 in 99dfc63)**: `Type=oneshot` only ran the first of multiple `ExecStart=` lines. Evidence: M3 review; `exec_start.first()` with warning. Fixed with `pending_exec: VecDeque<ExecCommand>`.

- [x] **I-016 (fixed 2026-12-25 in 99dfc63)**: `Type=notify` was treated as `simple` and never waited for ready. Evidence: M3 code path. Fixed in M4 with per-unit `NOTIFY_SOCKET` and `Starting -> Running` on `READY=1`.

- [x] **I-017 (fixed 2026-12-25 in 99dfc63)**: Drop-in directories were not supported. Evidence: M2 review. Fixed in M5 with `UnitLoader::dropin_files` and concatenation before parsing.

- [x] **I-018 (fixed 2026-12-25 in 99dfc63)**: Start limit burst/interval were hardcoded. Evidence: M3 review. Fixed with `[Unit] StartLimitBurst=` and `StartLimitIntervalSec=`.

- [x] **I-019 (fixed 2026-12-25 in 99dfc63)**: `ExecStartPre=`/`ExecStop=` output bypassed unit log capture. Evidence: M3 review; they used `capture_output: false`. Fixed with `run_hook` + `HookPipe` + `ChildTable::try_wait`.

- [x] **I-020 (fixed 2026-12-25 in 99dfc63)**: `PR_SET_CHILD_SUBREAPER` used `rustix::process::set_child_subreaper(None)` which passed 0 and cleared the flag. Evidence: host subreaper test showed orphan reparented elsewhere; rustix 1.1.7 source. Fixed with `libc::prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)`.

- [x] **I-021 (fixed 2026-12-25 in 99dfc63)**: libvirt serial device was silently dropped because `<serial>` was outside `<devices>`. Evidence: Tier 2 VM had no serial log. Fixed XML nesting.

- [x] **I-022 (fixed 2026-12-25 in 99dfc63)**: `[ -s cgroup.procs ]` was always false (cgroupfs `st_size = 0`) in `scripts/boot-test.sh`. Fixed by reading content with `cat` and checking `[ -n "$CGROUP_PIDS" ]`.

- [x] **I-023 (fixed 2026-12-25 in 99dfc63)**: Fatal-error paths (`dependency cycle`, `unknown unit`) leaked empty `runix-<pid>` cgroup dirs. Fixed by loading units before cgroup detection and cleanup on supervisor creation failure, plus EBUSY retry on cgroup removal.

- [x] **I-027 (fixed 2026-12-25 in 337563e)**: PID 1 error paths returned `ExitCode::from(1)` from `main`, causing kernel panic "Attempted to kill init". Fixed by `exit_or_park_in_pid1` (log + park forever in PID 1).

- [x] **I-028 (fixed 2026-12-25 in 337563e)**: Blocking control socket handler (`handle_connection` with 5s socket timeouts) could stall the single-threaded event loop when a client connected and sent nothing. Fixed with non-blocking `ControlConnections` in epoll (tokens from 10_000_000, 5s deadline, 4096-byte limit, EPOLLOUT for partial writes).

- [x] **I-029 (fixed 2026-12-25 in 337563e)**: `ExecStartPre=`/`ExecStop=` blocked the event loop while running (up to 10s). Fixed with asynchronous hook state (`pre_pid`, `stop_exec_pid`, stop phases `ExecStop -> Terminate -> Kill`) and captured hook logs through the unit prefix.

- [x] **I-030 (fixed 2026-12-25 in 337563e)**: Units started in graph order without waiting for `After=` predecessors to finish activating or propagating `Requires=` failures. Fixed with `pending_starts`, `predecessors`, `activation_blocks`, and `advance_starts`; tests `dependency_activation_waits_for_predecessors_and_propagates_requires_failure`, `async_pre_hook_does_not_block_other_services`, `start_timeout_kills_notify_service_that_never_signals_ready`, `timeout_stop_sec_overrides_cli_grace`, and `stalled_and_oversized_control_clients_do_not_block_other_requests` were added.

- [x] **I-033 (fixed 2026-12-25 in 57a6400)**: No systemd-native distro had been booted with runix. Fixed: official Arch Linux cloud image boots with `init=/sbin/runix`, running Arch's own `sshdgenkeys.service` then `sshd.service` (Type=notify-reload mapped to Notify), plus `systemd-notify` and oneshot demo units; `scripts/virsh-arch-test.sh` verifies 25/25 assertions and clean poweroff.

- [x] **I-040 (fixed 2026-12-25 in this commit)**: Default unit search paths did not include systemd directories, so Arch package units had to be copied into `/etc/runix/units`. Fixed in this commit: native namespace `/etc/runix/system` (+ `/run/runix/system`, `/usr/lib/runix/system`) followed by read-only systemd dirs `/etc/systemd/system`, `/run/systemd/system`, `/usr/lib/systemd/system`; added mask support and `runixctl cat/override`; Arch VM test now loads `sshd.service`/`sshdgenkeys.service` directly from `/usr/lib/systemd/system` via enabled symlinks and passes 25/25.

- [x] **I-041 (fixed 2026-12-25 in ad8e97b)**: Arch desktop Phase 1 (Wayland + seatd as unprivileged user) not yet validated. Fixed: `scripts/build-arch-desktop.sh` + `scripts/virsh-arch-wm-test.sh`; sway with pixman on 2D virtio-gpu captured via `virsh screenshot` + OCR (`RUNIX_WM_OK`), and niri with virgl captured in-guest via `grim`; both 28/28 assertions, unprivileged `arch` (uid 1000) in `seatd` logs, `/run/user/1000` mode 0700, `dbus-broker` supervised, `runixctl status` works in the compositor terminal.

- [x] **I-050 (fixed 2026-12-25 in afe5161)**: No interactive console login, network or package installation in the Arch VM. Fixed: `getty-tty1.service` (agetty on tty1), `network.service` (dhcpcd on QEMU user networking after loading virtio_net/net_failover/failover), test passwords `root:runix`/`arch:runix`, and `scripts/virsh-arch-interactive-test.sh` (31/31 PASS: runtime dir 0700, DHCP 10.0.2.15, `pacman -Sy`, installing `sl`, `runixctl poweroff`, clean poweroff).

- [x] **I-054 (fixed 2026-12-25 in e4af7a7)**: Dev-ready Arch VM had no udev/modules-load/sysctl services, cgroup controllers were not enabled, and Docker/K8s were untested. Fixed: Arch's own kernel/initramfs, udev/modules-load/udev-trigger/sysctl services, `enable_controllers_in` in `cgroups.rs`, containerd/docker services and package; interactive test 43/43 PASS including `docker run hello-world` and package install.

- [x] **I-059 (fixed 2026-12-25 in this commit)**: No installer script / no real-bootloader disk-boot verification. Fixed: `scripts/install-runix-on-arch.sh` + `scripts/virsh-arch-bootloader-test.sh`; UEFI OVMF + systemd-boot disk boot passes all in-guest checks and normal login prompt screenshot.
