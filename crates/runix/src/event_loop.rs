//! Stage 2: the single-threaded supervision event loop.
//!
//! epoll watches:
//!   * token 1: `signalfd` carrying SIGCHLD / SIGTERM / SIGINT / SIGPWR / SIGQUIT
//!   * token 2: `timerfd` ticking every `--tick-ms` (housekeeping / drop notices)
//!   * token 3: control socket listener (`runixctl`)
//!   * tagged tokens: control connections, log pipes, notify sockets and socket listeners
//!
//! No threads, no async runtime: one loop, one wakeup per event.

use runix_core::RunMode;
use runix_core::cli::Config;
use runix_core::paths;
use runix_core::units::{StandardInput, StandardOutput, UnitLoader};
use rustix::buffer::spare_capacity;
use rustix::event::Timespec;
use rustix::event::epoll::{self, CreateFlags, EventData, EventFlags};
use rustix::io::Errno;
use rustix::system::RebootCommand;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::cgroups::CgroupManager;
use crate::children::{ChildTable, SpawnRequest};
use crate::control::{ControlConnections, ControlServer};
use crate::epoll_tokens::Registry;
use crate::log;
use crate::logs::LogRegistry;
use crate::mounts;
use crate::notify::NotifyRegistry;
use crate::signals;
use crate::sockets::SocketRegistry;
use crate::supervisor::{self, RequestedAction, Runtime, Supervisor};

const TOKEN_SIGNAL: u64 = 1;
const TOKEN_TIMER: u64 = 2;
const TOKEN_CONTROL: u64 = 3;
const MAX_EVENTS: usize = 16;
const CHILD_STOP_GRACE: Duration = Duration::from_secs(3);

/// What the loop should do after breaking out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    PowerOff,
    Reboot,
}

