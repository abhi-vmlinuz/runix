#!/bin/sh
# Collect apples-to-apples init system benchmarks (runix vs systemd) on Linux.
#
# Usage:
#   ./scripts/bench-init.sh [--sample SECONDS]
#
# Run once booted with `init=/sbin/runix` and once with stock `/sbin/init`
# (systemd) on the same partition, then compare the printed Markdown tables.
# Uses sudo only if /proc/1/smaps_rollup or /proc/1/fd is unreadable.
set -eu

SAMPLE_SECS=5
while [ $# -gt 0 ]; do
    case "$1" in
        --sample)
            shift
            SAMPLE_SECS="${1:-5}"
            ;;
        -h|--help)
            sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "usage: $0 [--sample SECONDS]" >&2
            exit 2
            ;;
    esac
    shift
done

read_priv() {
    path="$1"
    if [ -r "$path" ]; then
        cat "$path" 2>/dev/null || true
    elif [ "$(id -u)" -ne 0 ] && command -v sudo >/dev/null 2>&1; then
        sudo -n cat "$path" 2>/dev/null || true
    fi
}

pid1_comm="$(cat /proc/1/comm 2>/dev/null || echo unknown)"
case "$pid1_comm" in
    runix) init_kind="runix" ;;
    systemd) init_kind="systemd" ;;
    *) init_kind="$pid1_comm" ;;
esac

kb_from_status() {
    key="$1"
    awk -v k="$key:" '$1 == k { print $2; exit }' /proc/1/status 2>/dev/null || echo "n/a"
}

kb_from_smaps() {
    pid="$1"
    key="$2"
    read_priv "/proc/$pid/smaps_rollup" | awk -v k="$key:" '$1 == k { print $2; exit }'
}

stat_ticks() {
    awk '{
        line = $0
        while ((p = index(line, ") ")) > 0) {
            last = p
            line = substr(line, p + 2)
        }
        split(line, f, " ")
        print f[12] + f[13]
    }' /proc/1/stat 2>/dev/null || echo 0
}

vm_rss="$(kb_from_status VmRSS)"
vm_size="$(kb_from_status VmSize)"
threads="$(kb_from_status Threads)"
vol_ctxt="$(kb_from_status voluntary_ctxt_switches)"
nonvol_ctxt="$(kb_from_status nonvoluntary_ctxt_switches)"
pss_1="$(kb_from_smaps 1 Pss)"
pdirty_1="$(kb_from_smaps 1 Private_Dirty)"
[ -n "$pss_1" ] || pss_1="n/a (run as root)"
[ -n "$pdirty_1" ] || pdirty_1="n/a (run as root)"

if [ -r /proc/1/fd ]; then
    fd_count="$(ls -1 /proc/1/fd 2>/dev/null | wc -l | tr -d ' ')"
elif [ "$(id -u)" -ne 0 ] && command -v sudo >/dev/null 2>&1; then
    fd_count="$(sudo -n ls -1 /proc/1/fd 2>/dev/null | wc -l | tr -d ' ' || echo "n/a")"
else
    fd_count="n/a (run as root)"
fi

t1="$(stat_ticks)"
v1="${vol_ctxt:-0}"
nv1="${nonvol_ctxt:-0}"
sleep "$SAMPLE_SECS"
t2="$(stat_ticks)"
v2="$(kb_from_status voluntary_ctxt_switches)"
nv2="$(kb_from_status nonvoluntary_ctxt_switches)"
ticks_delta=$((t2 - t1))
vol_delta=$(( ${v2:-0} - v1 ))
nonvol_delta=$(( ${nv2:-0} - nv1 ))
clk_tck="$(getconf CLK_TCK 2>/dev/null || echo 100)"
cpu_ms="$(awk -v d="$ticks_delta" -v hz="$clk_tck" 'BEGIN { printf "%.1f", (d / hz) * 1000 }')"

mem_total="$(awk '$1 == "MemTotal:" { print $2 }' /proc/meminfo)"
mem_avail="$(awk '$1 == "MemAvailable:" { print $2 }' /proc/meminfo)"
mem_used=$((mem_total - mem_avail))
zombies="$(ps -eo stat= 2>/dev/null | grep -c '^Z' || true)"

