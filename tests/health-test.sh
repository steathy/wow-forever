#!/bin/bash
# Health probe, login gate and backup-daemon gating (design §13 Health test). Runs the scripts on this host.
# Needs docker (for MySQL), the mysql/mysqldump clients and python3.
# shellcheck disable=SC2317  # helpers run through trap and the assert_* wrappers
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); repo=$(dirname "$here")
# shellcheck source=tests/lib.sh
. "$here/lib.sh"
work=$(mktemp -d); id=fcht$$
port=$((33100 + RANDOM % 800)); wport=$((34100 + RANDOM % 800))
listener=""
cleanup() { [ -n "$listener" ] && kill "$listener" 2>/dev/null; docker rm -fv "$id" >/dev/null 2>&1; rm -rf "$work"; }
trap cleanup EXIT
docker run -d --name "$id" -e MYSQL_ROOT_PASSWORD=rootpw -p "127.0.0.1:$port:3306" mysql:8.4 --skip-log-bin >/dev/null
export DB_HOST=127.0.0.1 DB_PORT=$port DB_USER=trinity DB_PASSWORD=apppw MYSQL_ROOT_PASSWORD=rootpw \
  FOREVER_VERSION=v0.0.1-aaaaaaa WORLD_HOST=127.0.0.1 WORLD_PORT=$wport TC_ROOT=$work/tc LOGS_DIR=$work/logs \
  READY_DIR=$work/ready BACKUP_DIR=$work/backups PLAYERBOT_ENABLE=1
mkdir -p "$TC_ROOT" "$LOGS_DIR" "$READY_DIR" "$BACKUP_DIR"
printf '# migration 83 (test)\nformation_spacing\nspacing_yd\n' > "$TC_ROOT/bot-required.txt"
ep() { bash "$repo/docker/entrypoint.sh" "$@"; }
health() { bash "$repo/docker/lib/health.sh"; }
gate() { bash -c '. "$1/docker/lib/common.sh"; . "$1/docker/lib/gate.sh"; gate_open' _ "$repo"; }
rootq() { MYSQL_PWD=rootpw mysql --protocol=TCP -h127.0.0.1 -P"$port" -uroot -N -B -e "$1"; }
st() { rootq "SELECT v FROM forever_deploy.state WHERE k = '$1'"; }
listen() {
  python3 - "$wport" <<'PY' &
import socket, sys
s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", int(sys.argv[1]))); s.listen(64)
while True:
    c, _ = s.accept(); c.close()
PY
  listener=$!
  sleep 0.5
}
unlisten() { kill "$listener" 2>/dev/null; wait "$listener" 2>/dev/null; listener=""; }
start_id() { printf '%s' "$1" > "$READY_DIR/world-start-id"; rm -f "$READY_DIR/world-ready"; }
ok_log() { echo '[PlayerbotV2] Initialization complete.' > "$LOGS_DIR/Server.log"; }
daily_count() { find "$BACKUP_DIR/daily" -name 'daily-*.sql.gz' 2>/dev/null | wc -l; }

for _ in $(seq 1 120); do rootq "SELECT 1" >/dev/null 2>&1 && break; sleep 2; done
assert_ok "db-init" ep db-init
rootq "CREATE TABLE characters.playerbot_v2_character (guid INT PRIMARY KEY, formation_spacing TINYINT, spacing_yd FLOAT)"
rootq "INSERT INTO forever_deploy.state VALUES ('install_complete', '1'), ('playerbot_seeded', '1'), ('pending_version', 'v0.0.1-aaaaaaa')"

# health probe
listen
start_id s1; ok_log
assert_exit "healthy: listener, success line, columns" 0 health
assert_eq "token written" s1 "$(cat "$READY_DIR/world-ready")"
assert_eq "pending committed" v0.0.1-aaaaaaa "$(st deployed_version)"
assert_eq "pending cleared" "" "$(st pending_version)"
assert_exit "second probe uses the token" 0 health
unlisten
assert_exit "token present but port closed: unhealthy" 1 health
printf old > "$READY_DIR/world-start-id"; printf old > "$READY_DIR/world-ready"
assert_exit "both old files match, port closed: unhealthy" 1 health
listen
start_id s2; ok_log
rootq "ALTER TABLE characters.playerbot_v2_character DROP COLUMN spacing_yd"
rootq "INSERT INTO forever_deploy.state VALUES ('pending_version', 'v0.0.1-aaaaaaa')"
assert_exit "migration recorded but column missing: unhealthy" 1 health
assert_ok "no token written" test ! -e "$READY_DIR/world-ready"
assert_eq "no commit while unhealthy" v0.0.1-aaaaaaa "$(st pending_version)"
rootq "ALTER TABLE characters.playerbot_v2_character ADD COLUMN spacing_yd FLOAT"
: > "$LOGS_DIR/Server.log"
assert_exit "success line absent: unhealthy" 1 health
PLAYERBOT_ENABLE=0 assert_exit "bots off: TCP alone suffices" 0 health
ok_log
assert_ok "step 0 of a new start" ep call invalidate_readiness
assert_ok "step 0 removed the old Server.log" test ! -e "$LOGS_DIR/Server.log"
echo '[PlayerbotV2] Schema migration failed; module disabled.' > "$LOGS_DIR/Server.log"
assert_exit "module failure in the new start: unhealthy" 1 health

# login gate
printf new > "$READY_DIR/world-start-id"; printf old > "$READY_DIR/world-ready"
assert_exit "gate: stale token stays closed" 1 gate
: > "$READY_DIR/world-start-id"; : > "$READY_DIR/world-ready"
assert_exit "gate: empty token stays closed" 1 gate
printf s3 > "$READY_DIR/world-start-id"; printf s3 > "$READY_DIR/world-ready"
assert_exit "gate: matching token and listener open" 0 gate
unlisten
assert_exit "gate: matching token without listener stays closed" 1 gate

# backup daemon gating (a skipped manual run exits 1, so callers never mistake an older archive for a new one)
assert_exit "backup-now with the gate closed exits 1" 1 ep backup-now
assert_eq "no archive while the gate is closed" 0 "$(daily_count)"
listen
rootq "INSERT INTO forever_deploy.state VALUES ('pending_version', 'v0.0.2-bbbbbbb')"
assert_exit "backup-now while an upgrade is pending exits 1" 1 ep backup-now
assert_eq "no archive while an upgrade is pending" 0 "$(daily_count)"
rootq "DELETE FROM forever_deploy.state WHERE k IN ('pending_version', 'install_complete')"
assert_exit "backup-now before install_complete exits 1" 1 ep backup-now
assert_eq "no archive before install_complete" 0 "$(daily_count)"
rootq "INSERT INTO forever_deploy.state VALUES ('install_complete', '1')"
out=$(ep backup-now 2>/dev/null); rc=$?
assert_eq "backup-now when ready and committed" 0 "$rc"
assert_eq "one archive written" 1 "$(daily_count)"
assert_ok "backup-now prints the archive it wrote" test -f "$out"
unlisten
assert_exit "backup-now with the gate closed and an older archive present exits 1" 1 ep backup-now
assert_eq "the older archive is still the only one" 1 "$(daily_count)"
finish
