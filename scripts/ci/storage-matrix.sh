#!/usr/bin/env bash
# Nightly storage matrix: run the publication, replacement, fs_util
# and sync_core suites on real Linux filesystems, then inject storage faults.
#
#   storage-matrix.sh verified     ext4, xfs, btrfs, case-folded ext4
#   storage-matrix.sh faults       full volume, full data folder, read-only folder,
#                                  lazy unmount
#   storage-matrix.sh unverified   exFAT, and NFS and SMB shares from localhost
#   storage-matrix.sh list         print the filesystems of each tier
#
# The unverified tier runs only by hand (storage-unverified.yml). exFAT is there because the
# suites do not pass on it: run under FUSE exFAT (exfat-fuse), 26 of 162
# failed. Most failures are test assumptions that exFAT cannot meet: file
# modes (chmod), symlinked parents, and the replacement tests. The
# rest are kei refusing, safely, to replace a copy with a new version
# ("Refusing to replace ... could not be verified after write planning"): the
# old copy stays and the new version is not saved.
#
# Linux only. Needs passwordless sudo for mkfs, mount and the share servers;
# the nightly workflow installs the tools. `unverified` changes host services:
# it replaces /etc/samba/smb.conf, adds a Samba user, restarts smbd and adds
# an NFS export. It refuses to run outside GitHub Actions unless
# KEI_STORAGE_MATRIX_HOST_SERVICES=1, and on exit it restores smb.conf and
# removes the export and the Samba user it added. Tests run as the invoking user,
# which must not be root, with TMPDIR inside the volume under test. Only the
# lazy-unmount test runs as root, because it unmounts its volume. Each run
# appends a result table to $GITHUB_STEP_SUMMARY when it is set.
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.."

VERIFIED=(ext4 xfs btrfs ext4-casefold)
UNVERIFIED=(exfat nfs smb)
SUITES=(
    download::file::publication::
    download::file::replacement
    download::file::move_aside::
    fs_util::
    sync_core::
)
SKIPS=(--skip sync_core::tests::copies_stress --skip sync_core::tests::bench_ --skip sync_core::tests::storage_faults::)
# The unverified tier tests the download folder on each volume. The sync
# state stays on the runner's own disk (KEI_TEST_STATE_ROOT), because kei
# does not support its data directory on a network share; the state file's
# own tests do not run there.
UNVERIFIED_SKIPS=(--skip sync_core::state::)
# Tests each unverified volume is expected to fail, and why. A run passes
# when its failures match these exactly.
BASELINE=scripts/ci/storage-baseline.toml
FAULTS=(
    storage_full_volume_fails_the_copy_and_recovers_when_space_returns
    storage_read_only_folder_fails_the_copy_and_recovers_when_writable
    storage_lazy_unmount_between_cycles_writes_nothing_to_the_bare_mountpoint
    storage_full_data_folder_names_the_folder_and_recovers_when_space_returns
)
# Image sizes in MiB. kei stops a cycle when the download folder has less
# than 1 GiB free (MIN_FREE_BYTES in src/lib.rs), so every volume must leave
# more than that after the filesystem's own overhead; otherwise the suites
# test the disk-space check instead of the filesystem. The full volume is the
# smallest that clears the floor, so filling it writes as little as possible
# and the copy succeeds once the filler is removed.
VOLUME_MIB=2048
FULL_VOLUME_MIB=1280
# The full data folder holds only the state file; the download folder stays
# on the runner's disk.
DATA_VOLUME_MIB=64

work="${KEI_STORAGE_WORK:-${RUNNER_TEMP:-/var/tmp}/kei-storage}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
uid="$(id -u)"
gid="$(id -g)"
results=()
probes=()
smb_conf_backup=""
smb_user_added=""
nfs_export_added=""

# Build once, outside every volume, and print the library test binary.
test_binary() {
    cargo test --locked --all-features --lib --no-run --message-format=json |
        python3 -c 'import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m.get("executable") and m["target"]["kind"] == ["lib"]:
        print(m["executable"])'
}

# scripts/require-tests.sh rejects a run that selected no test. On top of
# that, require a passing test from every filter and no failures. LOG FILTER...
require_tests() {
    local log=$1
    shift
    grep -Eq '^test result: ok\. [1-9][0-9]* passed; 0 failed;' "$log" || return 1
    filters_passed "$log" "$@"
}

