#!/bin/bash
# worldserver's Docker healthcheck (design §7.4). Exit 0 = healthy.
set -u -o pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=docker/lib/common.sh
. "$here/common.sh"
# shellcheck source=docker/lib/db.sh
. "$here/db.sh"

# 1. a live TCP connection on every probe, whatever the token says
tcp_open 127.0.0.1 "$WORLD_PORT" || exit 1
start=$(cat "$READY_DIR/world-start-id" 2>/dev/null) || exit 1
[ -n "$start" ] || exit 1
# 2. this start already passed the remaining checks
ready=$(cat "$READY_DIR/world-ready" 2>/dev/null || true)
[ "$ready" = "$start" ] && exit 0
# 3. bots initialised in this start (Server.log is deleted at step 0) and the required migration's columns exist
if [ "$PLAYERBOT_ENABLE" = 1 ]; then
  grep -qF '[PlayerbotV2] Initialization complete.' "$LOGS_DIR/Server.log" 2>/dev/null || exit 1
  bot_columns_present || exit 1
fi
# 4. commit the pending version, if any
commit_pending || exit 1
# 5. the token for this start
{ printf '%s' "$start" > "$READY_DIR/world-ready.tmp" && mv -f "$READY_DIR/world-ready.tmp" "$READY_DIR/world-ready"; } || exit 1
exit 0
