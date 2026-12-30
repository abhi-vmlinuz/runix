#!/bin/sh
# Boot self-test executed by runix as PID 1 inside the Debian 13 (trixie)
# nocloud image. Uses POSIX sh so dash (/bin/sh on Debian) executes it cleanly.
echo "DEBIAN_TEST: begin"
status=0

# Confirm /bin/sh is dash (tests POSIX compatibility outside bash).
sh_target=$(readlink -f /bin/sh 2>/dev/null || true)
case "$sh_target" in
    *dash*) echo "DEBIAN_TEST: dash ok ($sh_target)" ;;
    *)
        echo "DEBIAN_TEST: dash unexpected ($sh_target)"
        status=1
        ;;
esac

for m in /proc /sys /dev /run /sys/fs/cgroup /dev/pts /dev/shm; do
    if grep -q " $m " /proc/mounts; then
        echo "DEBIAN_TEST: mount ok $m"
    else
        echo "DEBIAN_TEST: mount MISSING $m"
        status=1
    fi
done

echo "DEBIAN_TEST: initial status:"
/usr/bin/runixctl status 2>&1 | sed 's/^/DEBIAN_TEST: status: /'

wait_running() {
    unit="$1"
    i=0
    while [ "$i" -lt 100 ]; do
        if /usr/bin/runixctl status 2>/dev/null | grep -qE "^${unit}[[:space:]]+running[[:space:]]+"; then
            return 0
        fi
        i=$((i + 1))
        sleep 0.1
    done
    return 1
}

if wait_running dbus.service; then
    echo "DEBIAN_TEST: dbus ok"
else
    echo "DEBIAN_TEST: dbus FAILED"
    /usr/bin/runixctl status dbus.service 2>&1 | sed 's/^/DEBIAN_TEST: dbus: /'
    status=1
fi

if [ -S /run/dbus/system_bus_socket ]; then
    echo "DEBIAN_TEST: dbus socket ok"
else
    echo "DEBIAN_TEST: dbus socket MISSING"
    status=1
fi

if [ -f /run/debian-oneshot-ran ]; then
    echo "DEBIAN_TEST: oneshot ok"
else
    echo "DEBIAN_TEST: oneshot FAILED"
    status=1
fi

if wait_running debian-notify-demo.service; then
    echo "DEBIAN_TEST: notify ok"
else
    echo "DEBIAN_TEST: notify FAILED"
    /usr/bin/runixctl status debian-notify-demo.service 2>&1 | sed 's/^/DEBIAN_TEST: notify: /'
    status=1
fi

# Verify persistent debug log header, timestamps, and debug lines.
if [ -s /var/log/runix.log ] \
    && grep -q '=== boot ' /var/log/runix.log \
    && grep -qE '^\[\+[0-9]+\.[0-9]{3}s\] runix: ' /var/log/runix.log \
    && grep -q 'runix: debug: ' /var/log/runix.log; then
    echo "DEBIAN_TEST: debug log ok (/var/log/runix.log)"
else
    echo "DEBIAN_TEST: debug log FAILED"
    head -n 20 /var/log/runix.log 2>&1 | sed 's/^/DEBIAN_TEST: log: /'
    status=1
fi

# Offline check must succeed cleanly with zero BrokenPipe panics.
if /usr/bin/runixctl check | head -n 3 >/dev/null 2>&1; then
    echo "DEBIAN_TEST: check pipe ok"
else
    echo "DEBIAN_TEST: check pipe FAILED"
    status=1
fi

# Trigger socket-activated uuidd via its Unix socket using uuidgen -t.
if [ -S /run/uuidd/request ]; then
    echo "DEBIAN_TEST: uuidd socket ok"
    uuid_out=$(/usr/bin/uuidgen -t 2>&1 || true)
    echo "DEBIAN_TEST: uuidgen -t: $uuid_out"
    if [ -n "$uuid_out" ] && wait_running uuidd.service; then
        echo "DEBIAN_TEST: uuidd activation ok"
    else
        echo "DEBIAN_TEST: uuidd activation FAILED"
        /usr/bin/runixctl status uuidd.service 2>&1 | sed 's/^/DEBIAN_TEST: uuidd: /'
        /usr/bin/runixctl why uuidd.service 2>&1 | sed 's/^/DEBIAN_TEST: uuidd-why: /'
        status=1
    fi
