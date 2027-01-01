use super::*;
use runix_core::cli::Config;
use runix_core::units::parse_unit;

fn unit(name: &str, text: &str) -> Unit {
    parse_unit(name, text).unwrap()
}

fn loader() -> UnitLoader {
    UnitLoader::new(vec![])
}

#[test]
fn supervisor_builds_order_and_skips_missing_requires() {
    let units = vec![
        unit(
            "a.service",
            "[Unit]\nAfter=b.service\nRequires=b.service\n[Service]\nExecStart=/bin/true\n",
        ),
        unit(
            "b.service",
            "[Service]\nType=oneshot\nExecStart=/bin/true\n",
        ),
        unit(
            "c.service",
            "[Unit]\nRequires=missing.service\n[Service]\nExecStart=/bin/true\n",
        ),
    ];
    let sup = Supervisor::new(
        units,
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    assert_eq!(sup.services.len(), 3);
    assert_eq!(
        sup.order,
        vec![
            "b.service".to_string(),
            "a.service".to_string(),
            "c.service".to_string()
        ]
    );
    assert_eq!(
        sup.predecessors.get("a.service").unwrap(),
        &vec!["b.service".to_string()]
    );
    let c = sup.services.get("c.service").unwrap();
    assert_eq!(c.unit.unit.requires, vec!["missing.service"]);
}

#[test]
fn supervisor_reports_dependency_cycle() {
    let units = vec![
        unit(
            "a.service",
            "[Unit]\nAfter=b.service\n[Service]\nExecStart=/bin/true\n",
        ),
        unit(
            "b.service",
            "[Unit]\nAfter=a.service\n[Service]\nExecStart=/bin/true\n",
        ),
    ];
    let err = match Supervisor::new(
        units,
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    ) {
        Ok(_) => panic!("expected cycle error"),
        Err(err) => err,
    };
    assert!(err.starts_with("dependency cycle: "), "{err}");
    assert!(err.contains("a.service"));
    assert!(err.contains("b.service"));
}

#[test]
fn next_deadline_is_minimum() {
    let units = vec![unit("a.service", "[Service]\nExecStart=/bin/true\n")];
    let mut sup = Supervisor::new(
        units,
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    assert_eq!(sup.next_deadline(), None);
    let t1 = Instant::now() + Duration::from_secs(5);
    let t2 = Instant::now() + Duration::from_secs(2);
    sup.services.get_mut("a.service").unwrap().restart_deadline = Some(t1);
    assert_eq!(sup.next_deadline(), Some(t1));
    sup.services.get_mut("a.service").unwrap().restart_deadline = Some(t2);
    assert_eq!(sup.next_deadline(), Some(t2));
    let t3 = t2 - Duration::from_secs(1);
    sup.services.get_mut("a.service").unwrap().start_deadline = Some(t3);
    assert_eq!(sup.next_deadline(), Some(t3));
    sup.services.get_mut("a.service").unwrap().stop_phase = Some(StopPhase::Terminate {
        deadline: t3 - Duration::from_millis(1),
    });
    assert_eq!(sup.next_deadline(), Some(t3 - Duration::from_millis(1)));
}

#[test]
fn read_only_control_queries_do_not_load_units_or_touch_files() {
    let dir = std::env::temp_dir().join(format!(
        "runix-readonly-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("unloaded.service"),
        "[Service]\nType=simple\nExecStart=/bin/true\n",
    )
    .unwrap();
    let units = vec![unit(
        "loaded.service",
        "[Unit]\nDescription=Loaded\n[Service]\nType=simple\nExecStart=/bin/true\n",
    )];
    let sup = Supervisor::new(
        units,
        None,
        UnitLoader::new(vec![dir.clone()]),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    let logs = LogRegistry::new();
    let now = Instant::now();

    let Response::Ok(lines) = sup.handle_read_only(&Request::Status, &logs, now) else {
        panic!("STATUS should be readable");
    };
    assert!(lines.iter().any(|line| line.starts_with("loaded.service")));
    assert!(matches!(
        sup.handle_read_only(&Request::Blame, &logs, now),
        Response::Ok(_)
    ));

    let Response::Ok(details) =
        sup.handle_read_only(&Request::StatusUnit("loaded".into()), &logs, now)
    else {
        panic!("loaded STATUS should be readable");
    };
    assert!(details.iter().any(|line| line.contains("(loaded)")));
    assert!(!details.iter().any(|line| line.contains("enabled)")));

    // Non-root STATUS of an installed but unloaded unit must not load it.
    let unloaded = sup.handle_read_only(&Request::StatusUnit("unloaded".into()), &logs, now);
    assert_eq!(
        unloaded,
        Response::Err("unit not loaded: unloaded.service".to_string())
    );
    assert!(!sup.services.contains_key("unloaded.service"));

    // Invalid names are rejected without any filesystem lookup.
    let bad = sup.handle_read_only(&Request::StatusUnit("../../etc/passwd".into()), &logs, now);
    assert!(matches!(bad, Response::Err(err) if err.starts_with("invalid unit name:")));

    for request in [
        Request::Start("loaded".into()),
        Request::Stop("loaded".into()),
        Request::Restart("loaded".into()),
        Request::Reload("loaded".into()),
        Request::Enable("loaded".into()),
        Request::Disable("loaded".into()),
        Request::Cat("loaded".into()),
        Request::Override("loaded".into()),
        Request::PowerOff,
        Request::Reboot,
    ] {
        assert_eq!(
            sup.handle_read_only(&request, &logs, now),
            Response::Err("permission denied: root required".to_string()),
            "{request:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shutdown_cancels_pending_restart_after_stop() {
    let units = vec![unit(
        "app.service",
        "[Service]\nType=simple\nRestart=no\nExecStart=/bin/true\n",
    )];
    let mut sup = Supervisor::new(
        units,
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    let epoll = rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC).unwrap();
    let mut rt = Runtime {
        children: ChildTable::new(),
        logs: LogRegistry::new(),
        epoll,
        notify: NotifyRegistry::new(RunMode::Subreaper),
        sockets: SocketRegistry::new(),
        stop_grace: Duration::from_millis(20),
    };
    {
        let service = sup.services.get_mut("app.service").unwrap();
        service.state = ServiceState::Running;
        service.restart_after_stop = true;
    }
    sup.stop_all_blocking(&mut rt, Duration::from_millis(20));
    let service = sup.services.get("app.service").unwrap();
    assert_eq!(service.state, ServiceState::Stopped);
    assert!(service.pid.is_none());
    assert!(!sup.pending_starts.contains("app.service"));
}

#[test]
fn request_unit_names_reject_paths() {
    assert_eq!(
        request_unit_name("sshd").unwrap(),
        "sshd.service".to_string()
    );
    assert_eq!(
        request_unit_name("getty@ttyS0.service").unwrap(),
        "getty@ttyS0.service".to_string()
    );
    for bad in ["../escape", "dir/escape", ".", "..", ".hidden", "a b"] {
        assert!(
            request_unit_name(bad)
                .unwrap_err()
                .starts_with("invalid unit name:")
        );
    }
}

#[test]
fn status_overview_and_unit_details_format() {
    let units = vec![
        unit(
            "a.service",
            "[Unit]\nDescription=Alpha service\n[Service]\nExecStart=/bin/true\n",
        ),
        unit(
            "niri.service",
            "[Unit]\nDescription=Niri compositor\n[Service]\nUser=arch\nExecStart=/bin/true\n",
        ),
    ];
    let sup = Supervisor::new(
        units,
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    let overview = sup.status_overview_lines(Instant::now(), true);
    assert!(overview[0].starts_with("UNIT"), "{overview:?}");
    assert!(overview[0].contains("STATE"), "{overview:?}");
    assert!(overview[0].contains("PID"), "{overview:?}");
    assert!(overview[0].contains("UPTIME"), "{overview:?}");
    assert!(overview[0].contains("MEM"), "{overview:?}");
    assert!(overview[0].contains("DESCRIPTION"), "{overview:?}");
    assert!(overview.contains(&"SYSTEM".to_string()), "{overview:?}");
    assert!(
        overview.contains(&"USER (arch)".to_string()),
        "{overview:?}"
    );
    assert!(
        overview.iter().any(|line| line.starts_with("a.service")
            && line.contains("stopped")
            && line.contains("Alpha service")),
        "{overview:?}"
    );
    assert!(
        overview
            .iter()
            .any(|line| line.starts_with("Summary: 2 units (2 stopped)")),
        "{overview:?}"
    );
    let service = sup.services.get("a.service").unwrap();
    let logs = LogRegistry::new();
    let details = sup.unit_status_lines(service, &logs, Instant::now(), true);
    let report =
        runix_core::protocol::UnitStatusReport::decode(&details).expect("structured status");
    assert_eq!(report.header, "○ a.service — Alpha service");
    assert_eq!(report.state, "stopped");
    assert_eq!(report.state_summary, "stopped");
    assert!(
        report.unit_line.starts_with("Unit: ") && report.unit_line.ends_with("(disabled)"),
        "{report:?}"
    );
    assert!(
        report
            .process
            .iter()
            .any(|line| line.starts_with("Memory: ") && line.contains("Processes: ")),
        "{report:?}"
    );
    assert!(
        report.process.iter().any(|line| line == "Last exit: -"),
        "{report:?}"
    );
    assert!(
        report
            .deps
            .iter()
            .any(|(label, value)| label == "Requires" && value == "-"),
        "{report:?}"
    );
}

#[test]
fn activation_blocks_until_oneshot_completes() {
    let units = vec![
        unit(
            "dep.service",
            "[Service]\nType=oneshot\nExecStart=/bin/true\n",
        ),
        unit(
            "app.service",
            "[Unit]\nAfter=dep.service\n[Service]\nExecStart=/bin/true\n",
        ),
    ];
    let mut sup = Supervisor::new(
        units,
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    // A pending dependency blocks.
    sup.pending_starts.insert("dep.service".to_string());
    assert!(sup.activation_blocks("dep.service"));
    sup.pending_starts.remove("dep.service");
    // Running oneshot with a live pid is still activating.
    {
        let dep = sup.services.get_mut("dep.service").unwrap();
        dep.state = ServiceState::Running;
        dep.pid = Some(123);
    }
    assert!(sup.activation_blocks("dep.service"));
    // Oneshot finished (stopped, no pid): no longer blocks.
    {
        let dep = sup.services.get_mut("dep.service").unwrap();
        dep.pid = None;
        dep.state = ServiceState::Stopped;
    }
    assert!(!sup.activation_blocks("dep.service"));
    // Simple service running with pid: activated, does not block.
    {
        let app = sup.services.get_mut("app.service").unwrap();
        app.state = ServiceState::Running;
        app.pid = Some(124);
    }
    assert!(!sup.activation_blocks("app.service"));
    // Notify service still starting blocks.
    {
        let app = sup.services.get_mut("app.service").unwrap();
        app.state = ServiceState::Starting;
    }
    assert!(sup.activation_blocks("app.service"));
}

#[test]
fn on_notify_reconciles_valid_mainpid_and_rejects_bogus() {
    let units = vec![unit(
        "svc.service",
        "[Service]\nType=notify\nExecStart=/bin/true\n",
    )];
    let mut sup = Supervisor::new(
        units,
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    let mut rt = Runtime {
        children: ChildTable::new(),
        logs: LogRegistry::new(),
        epoll: rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC).unwrap(),
        notify: NotifyRegistry::new(RunMode::Subreaper),
        sockets: SocketRegistry::new(),
        stop_grace: Duration::from_secs(1),
    };
    let self_pid = std::process::id();
    {
        let svc = sup.services.get_mut("svc.service").unwrap();
        svc.state = ServiceState::Starting;
        svc.pid = Some(self_pid);
    }
    let msg = |pairs: Vec<(String, String)>| crate::notify::NotifyMessage {
        sender: self_pid as i32,
        pairs,
    };
    // Reject invalid / zero PID values from an authorized sender.
    sup.on_notify(
        "svc.service",
        &msg(vec![("MAINPID".into(), "notanumber".into())]),
        &mut rt,
        Instant::now(),
    );
    sup.on_notify(
        "svc.service",
        &msg(vec![("MAINPID".into(), "0".into())]),
        &mut rt,
        Instant::now(),
    );
    sup.on_notify(
        "svc.service",
        &msg(vec![("MAINPID".into(), "2".into())]),
        &mut rt,
        Instant::now(),
    );
    assert_eq!(sup.services["svc.service"].pid, Some(self_pid));
    // READY=1 from the service process transitions it to running.
    sup.on_notify(
        "svc.service",
        &msg(vec![("READY".into(), "1".into())]),
        &mut rt,
        Instant::now(),
    );
    assert_eq!(sup.services["svc.service"].pid, Some(self_pid));
    assert_eq!(sup.services["svc.service"].state, ServiceState::Running);
    // A sender outside the unit is rejected.
    sup.on_notify(
        "svc.service",
        &crate::notify::NotifyMessage {
            sender: 2,
            pairs: vec![("STATUS".into(), "spoofed".into())],
        },
        &mut rt,
        Instant::now(),
    );
}

#[test]
fn pidfile_reader_is_bounded_nonblocking_and_rejects_nonregular_files() {
    let dir = std::env::temp_dir().join(format!(
        "runix-pidfile-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let good = dir.join("good.pid");
    std::fs::write(&good, "4242\n").unwrap();
    assert_eq!(read_pid_file_once(good.to_str().unwrap()).unwrap(), 4242);
    let big = dir.join("big.pid");
    std::fs::write(&big, "1".repeat(1000)).unwrap();
    assert!(read_pid_file_once(big.to_str().unwrap()).is_err());
    let zero = dir.join("zero.pid");
    std::fs::write(&zero, "0\n").unwrap();
    assert!(read_pid_file_once(zero.to_str().unwrap()).is_err());
    let fifo = dir.join("fifo.pid");
    let fifo_c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
    let started = Instant::now();
    assert!(read_pid_file_once(fifo.to_str().unwrap()).is_err());
    assert!(started.elapsed() < Duration::from_millis(200));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn type_dbus_orders_after_dbus_bus_unit() {
    let dbus = parse_unit(
        "dbus-broker.service",
        "[Unit]\nDescription=bus\n[Service]\nType=notify\nExecStart=/bin/true\n",
    )
    .unwrap();
    let ppd = parse_unit(
        "power-profiles-daemon.service",
        "[Unit]\nDescription=ppd\n[Service]\nType=dbus\nExecStart=/bin/true\n",
    )
    .unwrap();
    let plain = parse_unit(
        "plain.service",
        "[Unit]\nDescription=plain\n[Service]\nType=simple\nExecStart=/bin/true\n",
    )
    .unwrap();
    assert!(ppd.service.is_dbus);
    assert!(!plain.service.is_dbus);
    let sup = Supervisor::new(
        vec![ppd, dbus, plain],
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    assert!(
        sup.predecessors["power-profiles-daemon.service"]
            .contains(&"dbus-broker.service".to_string())
    );
    let bus_pos = sup
        .order
        .iter()
        .position(|u| u == "dbus-broker.service")
        .unwrap();
    let ppd_pos = sup
        .order
        .iter()
        .position(|u| u == "power-profiles-daemon.service")
        .unwrap();
    assert!(bus_pos < ppd_pos, "order: {:?}", sup.order);
    assert!(!sup.predecessors.contains_key("plain.service"));
}

#[test]
fn type_dbus_does_not_create_cycle_with_explicit_before() {
    let dbus = parse_unit(
        "dbus.service",
        "[Unit]\nDescription=bus\n[Service]\nType=simple\nExecStart=/bin/true\n",
    )
    .unwrap();
    let early = parse_unit(
        "early.service",
        "[Unit]\nBefore=dbus.service\n[Service]\nType=dbus\nExecStart=/bin/true\n",
    )
    .unwrap();
    let sup = Supervisor::new(
        vec![dbus, early],
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    assert!(
        !sup.predecessors
            .get("early.service")
            .is_some_and(|p| p.contains(&"dbus.service".to_string()))
    );
}

#[test]
fn exec_start_pre_failure_preserves_exit_code() {
    let svc = parse_unit(
        "pre.service",
        "[Service]\nExecStartPre=/bin/false\nExecStart=/bin/true\n",
    )
    .unwrap();
    let mut sup = Supervisor::new(
        vec![svc],
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    let mut rt = Runtime {
        children: ChildTable::new(),
        logs: LogRegistry::new(),
        epoll: rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC).unwrap(),
        notify: NotifyRegistry::new(RunMode::Subreaper),
        sockets: SocketRegistry::new(),
        stop_grace: Duration::from_secs(1),
    };
    {
        let service = sup.services.get_mut("pre.service").unwrap();
        service.state = ServiceState::Starting;
        service.pre_pid = Some(4242);
        service.pre_index = 0;
    }
    sup.on_child_exit(4242, Some(ChildExit::Exited(23)), Instant::now(), &mut rt);
    let service = &sup.services["pre.service"];
    assert_eq!(service.state, ServiceState::Failed);
    assert_eq!(service.last_exit, Some(ChildExit::Exited(23)));
    assert!(service.last_exit_at.is_some());
}

#[test]
fn enable_handles_templates_also_and_rejects_bare_template() {
    let base = std::env::temp_dir().join(format!(
        "runix-enable-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let unit_dir = base.join("units");
    let enabled_dir = base.join("enabled");
    std::fs::create_dir_all(&unit_dir).unwrap();
    std::fs::write(
        unit_dir.join("app@.service"),
        "[Service]\nExecStart=/bin/echo %i\n[Install]\nAlso=app@%i.socket missing.service\n",
    )
    .unwrap();
    std::fs::write(
        unit_dir.join("app@.socket"),
        "[Socket]\nListenStream=/run/app-%i.sock\n[Install]\nAlso=app@%i.service\n",
    )
    .unwrap();

    let loader = UnitLoader::new(vec![unit_dir.clone()]);
    let mut sup = Supervisor::new(Vec::new(), None, loader, enabled_dir.clone()).unwrap();
    let mut rt = Runtime {
        children: ChildTable::new(),
        logs: LogRegistry::new(),
        epoll: rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC).unwrap(),
        notify: NotifyRegistry::new(RunMode::Subreaper),
        sockets: SocketRegistry::new(),
        stop_grace: Duration::from_secs(1),
    };

    // Bare template without instance must fail.
    let bare = sup.handle_request(
        &Request::Enable("app@.service".into()),
        &mut rt,
        Instant::now(),
    );
    assert!(matches!(bare, Response::Err(_)), "{bare:?}");

    // Concrete instance enables itself + expanded Also= socket without looping
    // on the reciprocal Also=, and warns on missing Also=.
    let resp = sup.handle_request(
        &Request::Enable("app@demo.service".into()),
        &mut rt,
        Instant::now(),
    );
    let Response::Ok(lines) = resp else {
        panic!("expected Ok, got {resp:?}");
    };
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("enabled app@demo.service -> ")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("enabled app@demo.socket -> ")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("Also= unit not found: missing.service")),
        "{lines:?}"
    );
    assert!(enabled_dir.join("app@demo.service").is_symlink());
    assert!(enabled_dir.join("app@demo.socket").is_symlink());

    // Reloading via enabled_dir instantiates %i = demo cleanly.
    let cfg = Config {
        unit_dirs: vec![unit_dir.clone()],
        enabled_dir: Some(enabled_dir.clone()),
        ..Config::default()
    };
    let loaded = load_units(&UnitLoader::new(vec![unit_dir]), &cfg, &enabled_dir).unwrap();
    let names: Vec<&str> = loaded.iter().map(|u| u.name.as_str()).collect();
    assert!(names.contains(&"app@demo.service"), "{names:?}");
    assert!(names.contains(&"app@demo.socket"), "{names:?}");
    let sock = loaded.iter().find(|u| u.name == "app@demo.socket").unwrap();
    assert_eq!(
        sock.socket.as_ref().unwrap().listen_stream,
        vec!["/run/app-demo.sock"]
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn enable_skips_dbus_activated_also_and_warns_direct() {
    let base = std::env::temp_dir().join(format!(
        "runix-dbus-enable-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let unit_dir = base.join("units");
    let enabled_dir = base.join("enabled");
    let dbus_dir = base.join("dbus");
    std::fs::create_dir_all(&unit_dir).unwrap();
    std::fs::create_dir_all(&dbus_dir).unwrap();
    std::fs::write(
        unit_dir.join("nm.service"),
        "[Service]\nExecStart=/bin/true\n[Install]\nAlso=nm-disp.service stub.service\n",
    )
    .unwrap();
    std::fs::write(
        unit_dir.join("nm-disp.service"),
        "[Service]\nExecStart=/bin/true\n",
    )
    .unwrap();
    std::fs::write(
        unit_dir.join("stub.service"),
        "[Service]\nExecStart=/bin/true\n",
    )
    .unwrap();
    std::fs::write(
        dbus_dir.join("org.freedesktop.nm_dispatcher.service"),
        "[D-BUS Service]\nName=org.freedesktop.nm_dispatcher\nExec=/usr/lib/nm-dispatcher\nSystemdService=nm-disp.service\n",
    )
    .unwrap();
    std::fs::write(
        dbus_dir.join("org.freedesktop.stub.service"),
        "[D-BUS Service]\nName=org.freedesktop.stub\nExec=/bin/false\nSystemdService=stub.service\n",
    )
    .unwrap();

    let loader = UnitLoader::new(vec![unit_dir]);
    let mut sup = Supervisor::new(Vec::new(), None, loader, enabled_dir.clone()).unwrap();
    sup.dbus_service_dirs = vec![dbus_dir];
    let mut rt = Runtime {
        children: ChildTable::new(),
        logs: LogRegistry::new(),
        epoll: rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC).unwrap(),
        notify: NotifyRegistry::new(RunMode::Subreaper),
        sockets: SocketRegistry::new(),
        stop_grace: Duration::from_secs(1),
    };

    let resp = sup.handle_request(
        &Request::Enable("nm.service".into()),
        &mut rt,
        Instant::now(),
    );
    let Response::Ok(lines) = resp else {
        panic!("expected Ok, got {resp:?}");
    };
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("enabled nm.service -> ")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("enabled stub.service -> ")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("skipped Also= nm-disp.service")
                && l.contains("org.freedesktop.nm_dispatcher.service")),
        "{lines:?}"
    );
    assert!(enabled_dir.join("nm.service").is_symlink());
    assert!(enabled_dir.join("stub.service").is_symlink());
    assert!(!enabled_dir.join("nm-disp.service").is_symlink());

    // Direct enable still succeeds, with a duplicate-daemon warning.
    let direct = sup.handle_request(
        &Request::Enable("nm-disp.service".into()),
        &mut rt,
        Instant::now(),
    );
    let Response::Ok(dlines) = direct else {
        panic!("expected Ok, got {direct:?}");
    };
    assert!(
        dlines
            .iter()
            .any(|l| l.starts_with("warning: nm-disp.service is D-Bus activated")),
        "{dlines:?}"
    );
    assert!(enabled_dir.join("nm-disp.service").is_symlink());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn blame_lines_sorts_slowest_first_and_handles_empty() {
    let units = vec![
        unit("fast.service", "[Service]\nExecStart=/bin/true\n"),
        unit("slow.service", "[Service]\nExecStart=/bin/true\n"),
        unit("mid.service", "[Service]\nExecStart=/bin/true\n"),
        unit("never.service", "[Service]\nExecStart=/bin/true\n"),
    ];
    let mut sup = Supervisor::new(
        units,
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    assert_eq!(
        sup.blame_lines(),
        vec!["no activation timings recorded yet".to_string()]
    );
    sup.services
        .get_mut("fast.service")
        .unwrap()
        .activation_duration = Some(Duration::from_millis(5));
    sup.services
        .get_mut("mid.service")
        .unwrap()
        .activation_duration = Some(Duration::from_millis(320));
    sup.services
        .get_mut("slow.service")
        .unwrap()
        .activation_duration = Some(Duration::from_millis(1450));
    let lines = sup.blame_lines();
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert!(
        lines[0].contains("TIME") && lines[0].contains("UNIT"),
        "{lines:?}"
    );
    assert!(
        lines[1].ends_with("slow.service") && lines[1].contains("1.45s"),
        "{lines:?}"
    );
    assert!(
        lines[2].ends_with("mid.service") && lines[2].contains("320.0ms"),
        "{lines:?}"
    );
    assert!(
        lines[3].ends_with("fast.service") && lines[3].contains("5.0ms"),
        "{lines:?}"
    );
    assert!(!lines.iter().any(|l| l.contains("never.service")));
}

#[test]
fn timer_deadlines_start_stop_and_skip_active_target() {
    let now = Instant::now();
    let t_unit = parse_unit(
        "tick.timer",
        "[Timer]\nOnBootSec=10s\nOnStartupSec=5s\nOnUnitActiveSec=20s\nUnit=job.service\n",
    )
    .unwrap();
    let t = t_unit.timer.as_ref().unwrap();
    assert_eq!(
        compute_timer_deadline(t, now, now, false, false, None),
        Some(now + Duration::from_secs(5))
    );
    assert_eq!(
        compute_timer_deadline(t, now, now, false, true, None),
        Some(now + Duration::from_secs(10))
    );
    assert_eq!(
        compute_timer_deadline(t, now, now, true, true, Some(now)),
        Some(now + Duration::from_secs(20))
    );

    let standalone = parse_unit("rep.timer", "[Timer]\nOnUnitActiveSec=15s\n").unwrap();
    assert_eq!(
        compute_timer_deadline(
            standalone.timer.as_ref().unwrap(),
            now,
            now,
            false,
            false,
            None
        ),
        Some(now + Duration::from_secs(15))
    );

    let job = unit(
        "job.service",
        "[Service]\nType=oneshot\nExecStart=/bin/true\n",
    );
    let mut sup = Supervisor::new(
        vec![t_unit, job],
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    let mut rt = Runtime {
        children: ChildTable::new(),
        logs: LogRegistry::new(),
        epoll: rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC).unwrap(),
        notify: NotifyRegistry::new(RunMode::Subreaper),
        sockets: SocketRegistry::new(),
        stop_grace: Duration::from_secs(1),
    };

    sup.start_service("tick.timer", &mut rt, now);
    assert_eq!(sup.services["tick.timer"].state, ServiceState::Running);
    assert!(sup.next_deadline().is_some());

    let status = sup.unit_status_lines(&sup.services["tick.timer"], &rt.logs, now, false);
    let report =
        runix_core::protocol::UnitStatusReport::decode(&status).expect("structured status");
    assert!(
        report
            .process
            .iter()
            .any(|l| l.contains("Type: timer · Triggers: job.service")),
        "{report:?}"
    );

    // Duplicate trigger suppression: when target is already running, firing
    // advances the timer without queuing another start.
    sup.services.get_mut("job.service").unwrap().state = ServiceState::Running;
    sup.services
        .get_mut("tick.timer")
        .unwrap()
        .timer_next_trigger = Some(now);
    sup.check_unit_timers(&mut rt, now + Duration::from_millis(10));
    assert!(!sup.pending_starts.contains("job.service"));
    assert!(
        sup.services["tick.timer"]
            .timer_next_trigger
            .is_some_and(|next| next > now)
    );

    // Stopping clears the pending deadline immediately.
    sup.begin_stop("tick.timer", &mut rt, Duration::from_secs(1), now);
    assert_eq!(sup.services["tick.timer"].state, ServiceState::Stopped);
    assert_eq!(sup.services["tick.timer"].timer_next_trigger, None);
}

#[test]
fn load_units_skips_missing_and_malformed_enabled_units_when_others_load() {
    let dir = std::env::temp_dir().join(format!(
        "runix-degraded-load-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let unit_dir = dir.join("units");
    let enabled_dir = dir.join("enabled");
    std::fs::create_dir_all(&unit_dir).unwrap();
    std::fs::create_dir_all(&enabled_dir).unwrap();

    std::fs::write(
        unit_dir.join("good.service"),
        "[Service]\nType=oneshot\nExecStart=/bin/true\n",
    )
    .unwrap();
    std::fs::write(unit_dir.join("broken.service"), "[Service\nnot valid").unwrap();
    symlink(
        unit_dir.join("good.service"),
        enabled_dir.join("good.service"),
    )
    .unwrap();
    symlink(
        unit_dir.join("broken.service"),
        enabled_dir.join("broken.service"),
    )
    .unwrap();
    symlink(
        unit_dir.join("missing.service"),
        enabled_dir.join("missing.service"),
    )
    .unwrap();

    let loaded = load_units(
        &UnitLoader::new(vec![unit_dir]),
        &Config::default(),
        &enabled_dir,
    )
    .unwrap();
    let names: Vec<&str> = loaded.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(names, vec!["good.service"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn load_units_errors_when_all_enabled_units_fail() {
    let dir = std::env::temp_dir().join(format!(
        "runix-all-bad-load-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let unit_dir = dir.join("units");
    let enabled_dir = dir.join("enabled");
    std::fs::create_dir_all(&unit_dir).unwrap();
    std::fs::create_dir_all(&enabled_dir).unwrap();

    symlink(
        unit_dir.join("missing.service"),
        enabled_dir.join("missing.service"),
    )
    .unwrap();
    let err = load_units(
        &UnitLoader::new(vec![unit_dir]),
        &Config::default(),
        &enabled_dir,
    )
    .unwrap_err();
    assert!(err.contains("missing.service"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn why_explains_failed_unit_and_blocked_dependent_without_loading() {
    let seatd = unit(
        "seatd.service",
        "[Service]\nType=simple\nExecStart=/bin/true\n",
    );
    let greetd = unit(
        "greetd.service",
        "[Unit]\nRequires=seatd.service\n[Service]\nType=simple\nExecStart=/bin/true\n",
    );
    let mut sup = Supervisor::new(
        vec![seatd, greetd],
        None,
        loader(),
        PathBuf::from("/nonexistent/runix-enabled"),
    )
    .unwrap();
    {
        let s = sup.services.get_mut("seatd.service").unwrap();
        s.state = ServiceState::Failed;
        s.last_reason = Some("exited with code 1".to_string());
    }
    let logs = LogRegistry::new();
    let now = Instant::now();
    let Response::Ok(lines) =
        sup.handle_read_only(&Request::Why(Some("greetd".into())), &logs, now)
    else {
        panic!("expected OK for WHY greetd");
    };
    assert_eq!(
        lines,
        vec![
            "greetd.service\tstopped\tblocked by failed required unit seatd.service (exited with code 1)"
        ]
    );
    let Response::Err(msg) =
        sup.handle_read_only(&Request::Why(Some("nope.service".into())), &logs, now)
    else {
        panic!("expected ERR for unloaded unit");
    };
    assert!(msg.contains("unit not loaded: nope.service"), "{msg}");
}
