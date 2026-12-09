#!/usr/bin/env bash
# Makes ROOT: Alpine's minirootfs with PACKAGES installed by the static apk, for
# chrome/linux/build.sh and chrome/wasm-linux/build-image.sh. The packages are checked
# against the keys the minirootfs carries.
#
# It does not wait for good on a download that has stopped arriving, which apk can: on
# 2026-12-07 one stood for hours on a connection that delivered nothing more, its own
# network timeout notwithstanding. An install whose root and package cache have both
# stood still for SPINDLE_APK_STALL seconds (180) is ended and begun again on a fresh
# copy of the minirootfs; the cache keeps the packages that did arrive. After three such
# tries it fails and says so. Any other failure of apk is the build's, at once.
#
# usage: chrome/linux/alpine-root.sh APK_STATIC MINIROOTFS_TGZ CACHE_DIR ROOT PACKAGE...
set -euo pipefail
usage="usage: chrome/linux/alpine-root.sh APK_STATIC MINIROOTFS_TGZ CACHE_DIR ROOT PACKAGE..."
apk=${1:?$usage}
minirootfs=${2:?$usage}
cache=${3:?$usage}
root=${4:?$usage}
shift 4
[ $# -gt 0 ] || { echo "$usage" >&2; exit 1; }
stall=${SPINDLE_APK_STALL:-180}
[[ $stall =~ ^[1-9][0-9]*$ ]] || { echo "SPINDLE_APK_STALL is a number of seconds, not '$stall'" >&2; exit 1; }
step=5
[ "$stall" -ge "$step" ] || step=$stall

stalled=$(mktemp)
job=
watch=
# Unquoted on purpose: each is empty until it is started.
trap 'kill $job $watch 2>/dev/null || true; rm -f "$stalled"' EXIT
# What the install has on disk so far, in kilobytes: it grows while packages arrive.
size() { du -sk "$root" "$cache" 2>/dev/null | cut -f1 | tr '\n' ' '; }

for try in 1 2 3; do
    rm -rf "$root"
    mkdir -p "$root" "$cache"
    tar xzf "$minirootfs" -C "$root" --no-same-owner
    : > "$stalled"
    "$apk" --root "$root" --arch x86 --usermode --no-interactive \
        --update-cache --cache-dir "$cache" add "$@" >/dev/null &
    job=$!
    # The watcher keeps none of the build's output open (its last sleep may outlive it).
    (
        last=
        still=0
        while sleep "$step"; do
            now=$(size) || true
            if [ "$now" = "$last" ]; then still=$((still + step)); else still=0; last=$now; fi
            if [ "$still" -ge "$stall" ]; then
                echo stalled > "$stalled"
                kill "$job" 2>/dev/null || true
                sleep 5
                kill -9 "$job" 2>/dev/null || true
                exit 0
            fi
        done
    ) </dev/null >/dev/null 2>&1 &
    watch=$!
    status=0
    wait "$job" || status=$?
    job=
    kill "$watch" 2>/dev/null || true
    wait "$watch" 2>/dev/null || true
    watch=
    [ "$status" != 0 ] || exit 0
    [ -s "$stalled" ] || exit "$status"
    echo "installing packages into $root stood still for $stall seconds (try $try of 3)" >&2
done
echo "the packages did not arrive: Alpine's mirror gave nothing for $stall seconds, three times over" >&2
exit 1
