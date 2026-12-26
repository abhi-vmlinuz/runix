#!/bin/sh
# Boot self-test executed by runix as PID 1 inside the Tier 2 test VM.
# It verifies that the early mounts exist, exercises orphan adoption/reaping
# and then asks PID 1 to power the machine off.

echo "BOOT_TEST: begin"

status=0
for m in /proc /sys /dev /run /sys/fs/cgroup; do
    if grep -q " $m " /proc/mounts; then
        echo "BOOT_TEST: mount ok $m"
    else
        echo "BOOT_TEST: mount MISSING $m"
        status=1
    fi
done

if [ "$status" -ne 0 ]; then
    echo "BOOT_TEST: FAIL"
    kill -TERM 1
    exit 1
fi
echo "BOOT_TEST: mounts verified"

# The boot-demo.service unit is started by runix before this script runs.
# Verify its cgroup was created and contains at least one pid.
# Note: [ -s file ] cannot be used on cgroupfs files because their st_size is 0;
# read the content instead.
CGROUP_DIR=/sys/fs/cgroup/runix/boot-demo.service
CGROUP_PIDS="$(cat "$CGROUP_DIR/cgroup.procs" 2>/dev/null)"
if [ -n "$CGROUP_PIDS" ]; then
    echo "BOOT_TEST: cgroup ok boot-demo.service"
else
    echo "BOOT_TEST: cgroup MISSING boot-demo.service"
    status=1
fi
if [ "$status" -ne 0 ]; then
    echo "BOOT_TEST: FAIL"
    kill -TERM 1
    exit 1
fi

# The control socket (runixctl) must answer from inside the VM as well.
STATUS_OUT="$(/bin/runixctl status 2>&1)"
STATUS_RC=$?
echo "BOOT_TEST: runixctl status rc=$STATUS_RC"
echo "$STATUS_OUT" | while IFS= read -r line; do echo "BOOT_TEST: status: $line"; done
if [ "$STATUS_RC" -eq 0 ] && echo "$STATUS_OUT" | grep -qE "^boot-demo\.service[[:space:]]+running[[:space:]]+[0-9]+"; then
    echo "BOOT_TEST: runixctl status ok"
else
    echo "BOOT_TEST: runixctl status FAILED"
    status=1
fi
if [ "$status" -ne 0 ]; then
    echo "BOOT_TEST: FAIL"
    kill -TERM 1
    exit 1
fi

# Orphan reaping test: the background subshell is reparented to PID 1 when
# this shell exits, then exits with code 42 one second later.
( sleep 1; echo "BOOT_TEST: orphan exiting 42"; exit 42 ) &

echo "BOOT_TEST: parent exiting 0"

# Ask PID 1 to power off once the orphan has been reaped.
( sleep 3; echo "BOOT_TEST: sending SIGTERM to PID 1"; kill -TERM 1 ) &

exit 0
