# runix CLI reference

This document defines the command-line interfaces of both binaries:

- `runix` — the init system and service supervisor (PID 1 or subreaper mode)
- `runixctl` — the control client that talks to a running `runix` over
  `/run/runix/control.sock` (or `--socket PATH`)

Companion documentation:

- `man/runix.8` — `runix` manual page
- `man/runixctl.1` — `runixctl` manual page
- `man/runix.service.5` — supported `.service` unit directives
- `docs/milestone15.tex` — status redesign, console/getty work and Arch image notes
- `completions/` — bash, zsh, fish and nushell completions

## Conventions

- **Shell completions** list loaded units from `runixctl status` plus installed `*.service` files from the runix/systemd unit directories (template units containing `@` are skipped).

- **Unit names** may be written with or without the `.service` suffix.
  `runixctl start keyd` is normalized to `keyd.service`.
- **Control socket** default: `/run/runix/control.sock` in PID 1 mode. In
  subreaper mode the default is `$TMPDIR/runix-<pid>/control.sock` (0700
  directory, 0600 socket).
- **Enabled directory** default: `/etc/runix/enabled` in PID 1 mode. In
  subreaper mode the default is `$TMPDIR/runix-enabled-<pid>`.
- **Time spans** in units use systemd-like syntax (`100ms`, `2s`, `1min`, `2h`,
  etc.); CLI millisecond options take positive integer milliseconds.
- **Exit codes**: `0` success, `1` runtime/server error, `2` CLI usage error
  (for `runixctl`); `runix` returns `0` on clean shutdown in subreaper mode and
  never exits in PID 1 mode on fatal errors (it enters emergency mode with a
  maintenance shell by default, or honors `runix.on_fatal=`).

---

# runix

## Synopsis

```
runix [OPTIONS] [UNIT...]
runix [OPTIONS] -- COMMAND [ARGS...]
```

`runix` is an init system and service supervisor. When PID 1 it mounts the
early filesystems, enables cgroup v2 controllers, supervises units in
`/sys/fs/cgroup/runix/<unit>`, reaps orphans and handles poweroff/reboot. When
not PID 1 it enables `PR_SET_CHILD_SUBREAPER`, uses the delegated cgroup of the
current process when writable, and exits cleanly on shutdown signals.

## Options for runix

| Option | Argument | Default | Description |
|---|---|---|---|
| `-h`, `--help` | none | — | Show help and exit. |
| `-V`, `--version` | none | — | Show version and exit. |
| `--no-mounts` | none | off | Skip early mounts even when running as PID 1. |
| `--tick-ms <N>` | positive integer ms | `1000` | Event loop `timerfd` period. |
| `--stop-grace-ms <N>` | positive integer ms | `2000` | Time after `SIGTERM` before `cgroup.kill` when stopping a service. A unit's `TimeoutStopSec=` overrides this. |
| `--unit-dir <DIR>` | directory; repeatable | system search path | Unit search directory; earlier occurrences have higher priority. Using this option replaces the default list. |
| `--enabled-dir <DIR>` | directory | PID 1: `/etc/runix/enabled`; subreaper: `$TMPDIR/runix-enabled-<pid>` | Directory of enabled-unit symlinks. |
| `--control-socket <PATH>` | path | PID 1: `/run/runix/control.sock`; subreaper: `$TMPDIR/runix-<pid>/control.sock` | Control socket path. In PID 1, `/run/runix` is `0755 root:root` and the socket is `0666`; `SO_PEERCRED` restricts non-root clients to read-only `status`/`blame`/`why`/`watch`. Subreaper directories/sockets are `0700`/`0600` and accept only the daemon's effective UID. |
| `-- COMMAND [ARGS...]` | command and args | — | Development/test helper: spawn one command under supervision. Cannot be combined with positional `UNIT` arguments. |

Default unit search order (highest priority first):

```
/etc/runix/system
/run/runix/system
/usr/lib/runix/system
/etc/systemd/system
/run/systemd/system
/usr/lib/systemd/system
```

