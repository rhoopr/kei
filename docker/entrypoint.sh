#!/bin/sh
# kei container entrypoint.
#
# When PUID and PGID are set, drops to that UID:GID via gosu after
# fixing ownership of /config and /photos, except for support-export and missing-reference inventory.
# These diagnostic commands never traverse or repair either volume. KEI_CHOWN_PHOTOS=0 skips
# /photos repair. Without PUID/PGID, runs as root without changing ownership.
#
# `kei` subcommand list is hard-coded to avoid colliding with debian
# binaries: /usr/bin/{sync,login,reset} would otherwise hijack the
# default CMD. Update when adding a kei subcommand. `install` and
# `uninstall` were removed in v0.30.0 but stay listed so kei explains the
# removal instead of /usr/bin/install running.

set -e

if [ "$#" -eq 0 ]; then
    set -- kei
elif [ "${1#-}" != "$1" ]; then
    set -- kei "$@"
else
    case "$1" in
        sync | login | list | password | reset | config | status | doctor | support-export | manifest | verify | reconcile | import-existing | migrate-state | install | uninstall | service | help)
            set -- kei "$@"
            ;;
        *)
            if ! command -v "$1" >/dev/null 2>&1; then
                set -- kei "$@"
            fi
            ;;
    esac
fi

collect_removed_sync_env_names() {
    found=""
    for name in \
        KEI_DOWNLOAD_DIR \
        KEI_DIRECTORY \
        KEI_FOLDER_STRUCTURE \
        KEI_FOLDER_STRUCTURE_ALBUMS \
        KEI_FOLDER_STRUCTURE_SMART_FOLDERS \
        KEI_ALBUM \
        KEI_EXCLUDE_ALBUM \
        KEI_LIBRARY \
        KEI_SKIP_VIDEOS \
        KEI_SKIP_PHOTOS \
        KEI_THREADS \
        KEI_THREADS_NUM \
        KEI_BANDWIDTH_LIMIT \
        KEI_TEMP_SUFFIX \
        KEI_MAX_RETRIES \
        KEI_MAX_DOWNLOAD_ATTEMPTS \
        KEI_WATCH_WITH_INTERVAL \
        KEI_NOTIFY_SYSTEMD \
        KEI_PID_FILE \
        KEI_RECONCILE_EVERY_N_CYCLES \
        KEI_NOTIFICATION_SCRIPT \
        KEI_REPORT_JSON \
        KEI_METRICS_PORT; do
        if env | grep -q "^${name}="; then
            if [ -n "$found" ]; then
                found="$found, $name"
            else
                found="$name"
            fi
        fi
    done
    printf '%s' "$found"
}

has_help_or_version_flag() {
    for arg in "$@"; do
        case "$arg" in
            -h | --help | -V | --version)
                return 0
                ;;
        esac
    done
    return 1
}

is_sync_like_command() {
    if has_help_or_version_flag "$@"; then
        return 1
    fi

    if [ "${1:-}" = "kei" ]; then
        shift
    fi

    if [ "$#" -eq 0 ]; then
        return 0
    fi

    case "${1:-}" in
        sync | import-existing)
            return 0
            ;;
        service)
            [ "${2:-}" = "run" ]
            return
            ;;
        *)
            return 1
            ;;
    esac
}

has_explicit_nondefault_config() {
    if [ "${1:-}" = "kei" ]; then
        shift
    fi

    while [ "$#" -gt 0 ]; do
        case "$1" in
            --config)
                cfg="${2:-}"
                [ "$cfg" != "/config/config.toml" ]
                return
                ;;
            --config=*)
                cfg="${1#--config=}"
                [ "$cfg" != "/config/config.toml" ]
                return
                ;;
        esac
        shift
    done

    return 1
}

docker_upgrade_preflight() {
    [ -f /config/config.toml ] && return 0
    is_sync_like_command "$@" || return 0
    has_explicit_nondefault_config "$@" && return 0

    removed="$(collect_removed_sync_env_names)"
    [ -n "$removed" ] || return 0

    echo "kei: no /config/config.toml was found, and sync settings now go in that file." >&2
    echo "kei: kei sync, kei service run and kei import-existing ignore these environment variables: $removed" >&2
    echo "kei: put the matching settings in /config/config.toml. Keep environment variables for passwords and container settings such as PUID." >&2
    echo "kei: see https://github.com/rhoopr/kei/blob/main/docs/v0.20-migration.md" >&2
    exit 1
}

docker_upgrade_preflight "$@"

if [ -z "${PUID:-}" ] && [ -z "${PGID:-}" ]; then
    exec "$@"
fi

if [ -z "${PUID:-}" ] || [ -z "${PGID:-}" ]; then
    echo "kei: PUID and PGID must be set together (got PUID='${PUID:-}' PGID='${PGID:-}')" >&2
    exit 1
fi

case "$PUID$PGID" in
    *[!0-9]*)
        echo "kei: PUID/PGID must be numeric (got PUID=$PUID PGID=$PGID)" >&2
        exit 1
        ;;
esac

case "${KEI_CHOWN_PHOTOS:-1}" in
    0 | 1) ;;
    *)
        echo "kei: KEI_CHOWN_PHOTOS must be 0 or 1" >&2
        exit 1
        ;;
esac

# Ask the owning CLI parser before traversing volumes. This assignment exists
# only for the query child; the real command still collects normally under gosu.
case "$1" in
    kei | /usr/local/bin/kei)
        if KEI_DOCKER_ENTRYPOINT_QUERY=1 "$@"; then
            exec gosu "$PUID:$PGID" "$@"
        else
            query_status=$?
            # Only the reserved ordinary-command response permits repair.
            # A crashed or killed classifier must not authorize traversal.
            if [ "$query_status" -ne 1 ]; then
                echo "kei: command classification failed; refusing volume initialization" >&2
                exit "$query_status"
            fi
        fi
        ;;
esac

# Preserve recursive repair by default. Finding mismatches still scans every
# inode (O(total inodes)); only chown work is limited to mismatches. Large or
# pre-owned photo libraries can skip this scan with KEI_CHOWN_PHOTOS=0.
# Never follow symlinks or change their targets outside these volumes.
# Read-only mounts and traversal failures warn, then still drop privileges.
for d in /config /photos; do
    [ -d "$d" ] || continue
    if [ "$d" = /photos ] && [ "${KEI_CHOWN_PHOTOS:-1}" = 0 ]; then
        continue
    fi
    find "$d" \( \! -uid "$PUID" -o \! -gid "$PGID" \) \
        -exec chown -h "$PUID:$PGID" {} + 2>/dev/null ||
        echo "kei: warning: chown $d failed (read-only mount or inaccessible path?)" >&2
done

# gosu accepts numeric uid:gid and runs without an /etc/passwd entry.
exec gosu "$PUID:$PGID" "$@"
