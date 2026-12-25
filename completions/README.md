# Shell completions

Completions for `runix` and `runixctl` are provided for:

- **bash** (`completions/bash/runix`, `completions/bash/runixctl`):
  install to `/usr/share/bash-completion/completions/` or `source` them.
- **zsh** (`completions/zsh/_runix`, `completions/zsh/_runixctl`):
  install to a directory in `$fpath` (e.g. `/usr/share/zsh/site-functions/`).
- **fish** (`completions/fish/runix.fish`, `completions/fish/runixctl.fish`):
  install to `/usr/share/fish/vendor_completions.d/`.
- **nushell** (`completions/nushell/runix.nu`, `completions/nushell/runixctl.nu`):
  best-effort external completer closures; source one from your `config.nu`.

`scripts/install-docs.sh <destdir>` installs the completions and man pages into
the standard paths under `<destdir>`, and both `scripts/build-rootfs.sh` and
`scripts/build-arch-desktop.sh` call it so VM images include them.