Template units (`prefix@.service`) are resolved for requested instances such as
`getty@ttyS0.service`. Drop-ins in `<unit>.d/*.conf` are applied after the base
unit (template drop-ins before instance drop-ins, sorted by name). A symlink to
`/dev/null` in a higher-priority directory masks the unit.

## Arguments for runix

```
UNIT...
```

Unit names to start (for example `sshd.service` or `getty@ttyS0.service`). When
no `UNIT` arguments are given:

1. if the enabled directory has entries, those units are loaded and started in
   graph order (missing or malformed individual units are logged and skipped so
   healthy services still boot; if zero enabled units load, PID 1 enters
   emergency mode);
2. otherwise every concrete `*.service`, `*.socket`, and `*.timer` unit in the
   unit search directories is loaded and started in graph order.

In PID 1 mode, unrecognized bare kernel command-line words (such as `splash`,
`rhgb`, or `single`) and unknown flags are warned and ignored instead of being
treated as unit names or failing boot.

Installed units that were not loaded at boot can still be started, stopped,
restarted or inspected at runtime with `runixctl` (the supervisor loads them on
demand).

## Environment and kernel command line

| Name | Source | Description |
|---|---|---|
| `RUNIX_LOG_LEVEL` | environment | Console log level: `debug` (`0`), `info` (`1`, default), `warn` (`2`), `error` (`3`) or `quiet` (`4`). At `debug`, lines include monotonic `[+S.MMMs]` timestamps and extra diagnostics (conditions, exec argv, sandbox flags, `Wants=` auto-queuing). At `warn` and above, lifecycle info lines and forwarded service output are suppressed on the console; warnings/errors remain. |
| `RUNIX_LOG_FILE` | environment | Persistent log file path (default `/run/runix/runix.log` in PID 1; disabled in subreaper unless set). Writes a `=== boot ... ===` separator on open and captures `info` and above (plus `debug` when `runix.log_level=debug`) regardless of console level, rotating to `<path>.1` at 4 MiB. Set to `none`/`off`/empty to disable. |
| `RUNIX_LOG_TICKS` | environment | When set, logs one `timer tick N` line per timer tick (debug/test only; off by default). |
| `runix.log_level=<level>` | kernel command line | Overrides `RUNIX_LOG_LEVEL`; last occurrence wins. Use `runix.log_level=debug runix.log_file=/var/log/runix.log` for full persistent debugging across reboots; remove both flags to return to defaults (`warn` / `tmpfs`). |
| `runix.log_file=<path>` | kernel command line | Overrides `RUNIX_LOG_FILE`. Use `runix.log_file=/var/log/runix.log` to persist logs across crashes and reboots instead of `tmpfs` `/run/runix/runix.log`. |
| `runix.on_fatal=<policy>` | kernel command line | Unrecoverable PID 1 failure/panic policy: `emergency` (default: print bypassing `quiet`, best-effort `plymouth quit`, spawn `/sbin/sulogin` or `/bin/sh`, reap zombies), `park`, `reboot`, or `poweroff`. |
| `runix.boot_test=1` | kernel command line | When `/etc/runix/boot-test.sh` exists, spawns it as an unmanaged test child. |

## Signals for runix

| Signal | Behavior |
|---|---|
| `SIGCHLD` | Reap children (including adopted orphans) and advance service state. |
| `SIGTERM`, `SIGPWR` | Clean parallel reverse-dependency shutdown, then power off in PID 1 (`reboot(RB_POWER_OFF)`) or exit 0 in subreaper mode. |
| `SIGINT`, `SIGQUIT` | Clean shutdown followed by reboot in PID 1 (`reboot(RB_AUTOBOOT)`) or exit 0 in subreaper mode. |

## Exit status for runix