# A passing test from every filter. LOG FILTER...
filters_passed() {
    local log=$1 passed filter
    shift
    passed="$(grep -E '^test [^ ]+ \.\.\. ok$' "$log" || true)"
    for filter in "$@"; do
        if ! grep -Fq -- "$filter" <<<"$passed"; then
            echo "storage matrix: no passing test for $filter" >&2
            return 1
        fi
    done
}

# Record one result row. NAME STATUS
record() {
    results+=("| $1 | $2 |")
    echo "storage matrix: $1: $2"
}

report() {
    {
        echo "## Storage matrix: $1"
        echo
        echo "| Volume | Result |"
        echo "|---|---|"
        printf '%s\n' "${results[@]}"
        echo
        if [ "${#probes[@]}" -gt 0 ]; then
            echo "What each volume supports, tried the way kei does it:"
            echo
            python3 scripts/ci/storage_probe.py header
            printf '%s\n' "${probes[@]}"
            echo
        fi
        if [ -s "$work/failures.md" ]; then cat "$work/failures.md" && echo; fi
    } >>"$summary"
    rm -f "$work/failures.md"
}

# Fail unless MOUNTPOINT holds a mount of FSTYPE, so a failed mount never
# lets the suites run on the disk underneath. MOUNTPOINT FSTYPE
mounted_as() {
    local actual
    actual="$(findmnt -n -o FSTYPE --mountpoint "$1" || true)"
    if [ "$actual" != "$2" ]; then
        echo "storage matrix: $1 is not a $2 mount (found '${actual:-nothing}')" >&2
        return 1
    fi
}

# Make, mount and hand over an image of NAME and SIZE (MiB) at MOUNTPOINT.
mount_image() {
    local name=$1 size=$2 mnt=$3 image="$work/$1.img" fstype=$1
    rm -f "$image" && truncate -s "${size}M" "$image" || return 1
    case $name in
        ext4) mkfs.ext4 -q -F -m 0 "$image" || return 1 ;;
        ext4-casefold)
            fstype=ext4
            mkfs.ext4 -q -F -m 0 -O casefold "$image" || return 1
            ;;
        xfs) mkfs.xfs -q -f "$image" || return 1 ;;
        btrfs) mkfs.btrfs -q -f "$image" || return 1 ;;
        exfat) mkfs.exfat -q "$image" || return 1 ;;
        *)
            echo "storage matrix: unknown filesystem $name" >&2
            return 1
            ;;
    esac
    mkdir -p "$mnt" || return 1
    if [ "$name" = exfat ]; then
        sudo mount -o "loop,uid=$uid,gid=$gid" "$image" "$mnt" || return 1
    else
        sudo mount -o loop "$image" "$mnt" && sudo chown "$uid:$gid" "$mnt" || return 1
    fi
    mounted_as "$mnt" "$fstype"
}

# Serve a share from localhost and mount it at MOUNTPOINT. KIND MOUNTPOINT
mount_share() {
    local kind=$1 mnt=$2 export="$work/export-$1"
    mkdir -p "$export" "$mnt" || return 1
    case $kind in
        nfs)
            nfs_export_added=1
            sudo mkdir -p /etc/exports.d &&
                echo "$export 127.0.0.1(rw,sync,no_subtree_check,insecure,all_squash,anonuid=$uid,anongid=$gid)" |
                sudo tee /etc/exports.d/kei-storage.exports >/dev/null &&
                sudo exportfs -ra &&
                sudo mount -t nfs -o vers=4.2 "127.0.0.1:$export" "$mnt" || return 1
            mounted_as "$mnt" nfs4
            ;;
        smb)
            # A throwaway account on a localhost-only share.
            local password="kei-storage-$RANDOM$RANDOM" user
            user="$(id -un)"
            if [ -z "$smb_conf_backup" ] && [ -e /etc/samba/smb.conf ]; then
                smb_conf_backup="$work/smb.conf.orig"
                sudo cp -a /etc/samba/smb.conf "$smb_conf_backup" || return 1
            fi
            if [ -z "$smb_user_added" ] && ! sudo pdbedit -u "$user" >/dev/null 2>&1; then
                smb_user_added="$user"
            fi
            printf '[global]\n   bind interfaces only = yes\n   interfaces = lo\n[kei]\n   path = %s\n   read only = no\n   valid users = %s\n   force user = %s\n' \
                "$export" "$user" "$user" | sudo tee /etc/samba/smb.conf >/dev/null &&
                printf '%s\n%s\n' "$password" "$password" | sudo smbpasswd -a -s "$user" >/dev/null &&
                sudo systemctl restart smbd &&
                printf 'username=%s\npassword=%s\n' "$user" "$password" >"$work/smb-credentials" &&
                chmod 600 "$work/smb-credentials" &&
                sudo mount -t cifs //127.0.0.1/kei "$mnt" \
                    -o "credentials=$work/smb-credentials,uid=$uid,gid=$gid,vers=3.1.1,noperm" || return 1
            mounted_as "$mnt" cifs
            ;;
    esac
}

