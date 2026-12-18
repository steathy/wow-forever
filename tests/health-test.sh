#!/bin/bash
# Health probe, login gate, backup-daemon gating, the backup schedule across DST changes and daily pruning
# (design §13 Health test). Runs the scripts on this host.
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

# backup schedule: the next valid local BACKUP_TIME strictly after "now", at least 60 s away. Europe/Berlin in 2027
# springs forward on 28 March (02:00 -> 03:00: that day has no 02:30) and falls back on 31 October (03:00 -> 02:00:
# that day has 02:30 twice). Moments are written with explicit UTC offsets, so the expectations need no time zone.
at() { date -d "$1" +%s; }
# next_in <TZ> <HH:MM> <moment>: next_run_in's answer at <moment>
next_in() {
  TZ=$1 BACKUP_TIME=$2 bash -c '. "$1/docker/lib/common.sh"; . "$1/docker/lib/backup.sh"; next_run_in "$2"' _ "$repo" "$(at "$3")"
}
tz=Europe/Berlin
assert_eq "schedule: 02:30, the day before the gap, after its run: the day after the gap" \
  $(( $(at "2027-03-29 02:30 +0200") - $(at "2027-03-27 03:00 +0100") )) "$(next_in $tz 02:30 "2027-03-27 03:00 +0100")"
assert_eq "schedule: 02:30 on the gap day: the next day" \
  $(( $(at "2027-03-29 02:30 +0200") - $(at "2027-03-28 01:00 +0100") )) "$(next_in $tz 02:30 "2027-03-28 01:00 +0100")"
assert_eq "schedule: 04:30 on the gap day: that day, 2.5 real hours after 01:00" \
  9000 "$(next_in $tz 04:30 "2027-03-28 01:00 +0100")"
assert_eq "schedule: 04:30 on a normal day" 5400 "$(next_in $tz 04:30 "2027-06-15 03:00 +0200")"
assert_eq "schedule: exactly at BACKUP_TIME: the next day, never 0" 86400 "$(next_in $tz 04:30 "2027-06-15 04:30 +0200")"
assert_eq "schedule: 30 s before BACKUP_TIME: at least 60" 60 "$(next_in $tz 04:30 "2027-06-15 04:29:30 +0200")"
assert_eq "schedule: 04:30 on the fall-back day, 5.5 real hours after midnight" \
  19800 "$(next_in $tz 04:30 "2027-10-31 00:00 +0200")"
fb=$(next_in $tz 02:30 "2027-10-31 00:00 +0200")
assert_ok "schedule: 02:30 on the fall-back day is one of its two 02:30s" grep -qxE '9000|12600' <<<"$fb"
after=$(( $(at "2027-10-31 00:00 +0200") + fb + 61 ))
assert_eq "schedule: after that run, the next is the next day (the repeated hour runs once)" \
  $(( $(at "2027-11-01 02:30 +0100") - after )) "$(next_in $tz 02:30 "@$after")"

# daily pruning: archives at least BACKUP_KEEP_DAYS days old go; younger ones and any other file stay
pd=$work/prune; mkdir -p "$pd/daily"; now=$(date +%s)
touch -d "@$((now - 6 * 86400 - 82800))" "$pd/daily/daily-v0.0.1-aaaaaaa-young.sql.gz"
touch -d "@$((now - 7 * 86400 - 3600))" "$pd/daily/daily-v0.0.1-aaaaaaa-old.sql.gz"
touch "$pd/daily/daily-v0.0.1-aaaaaaa-new.sql.gz"
touch -d "@$((now - 30 * 86400))" "$pd/daily/daily-v0.0.1-aaaaaaa-old.sql.gz.partial" "$pd/daily/notes.txt"
BACKUP_DIR=$pd BACKUP_KEEP_DAYS=7 bash -c '. "$1/docker/lib/common.sh"; . "$1/docker/lib/backup.sh"; prune_daily' _ "$repo"
assert_ok "prune: 6 days 23 hours old is kept" test -e "$pd/daily/daily-v0.0.1-aaaaaaa-young.sql.gz"
assert_ok "prune: 7 days 1 hour old is deleted" test ! -e "$pd/daily/daily-v0.0.1-aaaaaaa-old.sql.gz"
assert_ok "prune: today's is kept" test -e "$pd/daily/daily-v0.0.1-aaaaaaa-new.sql.gz"
assert_ok "prune: a .partial file is left alone" test -e "$pd/daily/daily-v0.0.1-aaaaaaa-old.sql.gz.partial"
assert_ok "prune: other files are left alone" test -e "$pd/daily/notes.txt"
finish