- `0` — clean shutdown (subreaper), or `--help`/`--version`.
- `1` — fatal startup error (all enabled units failed to load, dependency cycle,
  cgroup failure in PID 1, event-loop error). In PID 1 mode fatal errors and
  panics bypass `runix.log_level=quiet` (writing to console, `/dev/kmsg`, and
  the log file when open) and enter emergency mode by default (no blind
  auto-reboot). Override with `runix.on_fatal=park|reboot|poweroff`.
- `2` — command-line usage error.

---

# runixctl

## Synopsis

```
runixctl [--socket <PATH>] [--all] <COMMAND> [ARGS...]
```

`runixctl` sends one request per connection to `runix` and prints the
server's `OK` payload lines (or writes `ERR` to stderr and exits 1).

## Options for runixctl

| Option | Argument | Default | Description |
|---|---|---|---|
| `-h`, `--help` | none | — | Show help and exit. |
| `-V`, `--version` | none | — | Show `runixctl` version and exit. |
| `--socket <PATH>` | path | `/run/runix/control.sock` | Control socket path. |
| `--all` | none | off | With `status <UNIT>`, also show dependency keys whose value is `-` (and an otherwise empty Dependencies section). Only valid with `status`; may appear before or after the `status` command/unit. |

Options can appear anywhere before the positional command/arguments; they are
parsed from the whole argument list. `--` is not special to `runixctl`.

## Commands and arguments for runixctl

### `runixctl status`

```
runixctl status
```

Arguments: none.

Shows the overview table of all loaded units, in start order:

```
UNIT                 STATE    PID  UPTIME  MEM       DESCRIPTION
getty-tty1.service   running  165  8m 04s  1.4 MiB   Getty on tty1 (interactive console login)
docker.service       stopped    -       -        -   Docker Application Container Engine
Summary: 2 units (1 running, 1 stopped) · up 8m 05s · mem 820 KiB
```

Columns:

- `UNIT` — unit name
- `STATE` — `running`, `starting`, `stopping`, `stopped` or `failed`
- `PID` — main process PID, or `-`
- `UPTIME` — active service uptime, or `-`
- `MEM` — unit cgroup `memory.current`, or `-`
- `DESCRIPTION` — unit `Description=` (or compact exit cause and age for failed units)

When non-root units (`User=` other than `root`/`0`) are loaded, the table groups rows under `SYSTEM` and `USER` (or `USER (<name>)` when all non-root units share one user).

On interactive TTYs (without `NO_COLOR`), `runixctl` moves the counts, uptime, and PID 1 RSS to a compact summary line at the top (no status banner), draws a thin border under the column header and between `SYSTEM`/`USER`, prepends semantic state glyphs (`●`, `◐`, `○`, `✗`), and hides the trailing `Summary:` and duplicate `Failed:` lines. Piped output keeps unit names at column 0 with zero ANSI escapes:

- `Summary: <N> unit(s) (<count> <state>, ...) · up <dur> · mem <rss>`
- `Failed: <unit>: <exit description>` for each failed unit, for example
  `Failed: keyd.service: exited with code 255` or
  `Failed: keyd.service: no exit status (see boot log)`.

### `runixctl status <UNIT>` / `runixctl status --all <UNIT>`

```
runixctl status [--all] [UNIT]
```

Arguments:

- `UNIT` (optional, at most one) — unit name, with or without `.service`.
  When omitted, the overview is shown. When given, detailed status is shown.
  If the unit is installed but not loaded yet, it is loaded from the unit
  directories on demand.
- `--all` (optional option) — include dependency keys whose value is `-` and
  show an empty Dependencies section when all four keys are empty.

Detailed output format:

1. Header: `<glyph> <unit> — <Description>`

   | Glyph | State | Color (TTY only) |
   |---|---|---|
   | `●` | running | bright green (`ESC[92m`) |
   | `●` | starting | yellow (`ESC[93m`) |
   | `◐` | stopping | yellow (`ESC[93m`) |
   | `○` | stopped | dim (`ESC[2m`) |
   | `✗` | failed | bright red (`ESC[91m`) |

   ANSI color is emitted only when stdout is a terminal. When stdout is not a
   TTY, ANSI sequences are stripped automatically.

