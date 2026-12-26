#!/bin/sh
# kei container entrypoint.
#
# When PUID and PGID are set, drops to that UID:GID via gosu after fixing
# ownership of /config and /photos, whatever the command.
# KEI_CHOWN_PHOTOS=0 skips /photos. Without PUID/PGID, runs as root without
# changing ownership.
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
