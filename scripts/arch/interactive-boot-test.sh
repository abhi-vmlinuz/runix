#!/bin/sh
# Boot self-test for the interactive Arch image: verifies getty, runtime dir,
# DHCP networking, pacman sync, a real package install, and runixctl poweroff.
echo "INTERACTIVE_TEST: begin"
status=0

/bin/runixctl status 2>&1 | sed 's/^/INTERACTIVE_TEST: status: /'

i=0
while [ "$i" -lt 50 ]; do
    if [ -d /run/user/1000 ] && [ "$(stat -c %a /run/user 2>/dev/null)" = "755" ] \
        && [ "$(stat -c %a /run/user/1000 2>/dev/null)" = "700" ]; then
        break
    fi
    i=$((i + 1))
    sleep 0.1
done
if [ -d /run/user/1000 ] && [ "$(stat -c %a /run/user)" = "755" ] \
    && [ "$(stat -c %a /run/user/1000)" = "700" ]; then
    echo "INTERACTIVE_TEST: runtime dir ok (/run/user 755, /run/user/1000 700)"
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

# System bus activation must work without systemd: dbus-daemon should activate
# accounts-daemon from /usr/share/dbus-1/system-services via the launch helper.
if busctl --system introspect org.freedesktop.Accounts /org/freedesktop/Accounts >/tmp/accounts-busctl.log 2>&1 \
    && pgrep -x dbus-daemon >/dev/null 2>&1 \
    && pgrep -x accounts-daemon >/dev/null 2>&1; then
    echo "INTERACTIVE_TEST: dbus activation ok"
else
    echo "INTERACTIVE_TEST: dbus activation FAILED"
    cat /tmp/accounts-busctl.log 2>/dev/null | sed 's/^/INTERACTIVE_TEST: busctl: /'
    status=1
fi

# Setuid binaries from the Arch cloud image must keep their setuid bits
# (sudo/su/passwd/mount/...), otherwise sudo fails with "must be owned by uid
# 0 and have the setuid bit set".
sudo_mode="$(stat -c '%a %U' /usr/bin/sudo 2>/dev/null || true)"
echo "INTERACTIVE_TEST: sudo mode: $sudo_mode"
if [ "$sudo_mode" = "4755 root" ] && su -s /bin/sh arch -c 'sudo -n true' >/tmp/sudo-test.log 2>&1; then
    echo "INTERACTIVE_TEST: sudo ok"
else
    echo "INTERACTIVE_TEST: sudo FAILED"
    cat /tmp/sudo-test.log 2>/dev/null | sed 's/^/INTERACTIVE_TEST: sudo: /'
    status=1
fi

# Unprivileged callers may query status/blame, but may not load units or
# mutate the system. The socket is 0666 in a 0755 root-owned directory and
# authorization is enforced by runix with SO_PEERCRED.
cat > /etc/runix/system/runix-access-probe.service <<'EOF'
[Unit]
Description=Unprivileged access probe
[Service]
Type=oneshot
ExecStart=/bin/true
EOF
control_dir_mode="$(stat -c '%a %U:%G' /run/runix 2>/dev/null || true)"
control_sock_mode="$(stat -c '%a %U:%G' /run/runix/control.sock 2>/dev/null || true)"
access_ok=1
[ "$control_dir_mode" = "755 root:root" ] || access_ok=0
[ "$control_sock_mode" = "666 root:root" ] || access_ok=0
if su -s /bin/sh arch -c '/bin/runixctl status' >/tmp/arch-access-status.log 2>&1 \
    && grep -q 'getty-tty1.service' /tmp/arch-access-status.log \
    && su -s /bin/sh arch -c '/bin/runixctl blame' >/tmp/arch-access-blame.log 2>&1 \
    && su -s /bin/sh arch -c '/bin/runixctl status getty-tty1.service' >/tmp/arch-access-unit.log 2>&1 \
    && grep -q 'getty-tty1.service' /tmp/arch-access-unit.log; then
    :
else
    access_ok=0
fi
if su -s /bin/sh arch -c '/bin/runixctl status runix-access-probe.service' >/tmp/arch-access-unloaded.log 2>&1 \
    || ! grep -q 'unit not loaded: runix-access-probe.service' /tmp/arch-access-unloaded.log; then
    access_ok=0
