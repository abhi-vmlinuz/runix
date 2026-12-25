//! Core state types shared by the supervisor and future crates.

use std::fmt;
use std::time::{Duration, Instant};

/// Maximum restart backoff delay.
pub const MAX_RESTART_DELAY: Duration = Duration::from_secs(60);

/// Default start-limit burst (starts allowed within the interval).
pub const START_LIMIT_BURST: usize = 5;

/// Default start-limit sliding window.
pub const START_LIMIT_INTERVAL: Duration = Duration::from_secs(10);

/// Uptime after which a service is considered stable and its restart backoff
/// is reset.
pub const STABLE_UPTIME: Duration = Duration::from_secs(10);

/// Default `TimeoutStartSec=` for units that do not set it.
pub const DEFAULT_TIMEOUT_START: Duration = Duration::from_secs(90);

/// Compute the restart delay for the `consecutive_restarts`-th restart.
///
/// The delay is `base * 2^(consecutive_restarts - 1)`, capped at
/// [`MAX_RESTART_DELAY`]. Attempt 0 returns zero.
pub fn restart_delay(base: Duration, consecutive_restarts: u32) -> Duration {
    if consecutive_restarts == 0 {
        return Duration::ZERO;
    }
    let shift = (consecutive_restarts - 1).min(31);
    let base_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX);
    let delay_ms = base_ms
        .saturating_mul(1u64 << shift)
        .min(MAX_RESTART_DELAY.as_millis() as u64);
    Duration::from_millis(delay_ms)
}

/// Sliding-window start limiter (5 starts in 10 seconds by default).
#[derive(Debug, Clone)]
pub struct StartLimiter {
    starts: Vec<Instant>,
    burst: usize,
    interval: Duration,
}

impl StartLimiter {
    pub fn new(burst: usize, interval: Duration) -> Self {
        Self {
            starts: Vec::new(),
            burst,
            interval,
        }
    }

    /// Drop start timestamps older than the interval.
    pub fn prune(&mut self, now: Instant) {
        self.starts
            .retain(|started| now.saturating_duration_since(*started) < self.interval);
    }

    /// Number of starts still inside the window.
    pub fn recent_count(&mut self, now: Instant) -> usize {
        self.prune(now);
        self.starts.len()
    }

    /// True if another start is allowed at `now`.
    pub fn can_start(&mut self, now: Instant) -> bool {
        self.recent_count(now) < self.burst
    }

    /// Record a start at `now`.
    pub fn record(&mut self, now: Instant) {
        self.starts.push(now);
    }

    pub fn burst(&self) -> usize {
        self.burst
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }
}

impl Default for StartLimiter {
    fn default() -> Self {
        Self::new(START_LIMIT_BURST, START_LIMIT_INTERVAL)
    }
}

/// How this `runix` process is operating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// `runix` is PID 1: owns mounts, reaping and power management.
    Pid1,
    /// `runix` runs under an existing init as a child subreaper
    /// (`PR_SET_CHILD_SUBREAPER`), for development, tests and CI.
    Subreaper,
}

impl RunMode {
    /// Select the mode from the process id.
    ///
    /// PID 1 is the kernel's init; everything else is a normal process that
    /// must opt into subreaper mode to adopt orphans.
    pub const fn from_pid(pid: u32) -> Self {
        if pid == 1 {
            Self::Pid1
        } else {
            Self::Subreaper
        }
    }
}

/// Lifecycle state of a supervised service.
///
/// The states mirror the `dinit`-style model described in `Overview.md`:
/// `Stopped -> Starting -> Running -> Stopping -> Failed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    Stopped,
    Starting,
    Running,
    Stopping,
    Failed,
}

/// Returned when a state change is not part of the state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidTransition {
    pub from: ServiceState,
    pub to: ServiceState,
}

impl fmt::Display for InvalidTransition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid service state transition: {:?} -> {:?}",
            self.from, self.to
        )
    }
}

impl std::error::Error for InvalidTransition {}

impl ServiceState {
    /// Whether `self -> next` is a legal step of the lifecycle.
    pub const fn can_transition_to(self, next: ServiceState) -> bool {
        use ServiceState::*;
        matches!(
            (self, next),
            (Stopped, Starting)
                | (Stopped, Failed)
                | (Starting, Running)
                | (Starting, Stopping)
                | (Starting, Failed)
                | (Running, Stopping)
                | (Running, Failed)
                | (Stopping, Stopped)
                | (Stopping, Failed)
                | (Failed, Starting)
                | (Failed, Stopped)
        )
    }

    /// Apply a transition, returning the new state or an error.
    pub fn transition(self, next: ServiceState) -> Result<ServiceState, InvalidTransition> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(InvalidTransition {
                from: self,
                to: next,
            })
        }
    }
}

impl fmt::Display for ServiceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            ServiceState::Stopped => "stopped",
            ServiceState::Starting => "starting",
            ServiceState::Running => "running",
            ServiceState::Stopping => "stopping",
            ServiceState::Failed => "failed",
        };
        f.write_str(s)
    }
}

/// Outcome of a waited child process, independent of `libc` wait statuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildExit {
    /// Process exited normally with this exit code.
    Exited(i32),
    /// Process was terminated by this signal number.
    Signaled(i32),
}

impl ChildExit {
    /// Convert a raw `waitpid(2)` status using the standard `WIFEXITED` /
    /// `WIFSIGNALED` macros.
    pub fn from_wait_status(status: i32) -> Option<Self> {
        // POSIX wait status encoding: low 7 bits = signal or 0,
        // bits 8..15 = exit code.
        if status & 0x7f == 0 {
            Some(ChildExit::Exited((status >> 8) & 0xff))
        } else if (status & 0x7f) != 0x7f {
            Some(ChildExit::Signaled(status & 0x7f))
        } else {
            None
        }
    }

