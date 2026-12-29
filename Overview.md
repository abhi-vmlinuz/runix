# `runix` — Project Overview & Architectural Specification

## 1. Vision & Philosophy

**`runix`** is a minimal, memory-safe, Unix-philosophy Linux `init` system and service supervisor written in **Rust**.

* **Core Goal:** Combine the low overhead, determinism, and simplicity of **`runit`**, **`s6`**, and **`dinit`** with native support for standard **`systemd` `.service` unit files**—eliminating D-Bus dependencies, binary logging formats, and monolithic bloat.
* **Unix Policy ("Do One Thing Well"):** `runix` strictly handles PID 1 initialization, process supervision, dependency resolution, and lifecycle management. Networking (`dhcpcd`/`iwd`), user sessions (`seatd`/`elogind`), and log rotation are delegated to dedicated external daemons.

> "An init system should be designed under the assumption that something will eventually fail. A missing service, malformed configuration, failed mount or unexpected kernel argument should not render the entire machine inaccessible."

---

## 2. Architectural Pillars (Borrowed Design Patterns)

Instead of reinventing supervision primitives, `runix` synthesizes battle-tested patterns from existing minimal init systems with modern Linux kernel primitives:

| Layer | Inspiration | `runix` Implementation Strategy |
| :--- | :--- | :--- |
| **Boot & Shutdown** | `runit` | 3-stage lifecycle: **Stage 1** (one-time early mounts & boot prep), **Stage 2** (supervision event loop), **Stage 3** (clean service teardown, filesystem unmount, `reboot()` syscall). |
| **Dependency Engine** | `dinit` | In-memory Directed Acyclic Graph (DAG) with deterministic state transitions (`Stopped` → `Starting` → `Running` → `Stopping` → `Failed`). |
| **Readiness & Logs** | `s6` | Zero-polling readiness via Unix datagram socket (`NOTIFY_SOCKET` / `sd_notify`) and pre-allocated `stdout`/`stderr` pipes per service so startup crashes never drop logs. |
| **Process Containment** | Modern Linux | **Cgroups v2** (`/sys/fs/cgroup/runix/<service>`): every spawned service is placed in its own cgroup (`cgroup.procs`) and cleanly terminated via `cgroup.kill`—eliminating PID-file races. |
| **Unit Compatibility** | `systemd` | Front-end INI/unit parser that compiles `.service` files into `runix`'s internal DAG and service definitions. |

---

## 3. Repository & Workspace Layout

```text
runix/
├── Cargo.toml                 # Workspace root (opt-level = "z", LTO, panic = "abort")
├── OVERVIEW.md                # This specification
├── crates/
│   ├── runix-core/            # Pure Rust (no OS syscalls): .service parser, DAG, state machine
│   ├── runix/                 # PID 1 & user-space supervisor daemon (epoll + signalfd + cgroups)
│   └── runixctl/              # CLI control client over Unix domain socket (/run/runix/control.sock)
├── units/                     # Sample .service files for testing (getty, sshd, nginx, oneshot)
└── scripts/
    ├── build-musl.sh          # Static x86_64-unknown-linux-musl build script
    ├── mk-initramfs.sh        # Sub-second QEMU/KVM BusyBox test image builder
    └── virsh-test.sh          # Automated libvirt/virsh VM provisioning & boot test harness
```

---

## 4. Technical Constraints & Non-Negotiables

1. **No Heavy Async Runtimes in PID 1:** Do **not** use `tokio` or `async-std` in `crates/runix`. Use a single-threaded **`epoll` + `signalfd` + `timerfd`** event loop (`rustix` crate). Multi-threaded runtimes introduce `fork()` safety hazards and unnecessary memory overhead.
2. **Zero D-Bus Requirement:** `runixctl` communicates with `runix` over a local Unix domain socket (`/run/runix/control.sock`) using a lightweight length-prefixed JSON or line protocol.
3. **Dual Execution Mode (`PID 1` vs. User-Space Subreaper):**
   * When `std::process::id() == 1`: Perform early filesystem mounts (`/proc`, `/sys`, `/dev`, `/run`, `/sys/fs/cgroup`), manage system power states, and act as root reaper.
   * When `PID != 1`: Automatically invoke `prctl(PR_SET_CHILD_SUBREAPER, 1)` and operate inside a delegated cgroup/temp directory so developers and CI agents can run and test `runix` safely on the host without root or rebooting.
