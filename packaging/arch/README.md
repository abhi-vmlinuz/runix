# Arch Linux Packaging

This directory contains a split `PKGBUILD` with two packages:

- `runix`: installs `/usr/bin/runix`, `/usr/bin/runixctl`, man pages, shell completions, empty `/etc/runix/{system,enabled}` directories, and reference Arch glue under `/usr/share/runix/arch/`. Leaves `/sbin/init` untouched.
- `runix-init`: replaces `systemd-sysvcompat` (`provides=('systemd-sysvcompat' 'init')`) without depending on `systemd` itself. On stock Arch, `base` still keeps `systemd` installed for `systemd-udevd`, `libsystemd`, and pacman hooks (listed in `optdepends` alongside `eudev`). Symlinks `/usr/bin/init` (and `/sbin/init` via usr-merge) to `runix`, and `poweroff`, `reboot`, `halt`, and `shutdown` to `runixctl`.

## Building

From this directory:

```sh
makepkg -s
```

Note that `sha256sums=('SKIP')` is a placeholder until the release source tarball checksum is pinned.

## Installing

Side-by-side (keeps stock systemd as `/sbin/init`):

```sh
sudo pacman -U runix-*.pkg.tar.zst
```

As the default PID 1 (no `init=/sbin/runix` needed in GRUB, `systemd-boot`, or `os-prober`):

```sh
sudo pacman -U runix-*.pkg.tar.zst runix-init-*.pkg.tar.zst
```

Before rebooting with `runix-init`, make sure `/etc/runix/enabled/` has the units needed to boot (at minimum `getty-tty1.service`, `dbus.socket`, `dbus-broker.service`, `elogind.service`, `udev.service`, `udev-trigger.service`, `systemd-modules-load.service`, and networking) and that your initramfs uses the `udev` hook instead of `systemd`.

## Rescue fallback

`runix-init` does not remove `/usr/lib/systemd/systemd`. To boot systemd once, press `e` in your bootloader and add:

```
init=/usr/lib/systemd/systemd
```

`telinit` and `runlevel` are intentionally not provided by `runix-init`.
