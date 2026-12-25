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

# Wait specifically for eth0 (docker0 may appear earlier with its own IP).
i=0
while [ "$i" -lt 150 ]; do
    if ip -4 addr show dev eth0 2>/dev/null | grep -q "inet "; then
        break
    fi
    i=$((i + 1))
    sleep 0.1
done
ip -4 addr show dev eth0 2>/dev/null | sed 's/^/INTERACTIVE_TEST: net: /'
if ip -4 addr show dev eth0 2>/dev/null | grep -q "inet "; then
    echo "INTERACTIVE_TEST: network ok"
else
    echo "INTERACTIVE_TEST: network FAILED"
    status=1
fi

# dhcpcd runs its resolv.conf hook just after addressing the interface; wait
# until /etc/resolv.conf no longer points at the initramfs stub.
i=0
while [ "$i" -lt 100 ]; do
    if grep -q "^nameserver " /etc/resolv.conf 2>/dev/null \
        && ! grep -q "^nameserver 127\." /etc/resolv.conf 2>/dev/null; then
        break
    fi
    i=$((i + 1))
    sleep 0.1
done
echo "INTERACTIVE_TEST: resolv.conf:"
sed 's/^/INTERACTIVE_TEST: resolv: /' /etc/resolv.conf 2>/dev/null
if grep -q "^nameserver " /etc/resolv.conf 2>/dev/null \
    && ! grep -q "^nameserver 127\." /etc/resolv.conf 2>/dev/null; then
    echo "INTERACTIVE_TEST: resolv ok"
else
    echo "INTERACTIVE_TEST: resolv FAILED"
    status=1
fi

# Wait for DNS to actually resolve before invoking pacman/docker.
i=0
while [ "$i" -lt 100 ]; do
    if getent hosts geo.mirror.pkgbuild.com >/dev/null 2>&1; then
        break
    fi
    i=$((i + 1))
    sleep 0.1
done
if getent hosts geo.mirror.pkgbuild.com >/dev/null 2>&1; then
    echo "INTERACTIVE_TEST: dns ok"
else
    echo "INTERACTIVE_TEST: dns FAILED"
    status=1
fi

# udev / modules / sysctl / cgroup controllers
i=0
while [ ! -S /run/udev/control ] && [ "$i" -lt 100 ]; do
    i=$((i + 1))
    sleep 0.1
done
if [ -S /run/udev/control ] && udevadm info --query=path --name=/dev/vda >/dev/null 2>&1; then
    echo "INTERACTIVE_TEST: udev ok ($(udevadm info --query=path --name=/dev/vda))"
else
    echo "INTERACTIVE_TEST: udev FAILED"
    status=1
fi

ipf="$(cat /proc/sys/net/ipv4/ip_forward 2>/dev/null)"
echo "INTERACTIVE_TEST: ip_forward=$ipf"
if [ "$ipf" = "1" ]; then
    echo "INTERACTIVE_TEST: sysctl ok"
else
    echo "INTERACTIVE_TEST: sysctl FAILED"
    status=1
fi

ctls="$(cat /sys/fs/cgroup/cgroup.subtree_control 2>/dev/null)"
echo "INTERACTIVE_TEST: root subtree_control=$ctls"
case "$ctls" in
    *cpu*) ;;
    *) echo "INTERACTIVE_TEST: cgroup controllers FAILED (no cpu)"; status=1 ;;
esac
case "$ctls" in
    *memory*) ;;
    *) echo "INTERACTIVE_TEST: cgroup controllers FAILED (no memory)"; status=1 ;;
esac
case "$ctls" in
    *pids*) echo "INTERACTIVE_TEST: cgroup controllers ok" ;;
    *) echo "INTERACTIVE_TEST: cgroup controllers FAILED (no pids)"; status=1 ;;
esac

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

# Docker daemon and a real container run
i=0
while [ "$i" -lt 200 ]; do
    if docker info > /tmp/docker-info.log 2>&1; then
        break
    fi
    i=$((i + 1))
    sleep 0.1
done
if docker info > /tmp/docker-info.log 2>&1; then
    echo "INTERACTIVE_TEST: docker daemon ok"
else
    echo "INTERACTIVE_TEST: docker daemon FAILED"
    tail -20 /tmp/docker-info.log | sed 's/^/INTERACTIVE_TEST: docker: /'
    status=1
fi
if timeout 120 docker run --rm hello-world > /tmp/docker-run.log 2>&1; then
    echo "INTERACTIVE_TEST: docker run ok"
    grep -m1 "Hello from Docker!" /tmp/docker-run.log | sed 's/^/INTERACTIVE_TEST: docker: /'
else
    echo "INTERACTIVE_TEST: docker run FAILED"
    tail -40 /tmp/docker-run.log | sed 's/^/INTERACTIVE_TEST: docker: /'
    status=1
fi

# Shell completions for root's login shell (loaded via /etc/profile ->
# /etc/bash.bashrc -> bash-completion's lazy _completion_loader). Note that
# _completion_loader returns 124 to signal a successful dynamic load, so chain
# with `;` rather than `&&`.
completion_out="$(bash -lic 'type _completion_loader >/dev/null 2>&1; _completion_loader runixctl >/dev/null 2>&1; _completion_loader runix >/dev/null 2>&1; complete -p runixctl; complete -p runix' 2>/dev/null || true)"
echo "INTERACTIVE_TEST: completions: $completion_out"
if printf '%s\n' "$completion_out" | grep -qx 'complete -F _runixctl runixctl' \
    && printf '%s\n' "$completion_out" | grep -qx 'complete -F _runix runix'; then
    echo "INTERACTIVE_TEST: bash completion ok"
else
    echo "INTERACTIVE_TEST: bash completion FAILED"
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