fi
for req in "start runix-access-probe.service" "stop getty-tty1.service" \
    "restart getty-tty1.service" "reload getty-tty1.service" \
    "enable runix-access-probe.service" "disable runix-access-probe.service" \
    "override runix-access-probe.service" "poweroff" "reboot"; do
    if su -s /bin/sh arch -c "/bin/runixctl $req" >/tmp/arch-access-denied.log 2>&1 \
        || ! grep -q 'permission denied: root required' /tmp/arch-access-denied.log; then
        access_ok=0
        echo "INTERACTIVE_TEST: unprivileged command not denied: $req"
    fi
done
rm -f /etc/runix/system/runix-access-probe.service /tmp/arch-access-*.log
if [ "$access_ok" -eq 1 ]; then
    echo "INTERACTIVE_TEST: unprivileged access ok"
else
    echo "INTERACTIVE_TEST: unprivileged access FAILED (dir=$control_dir_mode sock=$control_sock_mode)"
    status=1
fi

# keyd (and other input remappers) need /dev/uinput; the uinput module is in
# modules-load.d/runix-dev.conf.
if [ -c /dev/uinput ]; then
    echo "INTERACTIVE_TEST: /dev/uinput ok"
else
    echo "INTERACTIVE_TEST: /dev/uinput FAILED"
    status=1
fi

# Dynamically load a unit that was not enabled at boot: create it in the
# native unit directory, then START and inspect it with per-unit STATUS.
cat > /etc/runix/system/console-probe.service <<'EOF'
[Unit]
Description=Console probe
[Service]
Type=simple
Restart=no
StandardOutput=null
ExecStart=/bin/sh -c 'exec sleep 30'
EOF
if /bin/runixctl start console-probe > /tmp/probe-start.log 2>&1; then
    probe_ok=0
    i=0
    while [ "$i" -lt 50 ]; do
        if /bin/runixctl status console-probe > /tmp/probe-status.log 2>&1 \
            && grep -q '^running (PID ' /tmp/probe-status.log; then
            probe_ok=1
            break
        fi
        i=$((i + 1))
        sleep 0.1
    done
    if [ "$probe_ok" -eq 1 ] \
        && grep -q '^● console-probe.service — Console probe$' /tmp/probe-status.log \
        && grep -q '^Unit: .*console-probe.service (disabled)$' /tmp/probe-status.log \
        && grep -q '^  Process$' /tmp/probe-status.log \
        && grep -q '^    Type: simple · User: root:root$' /tmp/probe-status.log \
        && grep -q '^    Exec: /bin/sh -c exec sleep 30$' /tmp/probe-status.log \
        && grep -q '^    Standard streams: stdin=null stdout=null stderr=capture$' /tmp/probe-status.log \
        && grep -q '^    Memory: .* · Processes: 1 active$' /tmp/probe-status.log \
        && ! grep -q '^  Dependencies$' /tmp/probe-status.log \
        && /bin/runixctl status --all console-probe > /tmp/probe-status-all.log 2>&1 \
        && grep -q '^  Dependencies$' /tmp/probe-status-all.log \
        && grep -q '^    Requires: -$' /tmp/probe-status-all.log; then
        echo "INTERACTIVE_TEST: dynamic unit start/status ok"
    else
        echo "INTERACTIVE_TEST: dynamic unit status FAILED"
        sed 's/^/INTERACTIVE_TEST: probe-status: /' /tmp/probe-status.log 2>/dev/null
        sed 's/^/INTERACTIVE_TEST: probe-status-all: /' /tmp/probe-status-all.log 2>/dev/null
        status=1
    fi
    /bin/runixctl stop console-probe >/dev/null 2>&1 || true
else
    echo "INTERACTIVE_TEST: dynamic unit start FAILED"
    sed 's/^/INTERACTIVE_TEST: probe-start: /' /tmp/probe-start.log 2>/dev/null
    status=1
fi