2. Compact state line:

   ```
   running (PID 336) · up 12m 34s
   failed (exit code 255) · 42s ago
   stopped · 3m ago
   ```

   - running/starting/stopping: optional `(PID N)` plus `· up <duration>`
   - stopped: optional `(exit code N)`/`(signal N)` plus `· <duration> ago`
   - failed: `(exit code N)`, `(signal N)` or `(no exit status)` plus
     `· <duration> ago`
3. Unit path and enable state:

   ```
   Unit: /usr/lib/systemd/system/sshd.service (enabled)
   ```

   or `(disabled)`.
4. `Process` section:
   - `Type: <type> · User: <user>:<group>`
   - `Exec: <argv joined by spaces>`
   - optional `WorkingDirectory: ...`
   - `Standard streams: stdin=<...> stdout=<...> stderr=<...>`
   - optional `TTYPath: ...`
   - `Restart: <policy> (<RestartSec>), consecutive restarts: <N>`
   - `Last exit: <description or ->`
   - optional `Cgroup: <path>`
   - `Memory: <human size> · Processes: <N> active` read live from the unit
     cgroup's `memory.current` and `cgroup.procs` (falls back to
     `/sys/fs/cgroup/runix/<unit>` when no path is active)
5. `Dependencies` section:
   - `Requires:`, `Wants:`, `After:`, `Before:` (space-separated unit names, or
     `-` when empty)
   - empty keys and the section itself are omitted unless `--all` is passed
6. `Recent Output` section (only when lines were captured):
   - up to the last 10 lines of the unit's captured stdout/stderr
   - each line is prefixed with a border: plain `    │ ` when not a TTY, dim
         `│ ` when color is enabled.

Example failure output (non-TTY):

```
✗ keyd.service — Key remapping daemon
failed (exit code 255) · 42s ago
Unit: /usr/lib/systemd/system/keyd.service (enabled)

  Process
    Type: simple · User: root:root
    Exec: /usr/bin/keyd
    Standard streams: stdin=null stdout=capture stderr=capture
    Restart: no (100ms), consecutive restarts: 0
    Last exit: exited with code 255
    Cgroup: /sys/fs/cgroup/runix/keyd.service
    Memory: 8.3 MiB · Processes: 1 active

  Recent Output
    │ open uinput: No such file or directory
```

### `runixctl blame`

```
runixctl blame
```

No arguments. Lists units that have completed activation, sorted slowest first,
with monotonic activation time (including `ExecStartPre=` hooks, socket bind,
`NOTIFY_SOCKET` `READY=1` wait, forking parent exit, or oneshot completion). On
interactive TTYs (without `NO_COLOR`), durations are colored (`>=1s` red,
`>=250ms` yellow, `<20ms` dim) with a bold header and thin rule border. Piped
output stays plain and right-aligned.

### `runixctl why`

```
runixctl why [--failed] [--json] [UNIT]
```

Explains why loaded units are in their current state (start origin such as boot,
control request, or socket activation plus activation time; oneshot completion
duration; failed exit/signal; start limit reached; condition skipped; blocked by
a missing or failed `Requires=` dependency; or stopped/restarted by control
request). `--failed` filters to failed, blocked, or skipped units; `--json`
emits a JSON array. Allowed for non-root callers using in-memory supervisor
state only.

### `runixctl watch`

```
runixctl watch [--json]
```

Streams live unit state transitions over the control socket after an initial
`OK` handshake. With `--json`, emits versioned NDJSON records
(`v`, `seq`, `ts_ms`, `unit`, `from`, `to`, and optional `reason`), or
`{"v":1,"event":"dropped","count":N}` when the bounded queue drops oldest
events. At most 8 concurrent watchers are accepted; any watcher whose backlog
exceeds 32 KiB is evicted immediately so slow consumers cannot block PID 1.
Allowed for non-root callers.

