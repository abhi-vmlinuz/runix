#!/bin/sh
# Boot self-test executed by runix as PID 1 inside the Arch Linux cloud image.
echo "ARCH_TEST: begin"
status=0
for m in /proc /sys /dev /run /sys/fs/cgroup /dev/pts /dev/shm; do
    if grep -q " $m " /proc/mounts; then
        echo "ARCH_TEST: mount ok $m"
    else
        echo "ARCH_TEST: mount MISSING $m"
        status=1
    fi
done

echo "ARCH_TEST: initial status:"
/usr/bin/runixctl status 2>&1 | sed 's/^/ARCH_TEST: status: /'

wait_running() {
    unit="$1"
    i=0
    while [ "$i" -lt 100 ]; do
        if /usr/bin/runixctl status 2>/dev/null | grep -q "$unit state=running"; then
            return 0
        fi
        i=$((i + 1))
        sleep 0.1
    done
    return 1
}

if wait_running sshd.service; then
    echo "ARCH_TEST: sshd ok"
else
    echo "ARCH_TEST: sshd FAILED"
    status=1
fi

if [ -f /run/arch-oneshot-ran ]; then
    echo "ARCH_TEST: oneshot ok"
else
    echo "ARCH_TEST: oneshot FAILED"
    status=1
fi

if wait_running arch-notify-demo.service; then
    echo "ARCH_TEST: notify ok"
else
    echo "ARCH_TEST: notify FAILED"
    status=1
fi

echo "ARCH_TEST: final status:"
/usr/bin/runixctl status 2>&1 | sed 's/^/ARCH_TEST: final status: /'

if [ "$status" -eq 0 ]; then
    echo "ARCH_TEST: PASSED"
else
    echo "ARCH_TEST: FAILED"
fi
kill -TERM 1
exit 0
