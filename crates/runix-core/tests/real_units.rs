//! Parse the real upstream `.service` fixtures in `units/` and exercise the
//! DAG over them. These tests are the "real systemd units early" guard: if a
//! directive or syntax pattern breaks parsing, we find out here.

use runix_core::units::{
    GraphError, RequirementKind, RestartPolicy, ServiceType, StandardInput, StandardOutput,
    UnitGraph, UnitLoader, parse_unit, parse_unit_with_env_file_reader,
};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

fn units_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../units")
}

fn read_unit(name: &str) -> String {
    fs::read_to_string(units_dir().join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"))
}

#[test]
fn sshd_unit_parses() {
    let unit = parse_unit("sshd.service", &read_unit("sshd.service")).unwrap();
    assert_eq!(unit.name, "sshd.service");
    assert_eq!(
        unit.unit.description.as_deref(),
        Some("OpenSSH server daemon")
    );
    assert_eq!(
        unit.unit.after,
        vec!["network.target", "sshd-keygen.target"]
    );
    assert_eq!(
        unit.unit.wants,
        vec!["sshd-keygen.target", "ssh-host-keys-migration.service"]
    );
    assert_eq!(unit.service.service_type, ServiceType::Notify);
    assert_eq!(unit.service.restart, RestartPolicy::OnFailure);
    assert_eq!(unit.service.restart_sec, Duration::from_secs(42));
    // Environment=OPTIONS= + optional EnvironmentFile missing -> $OPTIONS drops
    assert_eq!(
        unit.service.environment.get("OPTIONS").map(String::as_str),
        Some("")
    );
    assert_eq!(unit.service.exec_start[0].executable, "/usr/sbin/sshd");
    assert_eq!(
        unit.service.exec_start[0].argv,
        vec!["/usr/sbin/sshd", "-D"]
    );
    assert_eq!(
        unit.service.exec_reload[0].argv,
        vec!["/bin/kill", "-HUP", "$MAINPID"]
    );
    assert_eq!(unit.service.environment_files.len(), 1);
    assert!(unit.service.environment_files[0].optional);
    assert_eq!(
        unit.service.environment_files[0].path,
        "/etc/sysconfig/sshd"
    );
    assert!(
        unit.warnings
            .iter()
            .any(|w| w.contains("[Unit] Documentation"))
    );
    assert!(
        unit.warnings
            .iter()
            .any(|w| w.contains("[Service] KillMode"))
    );
}

#[test]
fn sshd_environment_file_overrides_environment_and_expands_exec() {
    let text = read_unit("sshd.service");
    let unit = parse_unit_with_env_file_reader("sshd.service", &text, &mut |path| {
        if path == "/etc/sysconfig/sshd" {
            Some("OPTIONS=\"-4 -p 2222\"\n".to_string())
        } else {
            None
        }
    })
    .unwrap();
    assert_eq!(
        unit.service.environment.get("OPTIONS").map(String::as_str),
        Some("-4 -p 2222")
    );
    assert_eq!(
        unit.service.exec_start[0].argv,
        vec!["/usr/sbin/sshd", "-D", "-4", "-p", "2222"]
    );
}

#[test]
fn chronyd_unit_parses_with_many_unsupported_directives() {
    let unit = parse_unit("chronyd.service", &read_unit("chronyd.service")).unwrap();
    assert_eq!(unit.unit.description.as_deref(), Some("NTP client/server"));
    assert_eq!(
        unit.unit.after,
        vec!["ntpdate.service", "sntp.service", "ntpd.service"]
    );
    assert_eq!(unit.service.service_type, ServiceType::Notify);
    assert_eq!(
        unit.service.pid_file.as_deref(),
        Some("/run/chrony/chronyd.pid")
    );
    assert_eq!(
        unit.service.exec_start[0].argv,
        vec!["/usr/sbin/chronyd", "-n"]
    );
    assert_eq!(
        unit.service.environment.get("OPTIONS").map(String::as_str),
        Some("")
    );
    assert_eq!(unit.install.wanted_by, vec!["multi-user.target"]);
    assert_eq!(
        unit.service.protect_system,
        runix_core::units::ProtectSystem::Strict
    );
    assert!(unit.service.private_tmp);
    assert!(!unit.service.no_new_privileges); // overridden by NoNewPrivileges=no on line 44
    assert!(unit.service.capability_bounding_set.is_some());
    assert!(unit.service.read_write_paths.len() >= 4);
    for expected in [
        "Conflicts",
        "ConditionCapability",
        "SystemCallFilter",
        "DevicePolicy",
        "RestrictAddressFamilies",
    ] {
        assert!(
            unit.warnings.iter().any(|w| w.contains(expected)),
            "expected warning for {expected}; warnings: {:?}",
            unit.warnings
        );
    }
    // Every remaining hardening directive must be a warning, never an error.
    assert!(unit.warnings.len() >= 15);
}

#[test]
fn getty_template_instantiates_and_maps_type_idle() {
    let loader = UnitLoader::new(vec![units_dir()]);
    let unit = loader.load("getty@ttyS0.service").unwrap();
    assert_eq!(unit.name, "getty@ttyS0.service");
    assert_eq!(unit.unit.description.as_deref(), Some("Getty on ttyS0"));
    assert_eq!(unit.service.service_type, ServiceType::Simple);
    assert!(
        unit.warnings
            .iter()
            .any(|w| w.contains("Type=idle mapped to simple"))
    );
    assert_eq!(unit.service.restart, RestartPolicy::Always);
    assert_eq!(unit.service.restart_sec, Duration::ZERO);
    let exec = &unit.service.exec_start[0];
    assert!(exec.flags.ignore_failure);
    // ${TERM} is unset in the unit environment, so the word disappears.
    assert_eq!(
        exec.argv,
        vec!["/usr/sbin/agetty", "--noreset", "--noclear", "-"]
    );
    assert_eq!(unit.unit.before, vec!["getty.target", "rescue.service"]);
    assert_eq!(unit.service.standard_input, StandardInput::Tty);
    assert_eq!(unit.service.standard_output, StandardOutput::Tty);
    assert_eq!(unit.service.tty_path.as_deref(), Some("/dev/ttyS0"));
    assert_eq!(unit.unit.condition_path_exists.len(), 1);
    assert_eq!(unit.unit.condition_path_exists[0].path, "/dev/tty0");
    assert!(!unit.unit.condition_path_exists[0].negated);
    for expected in [
        "UtmpIdentifier",
        "UnsetEnvironment",
        "ImportCredential",
        "[Install] Alias",
        "[Install] DefaultInstance",
    ] {
        assert!(
            unit.warnings.iter().any(|w| w.contains(expected)),
            "expected warning for {expected}; warnings: {:?}",
            unit.warnings
        );
    }
}

#[test]
fn nginx_unit_parses() {
    let unit = parse_unit("nginx.service", &read_unit("nginx.service")).unwrap();
    assert_eq!(unit.service.service_type, ServiceType::Forking);
    assert_eq!(unit.service.pid_file.as_deref(), Some("/run/nginx.pid"));
    assert_eq!(unit.service.exec_start_pre.len(), 2);
    assert_eq!(
        unit.service.exec_start_pre[0].argv,
        vec!["/usr/bin/rm", "-f", "/run/nginx.pid"]
    );
    assert_eq!(
        unit.service.exec_start_pre[1].argv,
        vec!["/usr/sbin/nginx", "-t"]
    );
    assert_eq!(unit.service.exec_start[0].argv, vec!["/usr/sbin/nginx"]);
    assert_eq!(
        unit.service.exec_reload[0].argv,
        vec!["/bin/kill", "-s", "HUP", "$MAINPID"]
    );
    assert_eq!(unit.unit.wants, vec!["network-online.target"]);
    assert_eq!(
        unit.unit.after,
        vec![
            "network-online.target",
            "remote-fs.target",
            "nss-lookup.target"
        ]
    );
    // TimeoutStopSec and PrivateTmp are supported directives now; the rest are still ignored.
    assert_eq!(unit.service.timeout_stop, Some(Duration::from_secs(5)));
    assert_eq!(unit.service.timeout_start, None);
    assert!(unit.service.private_tmp);
    for expected in ["KillSignal", "KillMode"] {
        assert!(unit.warnings.iter().any(|w| w.contains(expected)));
    }
}

#[test]
fn dbus_broker_unit_parses_and_maps_notify_reload() {
    let unit = parse_unit("dbus-broker.service", &read_unit("dbus-broker.service")).unwrap();
    assert_eq!(unit.service.service_type, ServiceType::Notify);
    assert!(
        unit.warnings
            .iter()
            .any(|w| w.contains("Type=notify-reload mapped to notify"))
    );
    assert_eq!(unit.unit.after, vec!["dbus.socket"]);
    assert_eq!(unit.unit.before, vec!["basic.target", "shutdown.target"]);
    assert_eq!(unit.unit.requires, vec!["dbus.socket"]);
    assert_eq!(
        unit.service.exec_start[0].argv,
        vec![
            "/usr/bin/dbus-broker-launch",
            "--scope",
            "system",
            "--audit"
        ]
    );
    assert_eq!(
        unit.service.protect_system,
        runix_core::units::ProtectSystem::Full
    );
    assert!(unit.service.private_tmp);
    assert!(unit.service.private_devices);
    for expected in [
        "DefaultDependencies",
        "Conflicts",
        "Sockets",
        "OOMScoreAdjust",
        "LimitNOFILE",
        "[Install] Alias",
    ] {
        assert!(
            unit.warnings.iter().any(|w| w.contains(expected)),
            "expected warning for {expected}; warnings: {:?}",
            unit.warnings
        );
    }
}

#[test]
fn oneshot_unit_parses() {
    let unit = parse_unit("oneshot.service", &read_unit("oneshot.service")).unwrap();
    assert_eq!(unit.service.service_type, ServiceType::Oneshot);
    assert_eq!(
        unit.service.exec_start[0].argv,
        vec!["/bin/sh", "-c", "echo runix oneshot done"]
    );
    assert!(unit.is_wanted_by("multi-user.target"));
}

#[test]
fn loader_loads_all_concrete_fixtures_and_skips_template() {
    let loader = UnitLoader::new(vec![units_dir()]);
    let units = loader.load_all().unwrap();
    let names: Vec<&str> = units.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "boot-demo.service",
            "chronyd.service",
            "dbus-broker.service",
            "drm.service",
            "nginx.service",
            "niri-capture.service",
            "niri.service",
            "oneshot.service",
            "seatd.service",
            "sshd.service",
            "sway.service"
        ]
    );
}