### `runixctl check`

```
runixctl check [--root <PATH>] [--unit-dir <DIR>]... [--enabled-dir <DIR>] [--json]
```

Offline pre-boot validator reusing `runix-core` (does not connect to PID 1).
Checks enabled symlinks, unit syntax, parser warnings, dependency cycles,
missing `Requires=`/`Wants=` targets, and absolute `ExecStart=` binary
existence/executability (`WARN` instead of `FAIL` when `-` ignore-failure or
path conditions are set). Passing `--root <PATH>` resolves default unit/enabled
directories and absolute `ExecStart=` paths under `<PATH>` (for checking a
mounted partition such as `/mnt/archroot`). Exits `1` if any error is found,
`0` otherwise.

### `runixctl graph`

```
runixctl graph [--format ascii|dot|mermaid|json] [--unit-dir <DIR>]... [--enabled-dir <DIR>] [UNIT]
```

Offline dependency graph export reusing `runix-core`. Prints deterministic start
order and requirement, ordering, and missing-dependency edges. Passing `UNIT`
filters output to that unit's transitive dependency subgraph.

### `runixctl start <UNIT>`

```
runixctl start <UNIT>
```

Required argument: one unit name (with or without `.service`). Loads an
installed-but-unloaded unit on demand (and refreshes an already-loaded
stopped/failed unit from disk, validating new dependencies and cycles before
mutating supervisor state) and queues it to start behind its ordering and
requirement dependencies. Response: `<unit>: start requested` (or
`<unit>: already active (state=...)`).

This is asynchronous: poll `runixctl status <UNIT>` to see the result. If the
service fails immediately, `runixctl status` shows the last exit status and
recent output.

### `runixctl stop <UNIT>`

```
runixctl stop <UNIT>
```

Required argument: one unit name. Runs `ExecStop=`, sends `SIGTERM` to every
process in the unit cgroup, waits the stop grace period (or `TimeoutStopSec=`),
then uses `cgroup.kill`. Response: `<unit>: stop requested` (or
`<unit>: stopped` when already stopped).

### `runixctl restart <UNIT>`

```
runixctl restart <UNIT>
```

Required argument: one unit name. Re-reads the unit definition and any newly
added `Requires=`/`Wants=` dependencies from disk before stopping (rejecting
broken edits or cycles without stopping the running service), stops using the
old definition so `ExecStop=` matches the running process, swaps only the unit
definition, and starts with the new one (asynchronous). Automatic `Restart=` on
crash keeps the cached definition. Response: `<unit>: restart requested`.

### `runixctl enable [--now] <UNIT>`

```
runixctl enable [--now] <UNIT>
```

Required argument: one unit name (including instantiated `@` templates such as
`getty@tty2.service`; bare templates like `getty@.service` are rejected).
Creates an enabled-unit symlink in the enabled directory pointing at the
resolved unit file, loads the unit into the running supervisor, and recursively
enables any concrete units listed in `[Install] Also=` (missing `Also=` units
emit a warning line without failing the primary enable). Response: one
`enabled <unit> -> <resolved path>` line per enabled unit.

With `--now`, `runixctl` sends `START <UNIT>` immediately after enabling.

### `runixctl disable <UNIT>`

```
runixctl disable <UNIT>
```

Required argument: one unit name. Removes the enabled-unit symlink. Response:
`disabled <unit>` (or `<unit>: already disabled`).

### `runixctl cat <UNIT>`

```
runixctl cat <UNIT>
```

Required argument: one unit name. Prints the resolved unit text (base file plus
drop-ins) with the source path as the first comment line (`# <path>`).

### `runixctl override <UNIT>`

```
runixctl override <UNIT>
```

Required argument: one unit name. Copies the resolved unit file into the first
(native) unit directory (for example `/etc/runix/system/<unit>.service`) so
the vendor/systemd file stays untouched. Response: `overridden <unit>: <src> ->
<dest>`.