# Kernel/initramfs sync to the ARCHESP boot partition. Simulate the ESP with a
# small vfat loop image when possible.
if [ -x /usr/local/bin/runix-sync-boot ] && command -v mkfs.vfat >/dev/null 2>&1 \
    && command -v losetup >/dev/null 2>&1; then
    rm -f /tmp/runix-esp-test.img
    dd if=/dev/zero of=/tmp/runix-esp-test.img bs=1M count=128 status=none
    sync_ok=0
    if mkfs.vfat -n ARCHESP /tmp/runix-esp-test.img >/tmp/esp-sync.log 2>&1; then
        # Run the sync before mounting so the mtools path (no mount, no
        # kernel vfat driver) is exercised when mtools is installed.
        if RUNIX_ESP_DEV=/tmp/runix-esp-test.img /usr/local/bin/runix-sync-boot >>/tmp/esp-sync.log 2>&1; then
            modprobe loop 2>/dev/null || true
            loop_dev="$(losetup -f --show /tmp/runix-esp-test.img 2>>/tmp/esp-sync.log || true)"
            if [ -n "$loop_dev" ]; then
                mkdir -p /tmp/runix-esp-test-mnt
                if mount -t vfat "$loop_dev" /tmp/runix-esp-test-mnt >>/tmp/esp-sync.log 2>&1; then
                    if cmp -s /boot/vmlinuz-linux /tmp/runix-esp-test-mnt/vmlinuz-linux \
                        && cmp -s /boot/initramfs-linux.img /tmp/runix-esp-test-mnt/initramfs-linux.img; then
                        sync_ok=1
                    fi
                    umount /tmp/runix-esp-test-mnt || true
                fi
                losetup -d "$loop_dev" 2>/dev/null || true
            fi
        fi
    fi
    rm -f /tmp/runix-esp-test.img
    rmdir /tmp/runix-esp-test-mnt 2>/dev/null || true
    if [ "$sync_ok" -eq 1 ]; then
        echo "INTERACTIVE_TEST: boot sync ok"
    else
        echo "INTERACTIVE_TEST: boot sync FAILED"
        sed 's/^/INTERACTIVE_TEST: esp-sync: /' /tmp/esp-sync.log 2>/dev/null | tail -20
        status=1
    fi
else
    echo "INTERACTIVE_TEST: boot sync skipped"
fi

# systemd's tmpfiles.d/systemd.conf expects /var/log/journal to be
# 2755 root:systemd-journal; otherwise pacman warns on every systemd upgrade.
jdir="$(stat -c '%a %U:%G' /var/log/journal 2>/dev/null || true)"
echo "INTERACTIVE_TEST: journal dir: $jdir"
if [ "$jdir" = "2755 root:systemd-journal" ]; then
    echo "INTERACTIVE_TEST: journal dir ok"
else
    echo "INTERACTIVE_TEST: journal dir FAILED"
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

# Verify systemd-free guest shims: no systemd-journald, no systemd-modules-load,
# and persistent log file is populated in /run/runix/runix.log.
if pgrep -x systemd-journald >/dev/null 2>&1; then
    echo "INTERACTIVE_TEST: no journald FAILED (systemd-journald is running)"
    status=1
else
    echo "INTERACTIVE_TEST: no journald ok"
fi
if pgrep -x systemd-modules-load >/dev/null 2>&1; then
    echo "INTERACTIVE_TEST: modules-load shim FAILED (systemd-modules-load is running)"
    status=1
else
    echo "INTERACTIVE_TEST: modules-load shim ok"
fi
if [ -s /run/runix/runix.log ] \
    && grep -q 'loaded ' /run/runix/runix.log \
    && grep -q 'started dbus-broker.service' /run/runix/runix.log; then
    echo "INTERACTIVE_TEST: persistent log ok (/run/runix/runix.log)"
else
    echo "INTERACTIVE_TEST: persistent log FAILED"
    ls -la /run/runix 2>&1 | sed 's/^/INTERACTIVE_TEST: logdir: /'
    status=1
fi

# Verify native StateDirectory= + UMask= directive without ExecStartPre mkdir.
rm -rf /var/lib/runix-dirprobe
cat > /etc/runix/system/runix-dirprobe.service <<'EOF'
[Unit]
Description=StateDirectory probe
[Service]
Type=oneshot
StateDirectory=runix-dirprobe
StateDirectoryMode=0700
UMask=0077
ExecStart=/bin/sh -c 'test "$(stat -c %%a "$(printenv STATE_DIRECTORY)")" = "700" && test "$(umask)" = "0077" && touch "$(printenv STATE_DIRECTORY)/ok"'
EOF
if /bin/runixctl start runix-dirprobe >/dev/null 2>&1; then
    i=0
    while [ "$i" -lt 50 ] && [ ! -f /var/lib/runix-dirprobe/ok ]; do
        i=$((i + 1))
        sleep 0.1
    done
    if [ -f /var/lib/runix-dirprobe/ok ] && [ "$(stat -c %a /var/lib/runix-dirprobe 2>/dev/null)" = "700" ]; then
        echo "INTERACTIVE_TEST: state directory ok"
    else
        echo "INTERACTIVE_TEST: state directory FAILED"
        status=1
    fi