# Undo what mount_share changed on the host. Runs on exit, so a failed or
# interrupted run cleans up too.
restore_host_services() {
    local mnt
    for mnt in "$work/mnt/nfs" "$work/mnt/smb"; do
        if mountpoint -q "$mnt"; then sudo umount "$mnt" || true; fi
    done
    if [ -n "$nfs_export_added" ]; then
        sudo rm -f /etc/exports.d/kei-storage.exports
        sudo exportfs -ra || true
    fi
    if [ -n "$smb_user_added" ]; then sudo smbpasswd -x "$smb_user_added" >/dev/null || true; fi
    if [ -n "$smb_conf_backup" ]; then
        sudo cp -a "$smb_conf_backup" /etc/samba/smb.conf && sudo systemctl restart smbd || true
    fi
    rm -f "$work/smb-credentials"
}

# `unverified` changes host services; allow it only where that is expected.
allow_host_services() {
    if [ "${GITHUB_ACTIONS:-}" != true ] && [ "${KEI_STORAGE_MATRIX_HOST_SERVICES:-}" != 1 ]; then
        echo "storage matrix: unverified replaces smb.conf, adds a Samba user and an NFS export;" \
            "set KEI_STORAGE_MATRIX_HOST_SERVICES=1 to run it outside GitHub Actions" >&2
        return 1
    fi
}

# Record what the volume at MOUNTPOINT supports; informational only. NAME MOUNTPOINT
probe() {
    local row
    if row="$(python3 scripts/ci/storage_probe.py "$1" "$2")"; then
        probes+=("$row")
        echo "storage matrix: $row"
    else
        echo "storage matrix: could not probe $1" >&2
    fi
}

# Run the suites with TMPDIR inside MOUNTPOINT. With STATE_ROOT, the
# sync_core harness keeps its state there instead. NAME MOUNTPOINT BINARY [STATE_ROOT]
run_suites() {
    local name=$1 mnt=$2 bin=$3 state=${4:-} log="$work/$1.log" tmp="$2/tmp" skips=("${SKIPS[@]}")
    local vars=(TMPDIR="$tmp")
    if [ -n "$state" ]; then
        vars+=(KEI_TEST_STATE_ROOT="$state")
        skips+=("${UNVERIFIED_SKIPS[@]}")
    fi
    if ! mkdir -p "$tmp"; then
        record "$name" "could not create $tmp"
        return 1
    fi
    if [ "$name" = ext4-casefold ]; then
        # Case folding applies to empty directories that ask for it.
        if ! sudo chattr +F "$tmp" || ! grep -q F < <(lsattr -d "$tmp" | awk '{print $1}'); then
            record "$name" "case folding could not be enabled"
            return 1
        fi
    fi
    if env "${vars[@]}" scripts/require-tests.sh "$bin" "${SUITES[@]}" "${skips[@]}" --test-threads=2 --color never >"$log" 2>&1 &&
        require_tests "$log" "${SUITES[@]}" && [ -z "$state" ]; then
        record "$name" "passed ($(grep -Eo '^test result: ok\. [0-9]+ passed' "$log" | grep -Eo '[0-9]+') tests)"
        return 0
    fi
    # The unverified tier passes when its failures are exactly the expected ones.
    if [ -n "$state" ]; then
        local check="$work/$name.check.md" matches=0
        : >"$check"
        if filters_passed "$log" "${SUITES[@]}" &&
            python3 scripts/ci/storage_failures.py check "$name" "$log" "$BASELINE" >"$check"; then
            matches=1
        fi
        cat "$check" >>"$work/failures.md"
        if [ "$matches" = 1 ]; then
            record "$name" "matches the baseline ($(grep -Eo '^test result: [A-Z]+\. [0-9]+ passed; [0-9]+ failed' "$log" |
                sed -E 's/^test result: [A-Z]+\. //'))"
            return 0
        fi
    fi
    # Every failure with its panic message; the full log is a job artifact.
    python3 scripts/ci/storage_failures.py summary "$name" "$log" | tee -a "$work/failures.md" >&2 ||
        tail -100 "$log" >&2
    record "$name" "failed"
    return 1
}

