#!/bin/sh
# Boot self-test executed by runix as PID 1 inside the Tier 3 Void rootfs VM.
# Verifies early mounts, multi-service startup, nginx HTTP serving, oneshot
# completion, and then asks PID 1 to power off.

echo "ROOTFS_TEST: begin"

status=0
for m in /proc /sys /dev /run /sys/fs/cgroup; do
    if grep -q " $m " /proc/mounts; then
        echo "ROOTFS_TEST: mount ok $m"
    else
        echo "ROOTFS_TEST: mount MISSING $m"
        status=1
    fi
done

# Bring up loopback so nginx can be reached over 127.0.0.1.
ip link set lo up 2>/dev/null || true

echo "ROOTFS_TEST: initial status:"
/bin/runixctl status 2>&1 | sed 's/^/ROOTFS_TEST: status: /'

# Wait until a unit reports state=running (up to 10 seconds).
wait_running() {
    unit="$1"
    i=0
    while [ "$i" -lt 100 ]; do
        if /bin/runixctl status 2>/dev/null | grep -qE "^${unit}[[:space:]]+running[[:space:]]+"; then
            return 0
        fi
        i=$((i + 1))
        sleep 0.1
    done
    return 1
}

# nginx (Type=forking, PIDFile) serves a marker over HTTP.
i=0
while [ "$i" -lt 100 ]; do
    if curl -fsS http://127.0.0.1:8080/index.html > /run/nginx.out 2>/dev/null; then
        break
    fi
    i=$((i + 1))
    sleep 0.1
done
if grep -q RUNIX_NGINX_OK /run/nginx.out 2>/dev/null; then
    echo "ROOTFS_TEST: nginx ok"
else
    echo "ROOTFS_TEST: nginx FAILED"
    status=1
fi

# oneshot unit writes a marker file.
if [ -f /run/oneshot-ran ]; then
    echo "ROOTFS_TEST: oneshot ok"
else
    echo "ROOTFS_TEST: oneshot FAILED"
    status=1
fi

for unit in notify-demo.service sshd.service chronyd.service; do
    if wait_running "$unit"; then
        echo "ROOTFS_TEST: $unit ok"
    else
        echo "ROOTFS_TEST: $unit FAILED"
        status=1
    fi
done

echo "ROOTFS_TEST: final status:"
/bin/runixctl status 2>&1 | sed 's/^/ROOTFS_TEST: final status: /'

echo "ROOTFS_TEST: sending SIGTERM to PID 1"
if [ "$status" -eq 0 ]; then
    echo "ROOTFS_TEST: PASSED"
else
    echo "ROOTFS_TEST: FAILED"
fi
kill -TERM 1
exit 0