else
    echo "INTERACTIVE_TEST: state directory FAILED (start)"
    status=1
fi
rm -rf /var/lib/runix-dirprobe /etc/runix/system/runix-dirprobe.service

# Verify live .socket activation inside PID 1: create echo socket + service,
# confirm the service is NOT running before traffic, connect over Unix stream
# socket, accept on inherited fd 3, verify LISTEN_FDS/LISTEN_PID/LISTEN_FDNAMES.
cat > /tmp/runix-socktest-srv.py <<'PYEOF'
import os, socket
s = socket.fromfd(3, socket.AF_UNIX, socket.SOCK_STREAM)
conn, _ = s.accept()
msg = f"RUNIX_SOCK_OK|{os.environ.get('LISTEN_FDS')}|{os.environ.get('LISTEN_PID')}|{os.getpid()}|{os.environ.get('LISTEN_FDNAMES')}\n"
conn.sendall(msg.encode())
conn.close()
s.close()
PYEOF
cat > /etc/runix/system/runix-socktest.socket <<'EOF'
[Unit]
Description=Runix socket activation test
[Socket]
ListenStream=/run/runix-socktest.sock
SocketMode=0660
EOF
cat > /etc/runix/system/runix-socktest.service <<'EOF'
[Unit]
Description=Runix socket activation echo server
[Service]
Type=oneshot
ExecStart=/usr/bin/python3 /tmp/runix-socktest-srv.py
EOF
if command -v python3 >/dev/null 2>&1 && /bin/runixctl start runix-socktest.socket >/tmp/socktest-start.log 2>&1; then
    i=0
    while [ "$i" -lt 50 ] && [ ! -S /run/runix-socktest.sock ]; do
        i=$((i + 1))
        sleep 0.1
    done
    sock_reply=""
    if [ -S /run/runix-socktest.sock ]; then
        sock_reply="$(python3 -c 'import socket; c = socket.socket(socket.AF_UNIX); c.settimeout(5); c.connect("/run/runix-socktest.sock"); print(c.recv(256).decode().strip()); c.close()' 2>/tmp/socktest-client.log || true)"
    fi
    echo "INTERACTIVE_TEST: socktest reply: $sock_reply"
    sock_ok=0
    case "$sock_reply" in
        RUNIX_SOCK_OK\|1\|*\|*\|runix-socktest.socket)
            lpid="$(printf '%s' "$sock_reply" | cut -d'|' -f3)"
            cpid="$(printf '%s' "$sock_reply" | cut -d'|' -f4)"
            if [ -n "$lpid" ] && [ "$lpid" = "$cpid" ]; then
                sock_ok=1
            fi
            ;;
    esac
    if [ "$sock_ok" -eq 1 ]; then
        echo "INTERACTIVE_TEST: socket activation ok"
    else
        echo "INTERACTIVE_TEST: socket activation FAILED"
        cat /tmp/socktest-start.log /tmp/socktest-client.log 2>/dev/null | sed 's/^/INTERACTIVE_TEST: socktest: /'
        /bin/runixctl status runix-socktest.service 2>&1 | sed 's/^/INTERACTIVE_TEST: socktest: /'
        status=1
    fi
    /bin/runixctl stop runix-socktest.socket >/dev/null 2>&1 || true
else
    echo "INTERACTIVE_TEST: socket activation FAILED (start or no python3)"
    cat /tmp/socktest-start.log 2>/dev/null | sed 's/^/INTERACTIVE_TEST: socktest: /'
    status=1
fi
rm -f /etc/runix/system/runix-socktest.socket /etc/runix/system/runix-socktest.service /run/runix-socktest.sock /tmp/runix-socktest-srv.py

