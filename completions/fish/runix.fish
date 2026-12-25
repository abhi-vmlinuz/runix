# fish completion for runix

function __runix_units
    if command -q runixctl
        runixctl status 2>/dev/null | string replace -r ' .*' ''
    end
end

complete -c runix -s h -l help -d 'Show help and exit'
complete -c runix -s V -l version -d 'Show version and exit'
complete -c runix -l no-mounts -d 'Skip early mounts even when running as PID 1'
complete -c runix -l tick-ms -r -d 'Event loop timerfd period in milliseconds (default 1000)'
complete -c runix -l stop-grace-ms -r -d 'Time to wait after SIGTERM before cgroup.kill (default 2000)'
complete -c runix -l unit-dir -r -a '(__fish_complete_directories)' -d 'Unit search directory (repeatable, highest priority first)'
complete -c runix -l enabled-dir -r -a '(__fish_complete_directories)' -d 'Directory holding enabled-unit symlinks'
complete -c runix -l control-socket -r -a '(__fish_complete_path)' -d 'Control socket path'
complete -c runix -f -a '(__runix_units)' -d 'Unit name'
