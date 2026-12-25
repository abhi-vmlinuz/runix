# Best-effort Nushell external completions for runix.
# Usage: source this file from your config.nu (it sets the global external completer).

def "nu-complete runix units" [] {
    try {
        ^runixctl status err> /dev/null | lines | each {|line| $line | split row ' ' | first }
    } catch {
        []
    }
}

def "nu-complete runix paths" [prefix: string] {
    try {
        ls -a ($prefix + '*') | get name
    } catch {
        []
    }
}

def "nu-complete runix external" [spans: list<string>] {
    let cmd = ($spans | first)
    let cur = ($spans | last)
    let prev = (if (($spans | length) > 1) { $spans | drop 1 | last } else { "" })

    if $prev in ["--unit-dir" "--enabled-dir" "--socket" "--control-socket"] {
        return (nu-complete runix paths $cur)
    }

    if ($cur | str starts-with "-") {
        if $cmd == "runixctl" {
            return [--help --version --socket]
        }
        return [--help --version --no-mounts --tick-ms --stop-grace-ms --unit-dir --enabled-dir --control-socket]
    }

    if ($spans | any {|s| $s in ["start" "stop" "restart" "enable" "disable" "cat" "override"] }) {
        return (nu-complete runix units)
    }

    if ($cmd == "runixctl") {
        return [status start stop restart enable disable cat override poweroff reboot]
    }

    nu-complete runix units
}

$env.config.completions.external.completer = {|spans| nu-complete runix external $spans }