#[test]
fn graph_over_real_units_with_ordering_and_requirements() {
    let loader = UnitLoader::new(vec![units_dir()]);
    let mut units = loader.load_all().unwrap();
    units.push(loader.load("getty@ttyS0.service").unwrap());
    // Add a synthetic unit that depends on two real ones.
    let app = parse_unit(
        "app.service",
        r#"
[Unit]
Description=Application
After=sshd.service chronyd.service
Requires=sshd.service
Wants=chronyd.service

[Service]
Type=simple
ExecStart=/usr/bin/app
"#,
    )
    .unwrap();
    units.push(app);

    let graph = UnitGraph::from_units(units);
    // dbus-broker has After=dbus.socket (not loaded) -> ignored for ordering,
    // but Requires=dbus.socket is reported as a missing requirement.
    assert_eq!(graph.len(), 13);
    let missing = graph.missing_requirements();
    assert!(missing.contains(&(
        "dbus-broker.service".to_string(),
        "dbus.socket".to_string(),
        RequirementKind::Requires
    )));
    assert!(missing.contains(&(
        "sshd.service".to_string(),
        "sshd-keygen.target".to_string(),
        RequirementKind::Wants
    )));
    assert!(missing.contains(&(
        "sshd.service".to_string(),
        "ssh-host-keys-migration.service".to_string(),
        RequirementKind::Wants
    )));
    assert!(missing.contains(&(
        "nginx.service".to_string(),
        "network-online.target".to_string(),
        RequirementKind::Wants
    )));
    assert_eq!(missing.len(), 4);
    assert_eq!(
        graph.dependents_of("sshd.service"),
        vec![("app.service".to_string(), RequirementKind::Requires)]
    );
    assert_eq!(
        graph.dependents_of("chronyd.service"),
        vec![("app.service".to_string(), RequirementKind::Wants)]
    );

    let order = graph.start_order().unwrap();
    assert_eq!(order.len(), 13);
    let pos = |name: &str| order.iter().position(|u| u == name).unwrap();
    assert!(pos("sshd.service") < pos("app.service"));
    assert!(pos("chronyd.service") < pos("app.service"));
    // niri/sway ordering dependencies from their real unit files.
    assert!(pos("seatd.service") < pos("niri.service"));
    assert!(pos("drm.service") < pos("niri.service"));
    assert!(pos("seatd.service") < pos("sway.service"));
    assert!(pos("drm.service") < pos("sway.service"));
    assert!(pos("niri.service") < pos("niri-capture.service"));
    // Deterministic alphabetical order among the units without ordering edges.
    let rest: Vec<&str> = order
        .iter()
        .filter(|u| {
            !matches!(
                u.as_str(),
                "sshd.service"
                    | "chronyd.service"
                    | "app.service"
                    | "niri-capture.service"
                    | "niri.service"
                    | "sway.service"
            )
        })
        .map(String::as_str)
        .collect();
    let mut sorted = rest.clone();
    sorted.sort();
    assert_eq!(rest, sorted);

    let reverse = graph.stop_order().unwrap();
    assert_eq!(reverse, order.iter().rev().cloned().collect::<Vec<_>>());
}

#[test]
fn graph_cycle_fixture_is_detected() {
    let text = |after: &str| {
        format!("[Unit]\nAfter={after}\n[Service]\nType=oneshot\nExecStart=/bin/true\n")
    };
    let units = vec![
        parse_unit("a.service", &text("b.service")).unwrap(),
        parse_unit("b.service", &text("c.service")).unwrap(),
        parse_unit("c.service", &text("a.service")).unwrap(),
    ];
    let graph = UnitGraph::from_units(units);
    let err = graph.start_order().unwrap_err();
    let GraphError::Cycle { path } = err;
    assert_eq!(path.first(), path.last());
    assert_eq!(path.len(), 4);
}