# Verify ExecReload= ($MAINPID) on a supervised service.
rm -f /tmp/runix-reload.pid
cat > /etc/runix/system/runix-reloadtest.service <<'EOF'
[Unit]
Description=Runix ExecReload test
[Service]
Type=simple
Restart=no
StandardOutput=null
ExecStart=/bin/sh -c 'exec sleep 30'
ExecReload=/bin/sh -c 'echo $MAINPID > /tmp/runix-reload.pid'
EOF
if /bin/runixctl start runix-reloadtest >/dev/null 2>&1; then
    i=0
    while [ "$i" -lt 50 ]; do
        if /bin/runixctl status runix-reloadtest 2>/dev/null | grep -q '^running (PID '; then
            break
        fi
        i=$((i + 1))
        sleep 0.1
    done
    expected_pid="$(/bin/runixctl status runix-reloadtest 2>/dev/null | sed -n 's/^running (PID \([0-9]*\)).*/\1/p')"
    if /bin/runixctl reload runix-reloadtest >/tmp/reload.log 2>&1; then
        i=0
        while [ "$i" -lt 50 ] && [ ! -s /tmp/runix-reload.pid ]; do
            i=$((i + 1))
            sleep 0.1
        done
        got_pid="$(cat /tmp/runix-reload.pid 2>/dev/null || true)"
        if [ -n "$expected_pid" ] && [ "$got_pid" = "$expected_pid" ]; then
            echo "INTERACTIVE_TEST: reload ok (MAINPID=$got_pid)"
        else
            echo "INTERACTIVE_TEST: reload FAILED (expected=$expected_pid got=$got_pid)"
            status=1
        fi
    else
        echo "INTERACTIVE_TEST: reload FAILED"
        cat /tmp/reload.log 2>/dev/null | sed 's/^/INTERACTIVE_TEST: reload: /'
        status=1
    fi
    /bin/runixctl stop runix-reloadtest >/dev/null 2>&1 || true
else
    echo "INTERACTIVE_TEST: reload FAILED (start)"
    status=1
fi
rm -f /etc/runix/system/runix-reloadtest.service /tmp/runix-reload.pid

# Verify runixctl enable --now, @ template instantiation, and [Install] Also=.
cat > /etc/runix/system/runix-tmpl@.service <<'EOF'
[Unit]
Description=Template enable test %i

[Service]
Type=oneshot
ExecStart=/bin/sh -c 'echo %i > /tmp/runix-tmpl-instance'

[Install]
Also=runix-tmpl-companion@%i.service
EOF
cat > /etc/runix/system/runix-tmpl-companion@.service <<'EOF'
[Unit]
Description=Template Also companion %i

[Service]
Type=oneshot
ExecStart=/bin/true
EOF
rm -f /tmp/runix-tmpl-instance /etc/runix/enabled/runix-tmpl@probe.service /etc/runix/enabled/runix-tmpl-companion@probe.service
if ! /bin/runixctl enable runix-tmpl@.service >/dev/null 2>&1 \
    && /bin/runixctl enable --now runix-tmpl@probe.service >/tmp/tmpl-enable.log 2>&1; then
    i=0
    while [ "$i" -lt 30 ] && [ ! -s /tmp/runix-tmpl-instance ]; do
        i=$((i + 1))
        sleep 0.1
    done
    if [ -L /etc/runix/enabled/runix-tmpl@probe.service ] \
        && [ -L /etc/runix/enabled/runix-tmpl-companion@probe.service ] \
        && [ "$(cat /tmp/runix-tmpl-instance 2>/dev/null || true)" = "probe" ]; then
        echo "INTERACTIVE_TEST: enable --now/template/also ok"
    else
        echo "INTERACTIVE_TEST: enable --now/template/also FAILED"
        cat /tmp/tmpl-enable.log 2>/dev/null | sed 's/^/INTERACTIVE_TEST: tmpl: /'
        status=1
    fi
else
    echo "INTERACTIVE_TEST: enable --now/template/also FAILED (command)"
    cat /tmp/tmpl-enable.log 2>/dev/null | sed 's/^/INTERACTIVE_TEST: tmpl: /'
    status=1
fi
/bin/runixctl disable runix-tmpl@probe.service >/dev/null 2>&1 || true
/bin/runixctl disable runix-tmpl-companion@probe.service >/dev/null 2>&1 || true
rm -f /etc/runix/system/runix-tmpl@.service /etc/runix/system/runix-tmpl-companion@.service /tmp/runix-tmpl-instance /tmp/tmpl-enable.log

if [ "$status" -eq 0 ]; then
    echo "INTERACTIVE_TEST: PASSED"
else
    echo "INTERACTIVE_TEST: FAILED"
fi

echo "INTERACTIVE_TEST: requesting poweroff via runixctl"
/bin/runixctl poweroff 2>&1 | sed 's/^/INTERACTIVE_TEST: poweroff: /'
exit 0
