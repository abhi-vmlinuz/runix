#!/bin/sh
# Start a niri session for runix without systemd --user.
#
# Creates a session D-Bus with dbus-run-session, starts common session services
# used by DMS and desktop apps in the background, then execs niri immediately.
#
# Started services (when installed):
#   pipewire, pipewire-pulse, wireplumber
#   xdg-desktop-portal-gtk + xdg-desktop-portal (after the Wayland socket exists)
#   /usr/lib/oo7-daemon (Secret Service, instead of gnome-keyring)
#   optional polkit-gnome agent when RUNIX_NIRI_POLKIT=1
#
# Usage:
#   runix-niri-session [niri-config.kdl]
#   RUNIX_NIRI_POLKIT=1 runix-niri-session
#
# Typically wired as the tty1 auto-start in ~/.bash_profile or
# ~/.config/fish/config.fish, or as ExecStart= in niri.service.
set -u

config="${1:-$HOME/.config/niri/config.kdl}"
uid="$(id -u)"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$uid}"
if [ ! -d "$XDG_RUNTIME_DIR" ]; then
    mkdir -p "$XDG_RUNTIME_DIR" 2>/dev/null || true
    chmod 700 "$XDG_RUNTIME_DIR" 2>/dev/null || true
fi
if [ ! -d "$XDG_RUNTIME_DIR" ]; then
    echo "runix-niri-session: XDG_RUNTIME_DIR ($XDG_RUNTIME_DIR) does not exist; log in through getty/pam_elogind first" >&2
    exit 1
fi
export XDG_CURRENT_DESKTOP="${XDG_CURRENT_DESKTOP:-niri}"
export XDG_SESSION_TYPE=wayland
export XDG_SESSION_DESKTOP=niri
export QT_QPA_PLATFORMTHEME="${QT_QPA_PLATFORMTHEME:-gtk3}"

# Everything inside dbus-run-session shares DBUS_SESSION_BUS_ADDRESS.
exec /usr/bin/dbus-run-session -- /bin/sh -c '
    config="$1"

    start_bg() {
        name="$1"
        shift
        if [ -x "$1" ]; then
            "$@" >/dev/null 2>&1 &
            echo "runix-niri-session: started $name (pid $!)" >&2
        else
            echo "runix-niri-session: $name not installed (skipped)" >&2
        fi
    }

    # Start session services in the background. None of this delays niri.
    (
        start_bg pipewire /usr/bin/pipewire
        start_bg pipewire-pulse /usr/bin/pipewire-pulse

        # Give PipeWire a moment to create its socket before the session manager.
        i=0
        while [ ! -S "$XDG_RUNTIME_DIR/pipewire-0" ] && [ "$i" -lt 100 ]; do
            i=$((i + 1))
            sleep 0.05
        done
        start_bg wireplumber /usr/bin/wireplumber
        start_bg oo7-daemon /usr/lib/oo7-daemon

        if [ "${RUNIX_NIRI_POLKIT:-0}" = "1" ]; then
            start_bg polkit-gnome /usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1
        fi

        # Wait for niri to create its Wayland socket, then export it for the
        # portal processes. (niri sets WAYLAND_DISPLAY for its own
        # spawn-at-startup children, not for processes started here.)
        i=0
        while [ "$i" -lt 200 ]; do
            wayland_sock="$(ls "$XDG_RUNTIME_DIR"/wayland-* 2>/dev/null | head -1)"
            if [ -n "$wayland_sock" ]; then
                export WAYLAND_DISPLAY="$(basename "$wayland_sock")"
                break
            fi
            i=$((i + 1))
            sleep 0.05
        done
        if [ -n "${WAYLAND_DISPLAY:-}" ]; then
            echo "runix-niri-session: WAYLAND_DISPLAY=$WAYLAND_DISPLAY" >&2
            if command -v dbus-update-activation-environment >/dev/null 2>&1; then
                dbus-update-activation-environment \
                    WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_RUNTIME_DIR XDG_SESSION_TYPE \
                    >/dev/null 2>&1 || true
            fi
        fi

        if [ -x /usr/lib/xdg-desktop-portal-gtk ]; then
            /usr/lib/xdg-desktop-portal-gtk >/dev/null 2>&1 &
            echo "runix-niri-session: started xdg-desktop-portal-gtk (pid $!)" >&2
        fi
        if [ -x /usr/lib/xdg-desktop-portal ]; then
            /usr/lib/xdg-desktop-portal >/dev/null 2>&1 &
            echo "runix-niri-session: started xdg-desktop-portal (pid $!)" >&2
        fi
    ) &

    exec /usr/bin/niri -c "$config"
' sh "$config"