tier() {
    local kind=$1 bin fs failed=0
    shift
    rm -f "$work/failures.md"
    probes=()
    bin="$(test_binary)"
    for fs in "$@"; do
        local mnt="$work/mnt/$fs"
        local mount=(mount_image "$fs" "$VOLUME_MIB" "$mnt")
        case $fs in nfs | smb) mount=(mount_share "$fs" "$mnt") ;; esac
        local state=""
        if [ "$kind" = unverified ]; then
            state="$work/state-$fs"
            rm -rf "$state" && mkdir -p "$state"
        fi
        if "${mount[@]}"; then
            probe "$fs" "$mnt"
            run_suites "$fs" "$mnt" "$bin" "$state" || failed=1
        else
            record "$fs" "could not be mounted"
            failed=1
        fi
        if mountpoint -q "$mnt"; then sudo umount "$mnt" || failed=1; fi
    done
    report "$kind"
    if [ "$kind" = unverified ]; then
        printf '%s\n\n' "Known on exFAT under FUSE: 26 of 162 tests failed. Most are test assumptions (file modes, symlinked parents, the replacement tests); the rest are kei safely refusing to replace a copy with a new version, so the new version is not saved. NFS and SMB have no recorded baseline yet." >>"$summary"
    fi
    return "$failed"
}

# Run one ignored fault test by exact name. NAME [sudo]
run_fault() {
    local name=$1 log="$work/$1.log" full="sync_core::tests::storage_faults::$1"
    shift
    if scripts/require-tests.sh "$@" "$bin" --ignored --exact "$full" --color never >"$log" 2>&1 &&
        require_tests "$log" "$full"; then
        record "$name" passed
        return 0
    fi
    tail -100 "$log" >&2
    record "$name" failed
    return 1
}

faults() {
    local failed=0 bin
    if [ "$uid" = 0 ]; then
        echo "storage matrix: run faults as a user that file modes apply to, not root" >&2
        return 1
    fi
    bin="$(test_binary)"
    mkdir -p "$work/tmp"
    # A full disk: just above kei's free-space floor, with no blocks reserved
    # for root.
    mount_image ext4 "$FULL_VOLUME_MIB" "$work/mnt/full"
    KEI_TEST_STORAGE_FULL="$work/mnt/full" TMPDIR="$work/tmp" run_fault "${FAULTS[0]}" env || failed=1
    sudo umount "$work/mnt/full"
    # A folder the user may not write to.
    mount_image ext4 "$VOLUME_MIB" "$work/mnt/permission"
    KEI_TEST_STORAGE_PERMISSION="$work/mnt/permission" TMPDIR="$work/tmp" run_fault "${FAULTS[1]}" env || failed=1
    sudo umount "$work/mnt/permission"
    # A volume that goes away between cycles; the test unmounts it.
    mount_image ext4 "$VOLUME_MIB" "$work/mnt/lazy"
    run_fault "${FAULTS[2]}" sudo env "PATH=$PATH" "KEI_TEST_STORAGE_UNMOUNT=$work/mnt/lazy" "TMPDIR=$work/tmp" ||
        failed=1
    if mountpoint -q "$work/mnt/lazy"; then sudo umount "$work/mnt/lazy"; fi
    # A full data folder (KEI_DATA_DIR), with the download folder elsewhere.
    mount_image ext4 "$DATA_VOLUME_MIB" "$work/mnt/data"
    KEI_TEST_STORAGE_DATA_FULL="$work/mnt/data" TMPDIR="$work/tmp" run_fault "${FAULTS[3]}" env || failed=1
    sudo umount "$work/mnt/data"
    report faults
    return "$failed"
}

# Sourced by scripts/ci/test_storage_matrix.py to exercise require_tests.
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    case "${1:-}" in
        verified | unverified | faults) mkdir -p "$work" ;;
    esac
    case "${1:-}" in
        verified) tier verified "${VERIFIED[@]}" ;;
        unverified)
            allow_host_services
            trap restore_host_services EXIT
            tier unverified "${UNVERIFIED[@]}"
            ;;
        faults) faults ;;
        list)
            echo "verified: ${VERIFIED[*]}"
            echo "unverified: ${UNVERIFIED[*]}"
            echo "faults: ${FAULTS[*]}"
            ;;
        *)
            echo "usage: storage-matrix.sh verified|faults|unverified|list" >&2
            exit 2
            ;;
    esac
fi