### `runixctl poweroff`

```
runixctl poweroff
```

No arguments. Asks `runix` to shut down and power off (in subreaper mode, exits
cleanly). Response: `poweroff requested`.

### `runixctl reboot`

```
runixctl reboot
```

No arguments. Asks `runix` to shut down and reboot (in subreaper mode, exits
cleanly). Response: `reboot requested`.

### `runixctl halt` and `runixctl shutdown` (and multi-call symlinks)

`runixctl` dispatches on `argv[0]` when symlinked as `poweroff`, `reboot`,
`halt`, or `shutdown` (used by `runix-init` to replace `systemd-sysvcompat`):

- `poweroff` / `halt` — sends `POWEROFF` (`halt` aliases `poweroff`).
- `reboot` — sends `REBOOT`.
- `shutdown [-h|-P|-H|-r] [--no-wall] [now|+0] [MSG...]` — immediate poweroff
  (default, `-h`/`-P`/`-H`) or reboot (`-r`). Delayed shutdown times and `-c`
  are rejected explicitly rather than executing immediately.
- Common harmless flags (`-f`, `--force`, `-n`, `--no-wall`) are accepted, and
  `--socket <PATH>` works for testing against a non-default control socket.

Note: `shutdown -h` means halt/poweroff; use `shutdown --help` for usage.

## Wire protocol (control socket)

One request per connection, one line terminated by `\n`:

| `runixctl` command | Request line | 
|---|---|
| `status` | `STATUS` |
| `status [--all] <UNIT>` | `STATUS <unit>` |
| `blame` | `BLAME` |
| `start <UNIT>` | `START <unit>` |
| `stop <UNIT>` | `STOP <unit>` |
| `restart <UNIT>` | `RESTART <unit>` |
| `enable <UNIT>` | `ENABLE <unit>` |
| `disable <UNIT>` | `DISABLE <unit>` |
| `cat <UNIT>` | `CAT <unit>` |
| `override <UNIT>` | `OVERRIDE <unit>` |
| `poweroff` | `POWEROFF` |
| `reboot` | `REBOOT` |

The server replies `OK\n` followed by zero or more payload lines, or
`ERR <message>\n`, and closes the connection. The server's `STATUS <unit>`
payload is always the full plain-text report (all dependency keys included,
`Recent Output` capped at 10 lines, `│ ` border); `runixctl` is what hides empty
dependency keys unless `--all` is passed and what applies terminal colors.
`STATUS` with no unit returns the overview table, summary and failure lines.

### Control access

The server checks `SO_PEERCRED` on every connection before dispatching a request.
In PID 1 mode UID 0 has full access.
Other UIDs may only request `STATUS` (overview), `STATUS <unit>` for an already-loaded unit (it never loads a unit or reads unit files on their behalf), and `BLAME`.
Every other request, including `CAT` and all mutating/power commands, returns `permission denied: root required`.
Subreaper mode accepts only the daemon's effective UID.
Connections are limited in lifetime, size and per-UID count, and a stalled or flooding client cannot block supervision.

## Exit status for runixctl

- `0` — server returned `OK` (including `--help`/`--version`).
- `1` — server returned `ERR`, or connecting to / speaking with the control
  socket failed.
- `2` — command-line usage error (printed along with usage text).

## Examples

```sh
# overview
runixctl status

# detailed status for one unit (loads it if not loaded yet)
runixctl status sshd.service

# include empty dependency fields
runixctl status --all sshd.service

# enable and start immediately without rebooting
sudo runixctl enable keyd
sudo runixctl start keyd

# inspect a failure
runixctl status keyd.service

# stop / restart / disable
sudo runixctl stop keyd.service
sudo runixctl restart keyd.service
sudo runixctl disable keyd.service

# unit text and local override
runixctl cat sshd.service
sudo runixctl override sshd.service

# power management
sudo runixctl poweroff
sudo runixctl reboot
```
