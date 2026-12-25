//! Well-known paths used across the runix crates.

/// Unix domain socket where `runix` serves control requests to `runixctl`.
pub const CONTROL_SOCKET: &str = "/run/runix/control.sock";

/// Root of the per-service cgroup v2 hierarchy.
pub const CGROUP_ROOT: &str = "/sys/fs/cgroup/runix";

/// Directory holding symlinks to enabled units (`WantedBy=multi-user.target`).
pub const ENABLED_DIR: &str = "/etc/runix/enabled";

/// Optional script spawned by `runix` when booted as PID 1. Used by the
/// Tier 2 initramfs boot test so the VM can exercise mounts, reaping and
/// shutdown without a unit parser.
pub const BOOT_TEST_SCRIPT: &str = "/etc/runix/boot-test.sh";

/// Default period of the `timerfd` tick in the supervision event loop.
pub const DEFAULT_TICK_MS: u64 = 1000;

/// Unit search directories used when no `--unit-dir` is given, highest
/// priority first.
///
/// The runix-specific directories come first, followed by the standard
/// systemd directories in systemd precedence order (`/etc` overrides `/run`
/// overrides `/usr/lib`), so package-installed `.service` files work without
/// being copied.
pub const DEFAULT_UNIT_DIRS: &[&str] = &[
    "/etc/runix/system",
    "/run/runix/system",
    "/usr/lib/runix/system",
    "/etc/systemd/system",
    "/run/systemd/system",
    "/usr/lib/systemd/system",
];

/// Default time services get to exit after SIGTERM during a stop before
/// `cgroup.kill` is used.
pub const DEFAULT_STOP_GRACE_MS: u64 = 2000;
