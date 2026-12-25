#!/bin/sh
# Demo program shown inside the WM terminal in the graphical VM test.
echo "RUNIX_WM_OK"
echo "runix init on Void Linux"
echo "cgroup: $(cat /proc/self/cgroup)"
echo "--- runixctl status ---"
/bin/runixctl status 2>&1
echo "--- end status ---"
i=0
while [ "$i" -lt 3600 ]; do
    sleep 1
    i=$((i + 1))
done
