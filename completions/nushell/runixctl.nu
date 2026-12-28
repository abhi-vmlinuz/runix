# Best-effort Nushell external completions for runixctl.
# Usage: source this file from your config.nu (it sets the global external completer).

def "nu-complete runixctl units" [] {
    let loaded = (try {
        ^runixctl status err> /dev/null
        | lines
        | each {|line| $line | split row ' ' | first }
        | where {|unit| $unit | str ends-with '.service'}
    } catch { [] })
    let dirs = ["/etc/runix/system" "/run/runix/system" "/usr/lib/runix/system" "/etc/systemd/system" "/run/systemd/system" "/usr/lib/systemd/system"]
    let installed = ($dirs | each {|dir|
        try { ls $dir | get name | each {|p| $p | path basename } } catch { [] }
    } | flatten)
    ($loaded ++ $installed)
    | where {|unit| ($unit | str ends-with '.service') and not ($unit | str contains '@')}
    | uniq
}

def "nu-complete runixctl external" [spans: list<string>] {
    let cmd = ($spans | first)
    let cur = ($spans | last)
    let prev = (if (($spans | length) > 1) { $spans | drop 1 | last } else { "" })

    if $prev == "--socket" {
        try { ls -a ($cur + '*') | get name } catch { [] }
    } else if ($cur | str starts-with "-") {
        [--help --version --all --now --socket]
    } else if ($spans | any {|s| $s in ["status" "start" "stop" "restart" "enable" "disable" "cat" "override"] }) {
        nu-complete runixctl units
    } else if ($spans | length) <= 1 or ($cmd | str starts-with "runixctl") {
        [status blame start stop restart enable disable cat override poweroff reboot halt shutdown]
    } else {
        []
    }
}

$env.config.completions.external.completer = {|spans|
    if ($spans.0 == "runixctl") {
        nu-complete runixctl external $spans
    } else {
        null
    }
}
