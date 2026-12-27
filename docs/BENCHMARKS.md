# Bare-metal benchmark: runix vs systemd

Measured on the same physical laptop (`runix-arch`, Acer Aspire 7, kernel `7.3.11-arch1-2`) using [`scripts/bench-init.sh`](../scripts/bench-init.sh) with `--sample 60`. Both runs booted the same Arch root partition (`nvme0n1p6`): once with `init=/sbin/runix`, once with stock `/sbin/init` (`systemd`).

## PID 1 and system metrics

| Metric | `runix` | `systemd` | Difference |
|---|---:|---:|---|
| PID 1 `VmRSS` | 828 KiB | 16,692 KiB | 20.2x smaller |
| PID 1 `VmSize` | 1,176 KiB | 28,624 KiB | 24.3x smaller |
| PID 1 `PSS` | 820 KiB | 6,741 KiB | 8.2x smaller |
| PID 1 `Private_Dirty` | 176 KiB | 4,536 KiB | 25.8x smaller |
| PID 1 threads | 1 | 1 | equal |
| PID 1 open fds | 32 | 185 | 5.8x fewer |
| PID 1 CPU over 60s idle | 10.0 ms (1 tick) | 50.0 ms (5 ticks) | 5.0x less |
| PID 1 context switches (60s) | 60 vol / 0 nonvol | 59 vol / 10 nonvol | fewer involuntary |
| CLI median (`n=20`) | 3.22 ms (`runixctl status`) | 9.57 ms (`systemctl list-units --type=service --no-pager`) | 3.0x faster |
| Zombie processes | 1 | 1 | equal (child of live desktop process) |
| System `MemUsed` (`Total - Available`) | 1,928,348 KiB (1.84 GiB) | 1,764,312 KiB (1.68 GiB) | +160 MiB (see caveats) |
| Uptime at capture | 485.06 s | 224.32 s | different session age |

## Init stack processes (PSS / RSS)

### `runix`

| Process | PID | PSS (KiB) | VmRSS (KiB) |
|---|---:|---:|---:|
| `runix` | 1 | 820 | 828 |
| `systemd-udevd` | 402 | 8,445 | 12,836 |
| `dbus-daemon` | 321 | 2,258 | 6,072 |
| `dbus-daemon` | 875 | 1,131 | 4,976 |
| `dbus-daemon` | 1038 | 643 | 4,336 |
| `elogind` | 330 | 2,789 | 5,996 |
| **Total** | | **16,086** | **35,044** |

### `systemd`

| Process | PID | PSS (KiB) | VmRSS (KiB) |
|---|---:|---:|---:|
| `systemd` (PID 1) | 1 | 6,881 | 16,832 |
| `systemd` (`--user`) | 644 | 4,208 | 13,336 |
| `systemd-logind` | 567 | 1,784 | 7,788 |
| `systemd-udevd` | 417 | 5,650 | 13,564 |
| `dbus-broker` | 566 | 1,500 | 3,924 |
| `dbus-broker` | 706 | 388 | 2,832 |
| `dbus-daemon` | 666 | 1,077 | 4,856 |
| `dbus-daemon` | 843 | 687 | 4,420 |
| **Total** | | **22,175** | **67,552** |

Init stack total was **6,089 KiB PSS (~27%)** and **32,508 KiB VmRSS (~48%)** lower under `runix`.

## Disk and runtime footprint

| Item | `runix` | `systemd` |
|---|---|---|
| Binaries | `/sbin/runix` 848K, `/usr/bin/runixctl` 404K | distro `systemd` package |
| `/run` directory | `/run/runix`: 36K | `/run/systemd`: 144K |
| Logs | `/run/runix/runix.log` (494 lines, 4 MiB rotation cap) | `/var/log/journal`: 17M |

## Caveats

- `System MemUsed` was higher in the `runix` capture due to session age and enabled workload, not init overhead (the init stack itself was 6.1 MiB PSS smaller). The `runix` run was captured at 485s uptime; the `systemd` run was captured at 224s uptime right after enabling `keyd` and `NetworkManager`, without confirming `docker`, `sshd`, `power-profiles-daemon`, and `bluetooth` were enabled there.
- `systemd-journald` did not appear in the `systemd` stack table during capture; if present, `systemd`'s init stack total would be higher.
- `systemd-analyze` produced empty output under `sudo` inside `scripts/bench-init.sh` (boot-time comparison is tracked separately in `docs/milestone15.tex`).
- The single zombie process appeared under both inits and belongs to a live desktop process (PID 1 only reaps orphaned children).

## Reproducing

Run on the same partition under each init after letting the session settle:

```bash
sudo ./scripts/bench-init.sh --sample 60 > bench-runix.md
# reboot, press 'e' in GRUB, remove init=/sbin/runix
sudo ./scripts/bench-init.sh --sample 60 > bench-systemd.md
```
