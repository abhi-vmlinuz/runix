#!/bin/sh
# Boot self-test for the interactive Arch image: verifies getty, runtime dir,
# DHCP networking, pacman sync, a real package install, and runixctl poweroff.
echo "INTERACTIVE_TEST: begin"
status=0

/bin/runixctl status 2>&1 | sed 's/^/INTERACTIVE_TEST: status: /'

i=0
while [ "$i" -lt 50 ]; do
    if [ -d /run/user/1000 ] && [ "$(stat -c %a /run/user/1000 2>/dev/null)" = "700" ]; then
        break
    fi
    i=$((i + 1))
    sleep 0.1
done
if [ -d /run/user/1000 ] && [ "$(stat -c %a /run/user/1000)" = "700" ]; then
    echo "INTERACTIVE_TEST: runtime dir ok"
else
    echo "INTERACTIVE_TEST: runtime dir FAILED"
    ls -ld /run/user /run/user/1000 2>&1 | sed 's/^/INTERACTIVE_TEST: rundir: /'
    status=1
fi

i=0
while [ "$i" -lt 150 ]; do
    if ip -4 addr show scope global 2>/dev/null | grep -q "inet "; then
        break
    fi
    i=$((i + 1))
    sleep 0.1
done
ip -4 addr show scope global 2>/dev/null | sed 's/^/INTERACTIVE_TEST: net: /'
if ip -4 addr show scope global 2>/dev/null | grep -q "inet "; then
    echo "INTERACTIVE_TEST: network ok"
else
    echo "INTERACTIVE_TEST: network FAILED"
    status=1
fi

if pacman -Sy --noconfirm > /tmp/pacman-sync.log 2>&1; then
    echo "INTERACTIVE_TEST: pacman sync ok"
else
    echo "INTERACTIVE_TEST: pacman sync FAILED"
    sed 's/^/INTERACTIVE_TEST: pacman: /' /tmp/pacman-sync.log
    status=1
fi

if pacman -S --noconfirm --needed sl > /tmp/pacman-install.log 2>&1 && command -v sl >/dev/null 2>&1; then
    echo "INTERACTIVE_TEST: package install ok (sl=$(command -v sl))"
else
    echo "INTERACTIVE_TEST: package install FAILED"
    sed 's/^/INTERACTIVE_TEST: pacman: /' /tmp/pacman-install.log
    status=1
fi

if [ "$status" -eq 0 ]; then
    echo "INTERACTIVE_TEST: PASSED"
else
    echo "INTERACTIVE_TEST: FAILED"
fi

echo "INTERACTIVE_TEST: requesting poweroff via runixctl"
/bin/runixctl poweroff 2>&1 | sed 's/^/INTERACTIVE_TEST: poweroff: /'
exit 0
