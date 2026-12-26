#!/bin/sh
# Start the D-Bus system bus.
#
# This used to launch dbus-broker-launch. dbus-broker-launch activates all
# services through the systemd manager (org.freedesktop.systemd1), which does
# not exist when runix is PID 1, so D-Bus activation failed (for example
# NetworkManager stalled while activating org.freedesktop.hostname1 and
# accounts-daemon was never started). Classic dbus-daemon performs activation
# itself from /usr/share/dbus-1/system-services/*.service and works without
# systemd.
#
# The unit name (dbus-broker.service) and script path are kept for
# compatibility with existing installations.
mkdir -p /run/dbus
rm -f /run/dbus/system_bus_socket /run/dbus/pid
/usr/bin/dbus-daemon --system --nofork --nopidfile &
pid=$!
i=0
while [ ! -S /run/dbus/system_bus_socket ] && [ "$i" -lt 100 ]; do
    sleep 0.05
    i=$((i + 1))
done
chmod 0666 /run/dbus/system_bus_socket 2>/dev/null || true
/usr/bin/runixctl notify --ready --status="system bus socket ready" || true
wait "$pid"