# Measure median wall-clock latency (ms) over 20 invocations of status CLI.
bench_cli() {
    cmd="$1"
    tmp="$(mktemp)"
    i=0
    while [ "$i" -lt 20 ]; do
        s="$(date +%s%N)"
        sh -c "$cmd" >/dev/null 2>&1 || true
        e="$(date +%s%N)"
        awk -v s="$s" -v e="$e" 'BEGIN { printf "%.2f\n", (e - s) / 1e6 }' >> "$tmp"
        i=$((i + 1))
    done
    sort -n "$tmp" | awk 'NR == 10 { print $1; exit }'
    rm -f "$tmp"
}

if [ "$init_kind" = "runix" ] && command -v runixctl >/dev/null 2>&1; then
    cli_label="runixctl status"
    cli_ms="$(bench_cli 'runixctl status')"
elif command -v systemctl >/dev/null 2>&1; then
    cli_label="systemctl list-units --type=service --no-pager"
    cli_ms="$(bench_cli 'systemctl list-units --type=service --no-pager')"
else
    cli_label="n/a"
    cli_ms="n/a"
fi

echo "## Init benchmark: \`$init_kind\` ($(hostname), kernel $(uname -r))"
echo
echo "| Metric | Value |"
echo "|---|---|"
echo "| PID 1 comm | \`$pid1_comm\` |"
echo "| PID 1 VmRSS | ${vm_rss} KiB |"
echo "| PID 1 VmSize | ${vm_size} KiB |"
echo "| PID 1 PSS | ${pss_1} KiB |"
echo "| PID 1 Private_Dirty | ${pdirty_1} KiB |"
echo "| PID 1 threads | ${threads} |"
echo "| PID 1 open fds | ${fd_count} |"
echo "| PID 1 CPU over ${SAMPLE_SECS}s | ${cpu_ms} ms (${ticks_delta} ticks) |"
echo "| PID 1 ctxt switches over ${SAMPLE_SECS}s | ${vol_delta} vol / ${nonvol_delta} nonvol |"
echo "| System MemUsed (Total - Available) | ${mem_used} KiB / ${mem_total} KiB |"
echo "| Zombie processes | ${zombies} |"
echo "| CLI median (${cli_label}, n=20) | ${cli_ms} ms |"
echo "| Uptime | $(cut -d' ' -f1 /proc/uptime) s |"

echo
echo "### Init stack processes (PSS / RSS)"
echo
echo "| Process | PID | PSS (KiB) | VmRSS (KiB) |"
echo "|---|---|---|---|"
stack_pss=0
stack_rss=0
have_pss=1
for proc in runix systemd systemd-journald systemd-logind systemd-udevd \
    systemd-resolved systemd-timesyncd systemd-homed \
    dbus-broker-launch dbus-broker dbus-daemon elogind; do
    for pid in $(pgrep -x "$proc" 2>/dev/null || true); do
        rss="$(awk '$1 == "VmRSS:" { print $2; exit }' "/proc/$pid/status" 2>/dev/null || echo 0)"
        pss="$(kb_from_smaps "$pid" Pss)"
        if [ -n "$pss" ]; then
            stack_pss=$((stack_pss + pss))
            pss_disp="$pss"
        else
            have_pss=0
            pss_disp="n/a"
        fi
        stack_rss=$((stack_rss + rss))
        echo "| \`$proc\` | $pid | $pss_disp | $rss |"
    done
done
if [ "$have_pss" -eq 1 ]; then
    echo "| **Total** | | **${stack_pss}** | **${stack_rss}** |"
else
    echo "| **Total (run as root for PSS)** | | n/a | **${stack_rss}** |"
fi

echo
echo "### Disk and runtime footprint"
echo
if [ "$init_kind" = "runix" ]; then
    echo "- \`/sbin/runix\`: $(du -h /sbin/runix 2>/dev/null | cut -f1 || echo n/a)"
    echo "- \`/usr/bin/runixctl\`: $(du -h /usr/bin/runixctl 2>/dev/null | cut -f1 || echo n/a)"
    echo "- \`/run/runix\`: $(du -sh /run/runix 2>/dev/null | cut -f1 || echo n/a)"
    if [ -r /run/runix/runix.log ]; then
        echo "- \`/run/runix/runix.log\` lines: $(wc -l < /run/runix/runix.log)"
    fi
else
    if command -v systemd-analyze >/dev/null 2>&1; then
        echo "- \`systemd-analyze\`: $(systemd-analyze 2>/dev/null | tr '\n' ' ' || echo n/a)"
    fi
    echo "- \`/run/systemd\`: $(du -sh /run/systemd 2>/dev/null | cut -f1 || echo n/a)"
    echo "- \`/var/log/journal\`: $(du -sh /var/log/journal 2>/dev/null | cut -f1 || echo n/a)"
fi
