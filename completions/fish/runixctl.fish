# fish completion for runixctl

function __runixctl_units
    if command -q runixctl
        runixctl status 2>/dev/null | awk '$1 ~ /\.service$/ {print $1}'
    end
end

complete -c runixctl -s h -l help -d 'Show help and exit'
complete -c runixctl -s V -l version -d 'Show version and exit'
complete -c runixctl -l all -d 'Show empty dependency keys in status UNIT'
complete -c runixctl -l socket -r -a '(__fish_complete_path)' -d 'Control socket path'
complete -c runixctl -f -n '__fish_use_subcommand' -a status -d 'Show all units or detailed status for one unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a start -d 'Start a unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a stop -d 'Stop a unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a restart -d 'Stop then start a unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a enable -d 'Enable a unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a disable -d 'Disable a unit'
complete -c runixctl -f -n '__fish_use_subcommand' -a cat -d 'Print the resolved unit text (base + drop-ins)'
complete -c runixctl -f -n '__fish_use_subcommand' -a override -d 'Copy the resolved unit into the native override directory'
complete -c runixctl -f -n '__fish_use_subcommand' -a poweroff -d 'Power off the machine or exit the supervisor'
complete -c runixctl -f -n '__fish_use_subcommand' -a reboot -d 'Reboot the machine or exit the supervisor'
complete -c runixctl -f -n '__fish_seen_subcommand_from status start stop restart enable disable cat override' -a '(__runixctl_units)' -d 'Unit name'
