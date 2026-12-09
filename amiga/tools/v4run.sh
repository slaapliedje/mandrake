#!/usr/bin/env bash
# v4run.sh NAME COMMAND...: run one AmigaDOS command on the V4 over rsh, guarded.
#
# Refuses to start while RAM:v4-busy exists or a program of ours (m2view, m2frame, m2replay,
# pcsamp) shows in Status. Writes NAME into RAM:v4-busy, runs the command with its output on
# stdout, then waits for our programs to leave Status before deleting the marker. A program
# still there after V4RUN_WAIT seconds (default 120) keeps the marker and makes the script
# fail (status 3; 2 when refusing to start): killing rsh on this side does not stop the
# program on the V4, and a stray copy beside the next run (two Maggie users) can wedge it.
#
# V4HOST names the V4; V4RUN_TIMEOUT caps the command (seconds, default 600).
set -u
host=${V4HOST:?set V4HOST to the V4 address}
name=${1:?usage: v4run.sh NAME COMMAND...}
shift
cmd="$*"
ours='m2view|m2frame|m2replay|pcsamp|tritest'

r() { timeout -s KILL "${2:-60}" rsh -n "$host" "$1" 2>&1 | grep -v 'closed by remote'; }
running() { r 'Status' | grep -E "Loaded as command: .*($ours)" ; }

if ! r 'List RAM:v4-busy QUICK' | grep -q 'object not found'; then
    echo "v4run: RAM:v4-busy exists: $(r 'Type RAM:v4-busy')" >&2
    exit 2
fi
if running >&2; then
    echo "v4run: a program of ours is still running on the V4" >&2
    exit 2
fi
r "Echo >RAM:v4-busy \"$name\"" >/dev/null
r "$cmd" "${V4RUN_TIMEOUT:-600}"
deadline=$((SECONDS + ${V4RUN_WAIT:-120}))
while running >/dev/null; do
    if ((SECONDS > deadline)); then
        echo "v4run: still running on the V4 after the command; RAM:v4-busy kept" >&2
        running >&2
        exit 3
    fi
    sleep 5
done
r 'Delete RAM:v4-busy QUIET' >/dev/null
exit 0
