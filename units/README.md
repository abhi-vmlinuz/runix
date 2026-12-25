# Unit fixtures

Real `.service` files used by the parser and DAG tests in `runix-core`.
They are intentionally kept verbatim so the parser is tested against
directives and syntax that real systems ship, including directives outside
the MVP scope (which must be ignored with a warning, not rejected).

| File | Source |
| :--- | :--- |
| `sshd.service` | `/usr/lib/systemd/system/sshd.service` on Fedora 45 (OpenSSH) |
| `chronyd.service` | `/usr/lib/systemd/system/chronyd.service` on Fedora 45 (chrony) |
| `getty@.service` | `/usr/lib/systemd/system/getty@.service` on Fedora 45 (systemd) |
| `dbus-broker.service` | `/usr/lib/systemd/system/dbus-broker.service` on Fedora 45 (dbus-broker; Alias=dbus.service) |
| `nginx.service` | Standard nginx package unit (nginx.org / distro packaging) |
| `oneshot.service` | Written for runix, demonstrates `Type=oneshot` |
| `boot-demo.service` | Written for runix, used by the Tier 2 VM boot test; ignores SIGTERM so shutdown exercises `cgroup.kill` |

`getty@.service` is a template unit: the tests load it as
`getty@ttyS0.service`.
