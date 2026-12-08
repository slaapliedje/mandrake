#!/bin/sh
# Run m2replay on the real V4 and compare its result with the PC build's.
#
#   v4-replay.sh upload   one-time: copy the data folder and films to Games:mandrake/data
#   v4-replay.sh run FILM [TICKS]
#
# Needs V4_HOST (address of the V4) and MANDRAKE_DATA (the PC's data folder). Follows the V4 rules:
# refuses if RAM:v4-busy exists or anything but the system is running, writes its own marker,
# and removes its files and the marker afterwards. One command per rsh call (on ApolloOS a
# multi-line command runs only its first line).
set -eu
: "${V4_HOST:?set V4_HOST}" "${MANDRAKE_DATA:?set MANDRAKE_DATA}"
HERE=$(cd "$(dirname "$0")/../.." && pwd)
R() { timeout -s KILL 60 rsh -n "$V4_HOST" "$1"; }
DEST=Games:mandrake
NEED_MB=700
T=$(mktemp -d)

guard() {
    # Coffin's "not found" message also names the file, so look for the error, not the name.
    if ! R 'List RAM:v4-busy QUICK' 2>&1 | grep -q 'not found'; then
        echo "V4 busy: $(R 'Type RAM:v4-busy')" >&2; exit 1
    fi
    others=$(R 'Status' | grep -vE 'ConClip|amigasshd|PatchASL|Workbench|AROSTCP|rshd|Status|IPrefs|Shell|TitleShadow|VisualPrefs|Birdie|XpkMasterPrefs|bebbosshd|NetLogViewer|ToolsDaemon|TCP/IP Superserver' || true)
    if [ -n "$others" ]; then echo "V4 running something:" >&2; echo "$others" >&2; exit 1; fi
    R 'Echo >RAM:v4-busy "mandrake m2replay"'
    trap 'R "Delete RAM:v4-busy QUIET" || true' EXIT
}

case "${1:-}" in
upload)
    R 'Info Games:'
    printf 'Free space above must exceed %s MB. Continue? [y/N] ' "$NEED_MB"; read -r ok
    [ "$ok" = y ] || exit 1
    guard
    R "MakeDir $DEST" || true
    R "MakeDir $DEST/data" || true
    for d in tags plugins recordings; do
        scp -q -r "$MANDRAKE_DATA/$d" "${V4_USER:-$USER}@$V4_HOST:$DEST/data/"
    done
    R "List $DEST/data ALL NOHEAD FILES"
    ;;
run)
    film=$2; ticks=${3:-18000}
    guard
    B=$HERE/amiga/target/m68k-unknown-amigaos/release/m2replay
    scp -q "$B" "${V4_USER:-$USER}@$V4_HOST:RAM:m2replay"
    R "RAM:m2replay $DEST/data $DEST/data/recordings/$film --ticks $ticks" | tee "$T/v4"
    R 'Delete RAM:m2replay QUIET'
    echo "--- PC:"
    "$HERE/target/release/m2replay" "$MANDRAKE_DATA" "$MANDRAKE_DATA/recordings/$film" --ticks "$ticks" | tail -1 | tee "$T/pc"
    if [ "$(tail -1 "$T/v4")" = "$(cat "$T/pc")" ]; then echo "MATCH"; else echo "DIFFERENT"; exit 2; fi
    ;;
*) sed -n 2,9p "$0"; exit 1 ;;
esac