else
    echo "DEBIAN_TEST: uuidd socket MISSING"
    /usr/bin/runixctl status uuidd.socket 2>&1 | sed 's/^/DEBIAN_TEST: uuidd.socket: /'
    status=1
fi

# Verify unmodified Debian monotonic timer unit loaded cleanly.
if /usr/bin/runixctl status systemd-tmpfiles-clean.timer 2>/dev/null | grep -q 'systemd-tmpfiles-clean.timer'; then
    echo "DEBIAN_TEST: timer ok (systemd-tmpfiles-clean.timer)"
else
    echo "DEBIAN_TEST: timer FAILED"
    /usr/bin/runixctl status systemd-tmpfiles-clean.timer 2>&1 | sed 's/^/DEBIAN_TEST: timer: /'
    status=1
fi

# Verify dbus.service ExecReload= (dbus-send ReloadConfig) and check the log
# because runixctl reload is asynchronous.
reload_ok_before=$(grep -c 'dbus.service: ExecReload exited with code 0' /var/log/runix.log 2>/dev/null || true)
reload_fails_before=$(grep -c 'dbus.service: ExecReload failed' /var/log/runix.log 2>/dev/null || true)
if /usr/bin/runixctl reload dbus.service >/tmp/dbus-reload.out 2>&1 \
    && sleep 0.5 \
    && wait_running dbus.service; then
    reload_ok_after=$(grep -c 'dbus.service: ExecReload exited with code 0' /var/log/runix.log 2>/dev/null || true)
    reload_fails_after=$(grep -c 'dbus.service: ExecReload failed' /var/log/runix.log 2>/dev/null || true)
    if [ "$reload_fails_after" -eq "$reload_fails_before" ] \
        && [ "$reload_ok_after" -gt "$reload_ok_before" ]; then
        echo "DEBIAN_TEST: dbus reload ok"
    else
        echo "DEBIAN_TEST: dbus reload FAILED (ExecReload did not exit 0)"
        grep 'ExecReload' /var/log/runix.log | tail -n 10 | sed 's/^/DEBIAN_TEST: reload-log: /'
        status=1
    fi
else
    echo "DEBIAN_TEST: dbus reload FAILED"
    cat /tmp/dbus-reload.out 2>&1 | sed 's/^/DEBIAN_TEST: dbus-reload: /'
    /usr/bin/runixctl status dbus.service 2>&1 | sed 's/^/DEBIAN_TEST: dbus: /'
    status=1
fi

# Probe D-Bus system activation of org.freedesktop.PolicyKit1.
polkit_out=$(/usr/bin/dbus-send --system --print-reply \
    --dest=org.freedesktop.PolicyKit1 \
    /org/freedesktop/PolicyKit1/Authority \
    org.freedesktop.DBus.Peer.Ping 2>&1)
polkit_rc=$?
if [ "$polkit_rc" -eq 0 ]; then
    echo "DEBIAN_TEST: dbus activation ok (polkitd)"
else
    echo "DEBIAN_TEST: dbus activation FAILED (rc=$polkit_rc): $polkit_out"
    /usr/lib/dbus-1.0/dbus-daemon-launch-helper org.freedesktop.PolicyKit1 2>&1 | sed 's/^/DEBIAN_TEST: helper: /' || true
    status=1
fi

boot_count=$(grep -c '=== boot ' /var/log/runix.log 2>/dev/null || echo 0)
echo "DEBIAN_TEST: boot_count=$boot_count"

echo "DEBIAN_TEST: final status:"
/usr/bin/runixctl status 2>&1 | sed 's/^/DEBIAN_TEST: final status: /'
/usr/bin/runixctl why 2>&1 | sed 's/^/DEBIAN_TEST: why: /'

if [ "$status" -eq 0 ]; then
    echo "DEBIAN_TEST: PASSED"
else
    echo "DEBIAN_TEST: FAILED"
fi
kill -TERM 1
exit 0
