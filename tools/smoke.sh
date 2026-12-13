#!/bin/sh
# A real server, three walking bots and the audit bot (vimp-bot --audit), over UDP on this machine: fails if the
# audit finds anything that FAILs. CI runs it on every push; run it from the repo's root after `cargo build`.
#   tools/smoke.sh [target dir, default target/debug] [seconds, default 8]
set -eu
bin="${1:-target/debug}"
secs="${2:-8}"
port=7797
log="$(mktemp -d)"
"$bin/vimp-server" --bind "127.0.0.1:$port" > "$log/server.log" 2>&1 &
server=$!
trap 'kill $server 2>/dev/null || true; rm -rf "$log"' EXIT
sleep 1
"$bin/vimp-bot" --server "127.0.0.1:$port" --count 3 --center 0,0,0 --seconds $((secs + 6)) > "$log/bots.log" 2>&1 &
sleep 1
status=0
"$bin/vimp-bot" --server "127.0.0.1:$port" --audit "$secs" || status=$?
echo "--- server"
tail -n 15 "$log/server.log"
exit $status
