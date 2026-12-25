# Progress

_Rewrite this file each session. Don't let it grow forever._

## Last known state
Dev-ready Arch VM works and is committed in e4af7a7. The interactive image boots Arch's own kernel 7.3.8-arch1-1 + initramfs with `init=/sbin/runix`; supervised modules-load/udev/udev-trigger/sysctl/containerd/docker, plus journald/dbus-broker/elogind/polkit/control-socket-perms/network/getty-tty1/sshdgenkeys/sshd. `runix` PID 1 enables all cgroup v2 controllers at startup. `scripts/virsh-arch-interactive-test.sh`: **43/43 PASS**: udev ok, sysctl ip_forward=1 ok, cgroup controllers ok, eth0 DHCP + resolv/DNS ok, `pacman -Sy` ok, install `sl` ok, Docker daemon ok, `docker run --rm hello-world` -> "Hello from Docker!", `runixctl poweroff` -> clean PowerOff. Rust suite: **153 tests pass**; clippy `-D warnings` clean. Login prompt screenshot shows `runix-arch login:`; credentials root/runix and arch/runix. Docs: docs/milestone12.tex/pdf.

Latest remote state: PR #2 merged as 7da259f (origin/main); PR #3 is OPEN (branch feat/arch-dev-ready) with e4af7a7, 1faf424, fa1661d and the man/completions commit.
Docs/completions: man pages `runix(8)`, `runixctl(1)`, `runix.service(5)`; completions for bash, zsh, fish, nushell; `scripts/install-docs.sh` wired into both rootfs builders; `scripts/ci.sh` validates groff/bash/fish/zsh-if-present. `docs/milestone13.tex/pdf` includes the maintenance checklist.
Local offline CI: `scripts/ci.sh` (fmt, clippy -D warnings, cargo test 153, static musl build; `--vm` adds Tier 2/Void Tier 3/Arch interactive VM tests) passes.
DMS/Dux in the live Arch VM: run `curl -fsSL https://install.duxlabs.dev | sh` as `arch` on tty1 (installer refuses root; sha256-verified duxinstall binary from duxlabs-dev/dux-shell); `extra/dux-shell 2.2.1` is also available via pacman. Use `dbus-run-session -- niri` and `spawn-at-startup "dms" "run"` because there is no systemd --user.

## Current task
- Goal: none in flight; dev-ready Arch VM delivered.
- In scope (files/dirs): none.
- Out of scope: none.
- Done when: n/a.
- Status: complete.

## Last session
- Done:
  - Booted Arch's own kernel + initramfs with runix (all modules match).
  - Added modules-load/udev/udev-trigger/sysctl/containerd/docker services and module/sysctl configs; added cgroup controller enablement in `crates/runix/src/cgroups.rs` + unit test.
  - Fixed interactive boot test: wait for eth0 (docker0 was matching), wait for resolv.conf/DNS before pacman; accept initramfs-pre-mounted /sys and /sys/fs/cgroup.
  - Verified 43/43 assertions incl Docker hello-world, 153 Rust tests, clippy -D warnings clean; wrote docs/milestone12.tex/pdf and added .github/workflows/ci.yml.
  - Documented musl NSS caveat in `crates/runix/src/users.rs` and milestone12 doc.
- Half-finished (files touched, what's missing): none.

## Next up
1. Create PR #3 from main (local commits beyond origin/main) and leave it open for user review/merge.
2. Real unprivileged desktop session: login as `arch` on tty1, start niri/sway/XFCE using `pam_elogind` session (I-052); test niri + DankMaterialShell under `dbus-run-session` (I-053).
3. 50 GB bare-metal partition test using Arch's own kernel/initramfs and `init=/sbin/runix`.
4. Remaining open issues: I-001, I-002, I-003, I-004, I-007, I-008, I-009, I-011, I-012, I-024, I-025, I-026, I-032, I-034, I-035, I-036, I-037, I-038, I-042, I-043, I-044, I-045, I-046, I-047, I-048, I-049, I-051 done, I-052, I-053, I-055, I-056.

## Open questions / blockers
- None blocking.

## Noticed, not touched
- Arch initramfs itself runs systemd briefly before switch_root and prints terminal escape sequences to serial; harmless.
- Interactive test now requires network access to Arch mirror and Docker Hub for `pacman -Sy` / `hello-world`.

## Don't redo
- Do not add a background sync agent between systemd and runix directories (D-023).
- Do not put D-Bus/logind into runix PID 1 (D-024/D-025).
- Do not use `rustix::process::set_child_subreaper(None)` (clears flag); use `libc::prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)`.
- Do not use `[ -s ]` on cgroupfs/procfs virtual files; read content instead.
- Do not put `<serial>` outside `<devices>` in libvirt XML.
- Do not boot a test VM directly from a base qcow2 that a live domain uses; create an overlay.
- Niri requires hardware EGL (virgl); sway works with `WLR_RENDERER=pixman` on 2D virtio-gpu.
- guestfish: one command per line, no `;` chaining; use `stat`, not `ls -l`.
- Arch `sshd.service` is `Type=notify-reload` and requires `sshdgenkeys.service` for host keys.
- pacman in user-namespace chroot: comment `DownloadUser = alpm`, `CheckSpace`, set `SigLevel = Never` (test image only).
- `systemd-socket-activate` sends READY too early and creates sockets 0644; wrapper clears NOTIFY_SOCKET and chmods 0666 before sending READY.
- `$NOTIFY_SOCKET` in ExecStart is expanded at parse time; use `$$NOTIFY_SOCKET` for shell runtime expansion.
- In Arch VM boot tests, wait for `eth0` explicitly (`docker0` may appear first) and for non-127.0.0.53 resolv.conf/DNS before running pacman/docker.
- `virsh screenshot` cannot capture virtio-gpu-gl (virgl) scanout; use sway/pixman for QEMU screenshot or in-guest grim for niri.
