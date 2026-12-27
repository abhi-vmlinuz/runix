#!/bin/sh
# Load kernel modules listed in modules-load.d (distro-agnostic, zero systemd).
#
# Precedence matches systemd-modules-load: /etc overrides /run overrides /usr/lib.
# A symlink to /dev/null masks a file of the same name in lower-priority dirs.

seen=""
for dir in /etc/modules-load.d /run/modules-load.d /usr/lib/modules-load.d; do
    [ -d "$dir" ] || continue
    for file in "$dir"/*.conf; do
        [ -e "$file" ] || [ -L "$file" ] || continue
        base=$(basename "$file")
        case " $seen " in
            *" $base "*) continue ;;
        esac
        seen="$seen $base"
        [ -f "$file" ] || continue
        while IFS= read -r line || [ -n "$line" ]; do
            # Strip comments and leading/trailing whitespace.
            case "$line" in
                ""|"#"*|";"*) continue ;;
            esac
            mod=$(printf '%s\n' "$line" | sed 's/[#;].*$//; s/^[[:space:]]*//; s/[[:space:]]*$//')
            [ -n "$mod" ] || continue
            /usr/bin/modprobe -q "$mod" 2>/dev/null || modprobe -q "$mod" 2>/dev/null || true
        done < "$file"
    done
done
exit 0
