#!/bin/sh
set -eu

if [ "$#" -ne 1 ] || [ ! -x "$1" ]; then
    printf '%s\n' 'Usage: sh tools/bench-wsl-tmpfs.sh /path/to/linux-release-profiles-test' >&2
    exit 2
fi

exec unshare --mount --propagation private sh -eu -c '
    scratch=$(mktemp -d /tmp/aot-tune-bench.XXXXXX)
    cleanup() {
        if mountpoint -q "$scratch"; then umount "$scratch"; fi
        rmdir "$scratch"
    }
    trap cleanup EXIT
    mount -t tmpfs -o size=64m,nosuid,nodev,mode=0700 tmpfs "$scratch"
    test "$(findmnt -n -o FSTYPE --target "$scratch")" = tmpfs
    printf "Fixture filesystem: "
    findmnt -n -o TARGET,FSTYPE --target "$scratch"
    export TMPDIR="$scratch"
    "$1" --exact warm_switch_latency_sample --ignored --nocapture
' sh "$1"
