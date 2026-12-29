# fish completion for runixctl

function __runixctl_units
    begin
        if command -q runixctl
            runixctl status 2>/dev/null | awk '$1 ~ /\.(service|socket|timer)$/ {print $1}'
        end
        for dir in /etc/runix/system /run/runix/system /usr/lib/runix/system /etc/systemd/system /run/systemd/system /usr/lib/systemd/system
            if test -d "$dir"
                find "$dir" -maxdepth 1 \( -name '*.service' -o -name '*.socket' -o -name '*.timer' \) -printf '%f\n' 2>/dev/null
            end
        end
    end | string match -rv '@' | sort -u
end

complete -c runixctl -s h -l help -d 'Show help and exit'
complete -c runixctl -s V -l version -d 'Show version and exit'
complete -c runixctl -l all -d 'Show empty dependency keys in status UNIT'
complete -c runixctl -l socket -r -a '(__fish_complete_path)' -d 'Control socket path'
complete -c runixctl -f -n '__fish_use_subcommand' -a status -d 'Show all units or detailed status for one unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a blame -d 'Show unit activation times, slowest first'
complete -c runixctl -f -n '__fish_use_subcommand' -a why -d 'Explain why units started, failed, skipped, or are blocked'
complete -c runixctl -f -n '__fish_use_subcommand' -a watch -d 'Stream live unit state transitions'
complete -c runixctl -f -n '__fish_use_subcommand' -a check -d 'Validate enabled units, binaries, and graph offline'
complete -c runixctl -f -n '__fish_use_subcommand' -a graph -d 'Export dependency graph offline'
complete -c runixctl -f -n '__fish_use_subcommand' -a start -d 'Start a unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a stop -d 'Stop a unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a restart -d 'Stop then start a unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a reload -d 'Run ExecReload= for a running unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a enable -d 'Enable a unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a disable -d 'Disable a unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a cat -d 'Print the resolved unit text (base + drop-ins)'
complete -c runixctl -f -n '__fish_use_subcommand' -a override -d 'Copy the resolved unit into the native override directory'
complete -c runixctl -f -n '__fish_use_subcommand' -a poweroff -d 'Power off the machine or exit the supervisor'
complete -c runixctl -f -n '__fish_use_subcommand' -a reboot -d 'Reboot the machine or exit the supervisor'
complete -c runixctl -f -n '__fish_use_subcommand' -a halt -d 'Alias for poweroff'
complete -c runixctl -f -n '__fish_use_subcommand' -a shutdown -d 'Immediate shutdown'
complete -c runixctl -f -n '__fish_use_subcommand' -a notify -d 'Send sd_notify datagram to NOTIFY_SOCKET'
complete -c runixctl -f -n '__fish_seen_subcommand_from enable' -l now -d 'Start the unit after enabling'
complete -c runixctl -f -n '__fish_seen_subcommand_from why' -l failed -d 'Filter to failed, blocked, or skipped units'
complete -c runixctl -f -n '__fish_seen_subcommand_from why watch check' -l json -d 'Emit JSON output'
complete -c runixctl -f -n '__fish_seen_subcommand_from check' -l root -r -a '(__fish_complete_directories)' -d 'Resolve paths under root'
complete -c runixctl -f -n '__fish_seen_subcommand_from check graph' -l unit-dir -r -a '(__fish_complete_directories)' -d 'Unit search directory'
complete -c runixctl -f -n '__fish_seen_subcommand_from check graph' -l enabled-dir -r -a '(__fish_complete_directories)' -d 'Enabled unit directory'
complete -c runixctl -f -n '__fish_seen_subcommand_from graph' -l format -r -a 'ascii dot mermaid json' -d 'Output format'
complete -c runixctl -f -n '__fish_seen_subcommand_from status why graph start stop restart reload enable disable cat override' -a '(__runixctl_units)' -d 'Unit name'