4. **Static Binary Target:** `runix` and `runixctl` must compile cleanly to `x86_64-unknown-linux-musl` with zero dynamic shared library dependencies (`ldd` -> "not a dynamic executable").

---

## 5. Supported `.service` Scope (MVP — The 80/20 Rule)

### `[Unit]` Directives

* `Description=`
* `After=`, `Before=` (ordering constraints)
* `Requires=`, `Wants=` (hard and soft dependency constraints)

### `[Service]` Directives

* `Type=simple | oneshot | forking | notify`
* `ExecStart=`, `ExecStartPre=`, `ExecStop=`, `ExecReload=`
* `Restart=no | always | on-failure` and `RestartSec=`
* `User=`, `Group=`, `WorkingDirectory=`
* `Environment=`, `EnvironmentFile=`
* `PIDFile=` (fallback compatibility alongside cgroup tracking)

### `[Install]` Directives

* `WantedBy=multi-user.target` (mapped to `runix`'s default enabled target directory, e.g., `/etc/runix/enabled/`).

---

## 6. Local Agent Testing & `virsh` / KVM Workflow

Since the local development agent has access to **`virsh` / libvirt / KVM**, testing should follow a 3-tier progression:

### Tier 1: Host Unit & Subreaper Tests (Instant — `< 1s`)

* Run `cargo test --workspace` to verify `.service` parsing, cycle detection in the DAG, and state transitions in `runix-core`.
* Run `runix` as a non-root user (`PR_SET_CHILD_SUBREAPER`) against dummy shell scripts and `runixctl` commands.

### Tier 2: Ephemeral Direct-Kernel VM via `virsh` / `qemu` (`~ 2s`)

* Build a static musl binary of `runix` + BusyBox into an `initramfs.cpio.gz`.
* Boot a transient `virsh` domain (or `qemu-system-x86_64 -enable-kvm -nographic`) using `<kernel>` and `<initrd>` XML tags with `console=ttyS0 panic=1`.
* Verify early mounts (`/proc`, `/sys`, `/sys/fs/cgroup`), `SIGCHLD` zombie reaping, serial console `getty` spawn, and clean `virsh shutdown` / ACPI poweroff handling.

### Tier 3: Full Minimal Distro VM via `virsh` (Void Linux / Alpine Rootfs)

* Provision a small qcow2 VM image using a **Void Linux** or **Alpine Linux** minimal rootfs in `libvirt`.
* Replace `/sbin/init` with `runix` (or pass `init=/sbin/runix` via kernel cmdline) and test real upstream `.service` files (`sshd`, `chronyd`, `dbus`, `nginx`).
* Use `virsh console <vm-name>` and `virsh snapshot-create-as` so the agent can snapshot clean states, test breaking changes or forced service kills (`kill -9`), and revert automatically.

---

## 7. Implementation Milestones

* **Milestone 1 (Core Skeleton & PID 1 Loop):** Workspace setup, static musl build, `epoll` + `signalfd` loop, early mounts, `PR_SET_CHILD_SUBREAPER` mode, and Tier 2 `virsh` boot verification.
* **Milestone 2 (`runix-core` Parser & DAG):** Parse `[Unit]`/`[Service]` sections, resolve `After=`/`Requires=` graphs, detect dependency cycles, and implement the `dinit`-style state machine.
* **Milestone 3 (Process Supervisor & Cgroups v2):** Spawn services into `/sys/fs/cgroup/runix/<unit>`, wire `stdout`/`stderr` log pipes, and enforce `cgroup.kill` on stop.
* **Milestone 4 (`NOTIFY_SOCKET` & `runixctl`):** Implement `sd_notify` readiness handling and the Unix control socket + `runixctl` (`status`, `start`, `stop`, `restart`, `enable`, `disable`).
* **Milestone 5 (Real-World Rootfs Validation):** Boot a Void/Alpine `virsh` VM with `init=/sbin/runix` and validate multi-service startup and clean shutdown.