/// Create a non-blocking periodic timerfd with period `tick_ms`.
fn create_timerfd(tick_ms: u64) -> io::Result<OwnedFd> {
    let secs = (tick_ms / 1000) as libc::c_long;
    let nanos = ((tick_ms % 1000) * 1_000_000) as libc::c_long;
    unsafe {
        let fd = libc::timerfd_create(
            libc::CLOCK_MONOTONIC,
            libc::TFD_NONBLOCK | libc::TFD_CLOEXEC,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = OwnedFd::from_raw_fd(fd);
        let spec = libc::itimerspec {
            it_interval: libc::timespec {
                tv_sec: secs as _,
                tv_nsec: nanos,
            },
            it_value: libc::timespec {
                tv_sec: secs as _,
                tv_nsec: nanos,
            },
        };
        if libc::timerfd_settime(fd.as_raw_fd(), 0, &spec, std::ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(fd)
    }
}

/// Drain expirations so the timerfd stops being readable.
fn drain_timerfd(fd: &OwnedFd) -> io::Result<u64> {
    let mut total = 0u64;
    loop {
        let mut expirations: u64 = 0;
        let n = unsafe {
            libc::read(
                fd.as_raw_fd(),
                &mut expirations as *mut u64 as *mut libc::c_void,
                std::mem::size_of::<u64>(),
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::EAGAIN) => break,
                Some(libc::EINTR) => continue,
                _ => return Err(err),
            }
        }
        total += expirations;
        break;
    }
    Ok(total)
}

/// True when the kernel command line contains `runix.boot_test=1`.
fn boot_test_requested() -> bool {
    std::fs::read_to_string("/proc/cmdline")
        .map(|cmdline| {
            cmdline
                .split_whitespace()
                .any(|arg| arg == "runix.boot_test=1")
        })
        .unwrap_or(false)
}

fn default_control_socket(cfg: &Config, mode: RunMode) -> PathBuf {
    if let Some(path) = &cfg.control_socket {
        return path.clone();
    }
    match mode {
        RunMode::Pid1 => PathBuf::from(paths::CONTROL_SOCKET),
        RunMode::Subreaper => std::env::temp_dir()
            .join(format!("runix-{}", std::process::id()))
            .join("control.sock"),
    }
}

/// Run the supervision loop until a termination signal arrives.
pub fn run(cfg: &Config, mode: RunMode) -> io::Result<u8> {
    let epoll_fd = epoll::create(CreateFlags::CLOEXEC)?;
    let signalfd = signals::setup_signalfd()?;
    let timerfd = create_timerfd(cfg.tick_ms)?;

    epoll::add(
        &epoll_fd,
        &signalfd,
        EventData::new_u64(TOKEN_SIGNAL),
        EventFlags::IN,
    )?;
    epoll::add(
        &epoll_fd,
        &timerfd,
        EventData::new_u64(TOKEN_TIMER),
        EventFlags::IN,
    )?;

    let mut notify = NotifyRegistry::new(mode);
    let sockets = SocketRegistry::new();

    let mut children = ChildTable::new();
    let logs = LogRegistry::new();
    let mut supervisor: Option<Supervisor> = None;
    let mut control_server: Option<ControlServer> = None;
    let mut cgroup_cleanup: Option<CgroupManager> = None;

    if let Some(argv) = &cfg.exec {
        // Milestone 1 development helper: supervise a single command.
        // No cgroups, supervisor or control socket are used in this raw mode.
        let label = format!("exec:{}", argv[0]);
        let spawned = children.spawn(&SpawnRequest {
            argv,
            label: &label,
            cgroup_procs: None,
            standard_input: StandardInput::Inherit,
            standard_output: StandardOutput::Inherit,
            standard_error: StandardOutput::Inherit,
            tty_path: None,
            env: None,
            working_directory: None,
            identity: None,
            umask: None,
            listen_fds: &[],
            listen_fd_names: None,
            sandbox: None,
        })?;
        log::info(format_args!(
            "spawned child {} ({label}) cmd={}",
            spawned.pid,
            argv.join(" ")
        ));
    } else {
        let units = match supervisor::load_units(
            &UnitLoader::new(supervisor::resolve_unit_dirs(cfg)),
            cfg,
            &supervisor::resolve_enabled_dir(cfg, mode),
        ) {
            Ok(units) => units,
            Err(err) => {
                if mode == RunMode::Pid1 {
                    return Err(io::Error::other(err));
                }
                log::error(format_args!("{err}"));
                return Ok(1);
            }
        };
        log::info(format_args!("loaded {} unit(s)", units.len()));

        // Cgroups: PID 1 must have them; subreaper falls back to no cgroups
        // when the delegated cgroup is not writable.
        let cgroups = match CgroupManager::detect(mode) {
            Ok(manager) => {
                log::info(format_args!("cgroups active: {}", manager.base().display()));
                Some(manager)
            }
            Err(err) => {
                if mode == RunMode::Pid1 {
                    return Err(io::Error::other(format!("cgroup setup failed: {err}")));
                }
                log::warn(format_args!(
                    "cgroups unavailable ({err}); continuing without cgroups"
                ));
                None
            }
        };
        cgroup_cleanup = cgroups.clone();

        let loader = UnitLoader::new(supervisor::resolve_unit_dirs(cfg));
        let enabled_dir = supervisor::resolve_enabled_dir(cfg, mode);
        let mut sup = match Supervisor::new_with_mode(units, cgroups, loader, enabled_dir, mode) {
            Ok(sup) => sup,
            Err(err) => {
                if let Some(cg) = &cgroup_cleanup {
                    let _ = cg.remove_base();
                }
                notify.cleanup();
                if mode == RunMode::Pid1 {
                    return Err(io::Error::other(err));
                }
                log::error(format_args!("{err}"));
                return Ok(1);
            }
        };

        // Control socket (runixctl).
        let socket_path = default_control_socket(cfg, mode);
        match ControlServer::bind(&socket_path, mode) {
            Ok(server) => {
                log::info(format_args!(
                    "control socket listening: {}",
                    server.path().display()
                ));
                epoll::add(
                    &epoll_fd,
                    &server,
                    EventData::new_u64(TOKEN_CONTROL),
                    EventFlags::IN,
                )?;
                control_server = Some(server);
            }
            Err(err) => {
                if mode == RunMode::Pid1 {
                    if let Some(cg) = &cgroup_cleanup {
                        let _ = cg.remove_base();
                    }
                    notify.cleanup();
                    return Err(io::Error::other(format!(
                        "cannot bind control socket {}: {err}",
                        socket_path.display()
                    )));
                }
                log::warn(format_args!(
                    "cannot bind control socket {}: {err}; continuing without control socket",
                    socket_path.display()
                ));
            }
        }

        let mut rt = Runtime {
            children,
            logs,
            epoll: epoll_fd,
            notify,
            sockets,
            stop_grace: Duration::from_millis(cfg.stop_grace_ms),
        };

        sup.start_initial(&mut rt, Instant::now());

        // Optional boot self-test script (used by the Tier 2/Tier 3 VM tests).
        // Opt-in via the kernel command line so a live/manual boot of the same
        // rootfs stays running instead of powering itself off.
        if mode == RunMode::Pid1
            && boot_test_requested()
            && Path::new(paths::BOOT_TEST_SCRIPT).exists()
        {
            let argv = vec!["/bin/sh".to_string(), paths::BOOT_TEST_SCRIPT.to_string()];
            let spawned = rt.children.spawn(&SpawnRequest {
                argv: &argv,
                label: "boot-test",
                cgroup_procs: None,
                standard_input: StandardInput::Inherit,
                standard_output: StandardOutput::Inherit,
                standard_error: StandardOutput::Inherit,
                tty_path: None,
                env: None,
                working_directory: None,
                identity: None,
                umask: None,
                listen_fds: &[],
                listen_fd_names: None,
                sandbox: None,
            })?;
            log::info(format_args!(
                "spawned child {} (boot-test) cmd={}",
                spawned.pid,
                argv.join(" ")
            ));
        }

        supervisor = Some(sup);
        return run_loop(
            cfg,
            mode,
            signalfd,
            timerfd,
            rt,
            supervisor,
            control_server,
            ControlConnections::new(),
            cgroup_cleanup,
        );
    }

    let rt = Runtime {
        children,
        logs,
        epoll: epoll_fd,
        notify,
        sockets,
        stop_grace: Duration::from_millis(cfg.stop_grace_ms),
    };
    run_loop(
        cfg,
        mode,
        signalfd,
        timerfd,
        rt,
        supervisor,
        control_server,
        ControlConnections::new(),
        cgroup_cleanup,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_loop(
    cfg: &Config,
    mode: RunMode,
    signalfd: OwnedFd,
    timerfd: OwnedFd,
    mut rt: Runtime,
    mut supervisor: Option<Supervisor>,
    control_server: Option<ControlServer>,
    mut control_conns: ControlConnections,
    cgroup_cleanup: Option<CgroupManager>,
) -> io::Result<u8> {
    log::info(format_args!(
        "entering event loop (tick {} ms)",
        cfg.tick_ms
    ));

    let mut events = Vec::with_capacity(MAX_EVENTS);
    let mut ticks: u64 = 0;
    // Tick logging is opt-in (RUNIX_LOG_TICKS=1) so a long-running PID 1 does
    // not spam the console every second and overwrite the login prompt.
    let log_ticks = std::env::var_os("RUNIX_LOG_TICKS").is_some();
    let action;

    'outer: loop {
        // Fire restart/start/stop timers that are already due before sleeping.
        let now = Instant::now();
        let mut requested_shutdown = None;
        if let Some(sup) = supervisor.as_mut() {
            sup.process_restarts(&mut rt, now);
            sup.advance_starts(&mut rt, now);
            sup.check_timers(&mut rt, now);
            requested_shutdown = sup.take_requested_action();
        }
        if let Some(requested) = requested_shutdown {
            action = match requested {
                RequestedAction::PowerOff => Action::PowerOff,
                RequestedAction::Reboot => Action::Reboot,
            };
            log::info(format_args!("control requested shutdown ({action:?})"));
            break 'outer;
        }
        control_conns.expire(&rt.epoll, now);
        if let Some(server) = &control_server
            && let Err(err) = control_conns.resume(&rt.epoll, server, TOKEN_CONTROL, now)
        {
            log::warn(format_args!("control socket resume failed: {err}"));
        }

        // Wake up early for the next deadline (restart, timeout, control
        // connection expiry).
        let next_deadline = match (
            supervisor.as_ref().and_then(|sup| sup.next_deadline()),
            control_conns.next_deadline(),
        ) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let timeout = match next_deadline {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                let ms = wait.as_millis().min(i32::MAX as u128) as i64;
                Some(Timespec {
                    tv_sec: ms / 1000,
                    tv_nsec: (ms % 1000) * 1_000_000,
                })
            }
            None => None,
        };

        // `ready` is the number of events written into `events`.
        // Suspend/resume freezes userspace and interrupts epoll_wait(2) with
        // EINTR; retry instead of treating it as a fatal PID 1 error (I-100).
        let ready = match epoll::wait(&rt.epoll, spare_capacity(&mut events), timeout.as_ref()) {
            Ok(ready) => ready,
            Err(Errno::INTR) => continue,
            Err(err) => return Err(err.into()),
        };
        for event in events.iter().take(ready) {
            match event.data.u64() {
                TOKEN_SIGNAL => {
                    for signo in signals::read_signals(&signalfd)? {
                        match signo {
                            libc::SIGCHLD => {
                                supervisor::reap_and_dispatch(
                                    supervisor.as_mut(),
                                    &mut rt,
                                    Instant::now(),
                                );
                            }
                            libc::SIGTERM | libc::SIGPWR => {
                                log::info(format_args!(
                                    "received signal {signo}, shutting down (poweroff)"
                                ));
                                action = Action::PowerOff;
                                break 'outer;
                            }
                            libc::SIGINT | libc::SIGQUIT => {
                                log::info(format_args!(
                                    "received signal {signo}, shutting down (reboot)"
                                ));
                                action = Action::Reboot;
                                break 'outer;
                            }
                            other => {
                                log::warn(format_args!("unhandled signal {other}"));
                            }
                        }
                    }
                }
                TOKEN_TIMER => {
                    let expirations = drain_timerfd(&timerfd)?;
                    ticks += expirations;
                    if log_ticks {
                        log::info(format_args!("timer tick {ticks}"));
                    }
                    let now = Instant::now();
                    rt.logs.flush_drop_notices(now);
                    if let Some(sup) = supervisor.as_mut() {
                        sup.check_timers(&mut rt, now);
                    }
                    control_conns.expire(&rt.epoll, now);
                    if let Some(server) = &control_server {
                        let _ = control_conns.resume(&rt.epoll, server, TOKEN_CONTROL, now);
                    }
                }
                TOKEN_CONTROL => {
                    if let Some(server) = &control_server
                        && let Err(err) =
                            control_conns.accept_all(&rt.epoll, server, Instant::now())
                    {
                        log::warn(format_args!("control socket accept failed: {err}"));
                    }
                }
                token if Registry::Sockets.owns(token) => {
                    if let Some(sup) = supervisor.as_mut() {
                        sup.on_socket_event(token, &mut rt, Instant::now());
                    }
                }
                token if Registry::Control.owns(token) => {
                    if let Some(sup) = supervisor.as_mut()
                        && let Err(err) =
                            control_conns.handle_event(token, sup, &mut rt, Instant::now())
                    {
                        log::warn(format_args!("control connection error: {err}"));
                    }
                }
                token if Registry::Notify.owns(token) => match rt.notify.handle_event(token) {
                    Ok(Some((unit, message))) => {
                        if let Some(sup) = supervisor.as_mut() {
                            sup.on_notify(&unit, &message, &mut rt, Instant::now());
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        log::warn(format_args!("notify socket read failed: {err}"));
                    }
                },
                token if Registry::Logs.owns(token) => {
                    rt.logs.handle_event(&rt.epoll, token, Instant::now())?;
                }
                _ => {}
            }
        }
        control_conns.broadcast_events(&rt.epoll);
        events.clear();
    }

    // Stage 3: stop services in reverse order, drain logs, stop remaining
    // children, then unmount and hand control back to the kernel (or exit
    // cleanly in subreaper mode).
    if let Some(sup) = supervisor.as_mut() {
        sup.stop_all_blocking(&mut rt, Duration::from_millis(cfg.stop_grace_ms));
    }
    control_conns.cleanup(&rt.epoll);
    let _ = rt.logs.drain_all(&rt.epoll);
    let children_start = Instant::now();
    let reaped_children = rt.children.terminate_all(CHILD_STOP_GRACE);
    if !reaped_children.is_empty() {
        let elapsed = children_start.elapsed();
        if elapsed >= Duration::from_millis(200) {
            log::info(format_args!(
                "stopped {} remaining child(ren) in {}ms",
                reaped_children.len(),
                elapsed.as_millis()
            ));
        }
    }
    for child in reaped_children {
        log::info(format_args!("{}", child.describe()));
    }
    let _ = rt.logs.drain_all(&rt.epoll);

    // Remove the (now empty) cgroup base directory, sockets and notify sockets.
    if let Some(cg) = &cgroup_cleanup {
        let _ = cg.remove_base();
    }
    rt.sockets.cleanup(&rt.epoll);
    rt.notify.cleanup();
    if let Some(server) = &control_server {
        server.cleanup();
        if mode == RunMode::Subreaper
            && cfg.control_socket.is_none()
            && let Some(parent) = server.path().parent()
        {
            let _ = std::fs::remove_dir(parent);
        }
    }
    if mode == RunMode::Subreaper && cfg.enabled_dir.is_none() {
        let _ = std::fs::remove_dir_all(supervisor::resolve_enabled_dir(cfg, mode));
    }

    match mode {
        RunMode::Pid1 => {
            log::info(format_args!("unmounting early filesystems"));
            mounts::unmount_early();
            let sync_start = Instant::now();
            unsafe {
                libc::sync();
            }
            log::info(format_args!(
                "sync completed in {}ms",
                sync_start.elapsed().as_millis()
            ));
            let cmd = match action {
                Action::PowerOff => RebootCommand::PowerOff,
                Action::Reboot => RebootCommand::Restart,
            };
            log::info(format_args!("calling reboot syscall ({cmd:?})"));
            match rustix::system::reboot(cmd) {
                Ok(()) => {}
                Err(e) => {
                    log::error(format_args!("reboot syscall failed: {e}"));
                }
            }
            // PID 1 must never return to the kernel: exiting PID 1 panics the
            // kernel. If reboot failed, stay alive forever.
            loop {
                std::thread::park();
            }
        }
        RunMode::Subreaper => {
            log::info(format_args!("subreaper mode: exiting cleanly"));
            Ok(0)
        }
    }
}