    /// Human readable description used in log lines.
    pub fn describe(self) -> String {
        match self {
            ChildExit::Exited(code) => format!("exited with code {code}"),
            ChildExit::Signaled(sig) => format!("killed by signal {sig}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_mode_from_pid() {
        assert_eq!(RunMode::from_pid(1), RunMode::Pid1);
        assert_eq!(RunMode::from_pid(2), RunMode::Subreaper);
        assert_eq!(RunMode::from_pid(std::process::id()), {
            if std::process::id() == 1 {
                RunMode::Pid1
            } else {
                RunMode::Subreaper
            }
        });
    }

    #[test]
    fn transition_table_is_exhaustive() {
        use ServiceState::*;
        let allowed = [
            (Stopped, Starting),
            (Stopped, Failed),
            (Starting, Running),
            (Starting, Stopping),
            (Starting, Failed),
            (Running, Stopping),
            (Running, Failed),
            (Stopping, Stopped),
            (Stopping, Failed),
            (Failed, Starting),
            (Failed, Stopped),
        ];
        let all = [Stopped, Starting, Running, Stopping, Failed];
        for from in all {
            for to in all {
                let expected = allowed.contains(&(from, to));
                assert_eq!(from.can_transition_to(to), expected, "{from:?} -> {to:?}");
                match from.transition(to) {
                    Ok(state) => {
                        assert!(expected);
                        assert_eq!(state, to);
                    }
                    Err(err) => {
                        assert!(!expected);
                        assert_eq!(err, InvalidTransition { from, to });
                    }
                }
            }
        }
    }

    #[test]
    fn lifecycle_happy_path() {
        use ServiceState::*;
        let state = Stopped;
        let state = state.transition(Starting).unwrap();
        let state = state.transition(Running).unwrap();
        let state = state.transition(Stopping).unwrap();
        let state = state.transition(Stopped).unwrap();
        assert_eq!(state, Stopped);
    }

    #[test]
    fn failed_service_can_restart() {
        use ServiceState::*;
        let state = Running.transition(Failed).unwrap();
        let state = state.transition(Starting).unwrap();
        assert_eq!(state.transition(Running).unwrap(), Running);
    }

    #[test]
    fn state_display() {
        assert_eq!(ServiceState::Stopped.to_string(), "stopped");
        assert_eq!(ServiceState::Starting.to_string(), "starting");
        assert_eq!(ServiceState::Running.to_string(), "running");
        assert_eq!(ServiceState::Stopping.to_string(), "stopping");
        assert_eq!(ServiceState::Failed.to_string(), "failed");
    }

    #[test]
    fn restart_delay_backs_off_and_caps() {
        let base = Duration::from_millis(100);
        assert_eq!(restart_delay(base, 0), Duration::ZERO);
        assert_eq!(restart_delay(base, 1), Duration::from_millis(100));
        assert_eq!(restart_delay(base, 2), Duration::from_millis(200));
        assert_eq!(restart_delay(base, 3), Duration::from_millis(400));
        assert_eq!(restart_delay(base, 4), Duration::from_millis(800));
        assert_eq!(restart_delay(base, 5), Duration::from_millis(1600));
        assert_eq!(restart_delay(base, 20), Duration::from_secs(60));
        assert_eq!(
            restart_delay(Duration::from_secs(42), 2),
            Duration::from_secs(60)
        );
        assert_eq!(restart_delay(Duration::ZERO, 3), Duration::ZERO);
        assert_eq!(
            restart_delay(Duration::from_secs(100), 1),
            Duration::from_secs(60)
        );
    }

    #[test]
    fn start_limiter_window() {
        let t0 = Instant::now();
        let mut limiter = StartLimiter::new(START_LIMIT_BURST, Duration::from_secs(10));
        assert_eq!(limiter.burst(), 5);
        assert_eq!(limiter.interval(), Duration::from_secs(10));
        for i in 0..5 {
            let now = t0 + Duration::from_millis(i);
            assert!(limiter.can_start(now), "start {i} should be allowed");
            limiter.record(now);
        }
        let now = t0 + Duration::from_millis(10);
        assert_eq!(limiter.recent_count(now), 5);
        assert!(!limiter.can_start(now));
        // Still blocked just before the window expires.
        assert!(!limiter.can_start(t0 + Duration::from_millis(9999)));
        // The first start (t0) falls out of the 10s window, the four later
        // ones (t0+1ms .. t0+4ms) are still inside it.
        assert!(limiter.can_start(t0 + Duration::from_secs(10)));
        assert_eq!(limiter.recent_count(t0 + Duration::from_secs(10)), 4);
        assert_eq!(limiter.recent_count(t0 + Duration::from_millis(10_005)), 0);
    }

    #[test]
    fn child_exit_decoding() {
        // exit(0) => status 0
        assert_eq!(ChildExit::from_wait_status(0), Some(ChildExit::Exited(0)));
        // exit(42) => 42 << 8
        assert_eq!(
            ChildExit::from_wait_status(42 << 8),
            Some(ChildExit::Exited(42))
        );
        // killed by signal 9
        assert_eq!(ChildExit::from_wait_status(9), Some(ChildExit::Signaled(9)));
        // exit(1) => 1 << 8
        assert_eq!(
            ChildExit::from_wait_status(1 << 8),
            Some(ChildExit::Exited(1))
        );
        assert_eq!(ChildExit::Exited(42).describe(), "exited with code 42");
        assert_eq!(ChildExit::Signaled(9).describe(), "killed by signal 9");
    }
}
