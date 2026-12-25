#!/bin/sh
# Start the D-Bus system bus using dbus-broker without systemd socket units.
# systemd-socket-activate creates the listening socket with mode 0644, so we
# chmod it to 0666 before telling runix (via sd_notify) that this unit is ready.
mkdir -p /run/dbus
rm -f /run/dbus/system_bus_socket
/usr/bin/systemd-socket-activate \
    -l /run/dbus/system_bus_socket \
    /usr/bin/dbus-broker-launch --scope system --audit &
pid=$!
i=0
while [ ! -S /run/dbus/system_bus_socket ] && [ "$i" -lt 100 ]; do
    sleep 0.05
    i=$((i + 1))
done
chmod 0666 /run/dbus/system_bus_socket
/usr/bin/systemd-notify --ready --status="system bus socket ready" || true
wait "$pid"
