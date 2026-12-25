# Protected paths

Levels:
- frozen: do not edit. Stop and ask the user. The pre-commit check blocks the commit.
- stable: editable only with a DECISIONS.md entry in the same commit.
Everything not listed is free to change inside the task's scope fence.

frozen: Overview.md | specification of runix; changes are user decisions
stable: crates/runix-core/src/units/mod.rs | internal Unit IR + parser contract consumed by loader, graph and supervisor
stable: crates/runix-core/src/protocol.rs | wire protocol shared by runix and runixctl
stable: crates/runix-core/src/state.rs | ServiceState machine, restart backoff and start limiter constants
stable: units/sshd.service | verbatim Fedora 45 upstream unit fixture
stable: units/chronyd.service | verbatim Fedora 45 upstream unit fixture
stable: units/getty@.service | verbatim Fedora 45 upstream unit fixture
stable: units/dbus-broker.service | verbatim Fedora 45 upstream unit fixture
stable: units/nginx.service | standard upstream nginx package unit fixture
stable: scripts/boot-test.sh | in-VM test harness contract with scripts/virsh-test.sh
stable: scripts/rootfs-boot-test.sh | in-VM rootfs test harness contract with scripts/virsh-rootfs-test.sh
