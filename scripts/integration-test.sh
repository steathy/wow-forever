#!/bin/bash
# Full-stack integration scenarios on the build workstation with real game data (design §13 Integration).
# Usage: scripts/integration-test.sh <image> <data-dir> <scenario>
#   scenarios: fresh | dump-failure | interrupted-import | delayed-mysql | missing-bot-migration | daemon-restart
# Each scenario uses its own compose project on 127.0.0.1 and removes it (volumes included) afterwards.
# 127.0.0.1 ports 1119, 8081, 8095 and 18443 must be free. daemon-restart restarts Docker: run it as root.
# Login is judged by a TLS handshake on 1119, never by a bare TCP connect: Docker's port proxy accepts TCP
# connections on the host even when nothing listens in the container.
# shellcheck disable=SC2317  # helpers run through trap and the assert_* wrappers
set -uo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
# shellcheck source=tests/lib.sh
. "$repo/tests/lib.sh"
image=${1:?usage: integration-test.sh <image> <data-dir> <scenario>}
data=${2:?missing data dir}
scenario=${3:?missing scenario}
tag=${image##*:}
[ "${image%:*}" = bluerocky/forevercore ] || { echo "the image must be bluerocky/forevercore:<tag>" >&2; exit 1; }
P=""; D=""; UP_PID=""; SRV_PID=""

# setup <name>: a fresh project folder with .env, certificates and folders
setup() {
  P=fcit-$1-$$
  D=$(mktemp -d)
  mkdir -p "$D/logs" "$D/backups" "$D/overrides" "$D/certs"
  chmod 0777 "$D/logs" "$D/backups"
  ln -s "$data" "$D/data"
  "$repo/scripts/gen-certs.sh" "$D/pki" >/dev/null 2>&1 || { echo "gen-certs failed" >&2; exit 1; }
  cp "$D/pki/forever.cert.pem" "$D/pki/forever.key.pem" "$D/certs/"
  chmod 0644 "$D/certs/"*
  cp "$repo/compose/docker-compose.yml" "$D/docker-compose.yml"
  cat > "$D/.env" <<EOF
FOREVER_TAG=$tag
TZ=Etc/UTC
APPDATA=$D
MYSQL_ROOT_PASSWORD=$(openssl rand -hex 16)
DB_PASSWORD=$(openssl rand -hex 16)
SERVER_ADDRESS=127.0.0.1
CONTAINER_PREFIX=$P
EOF
}
dc() { (cd "$D" && docker compose -p "$P" "$@"); }
# up_async: docker compose up -d in the background (it blocks until dependencies are healthy)
up_async() { dc up -d > "$D/up.log" 2>&1 & UP_PID=$!; }
up_wait() { wait "$UP_PID"; }
teardown() {
  [ -n "$D" ] || return 0
  [ -n "$UP_PID" ] && kill "$UP_PID" 2>/dev/null
  if [ -n "$SRV_PID" ]; then kill "$SRV_PID" 2>/dev/null; exec 8>&-; fi
  dc down -v --remove-orphans >/dev/null 2>&1
  docker run --rm -v "$D:/d" --user 0 --entrypoint rm "$image" -rf /d/logs /d/backups >/dev/null 2>&1
  rm -rf "$D"
  D=""; P=""; UP_PID=""; SRV_PID=""
}
trap teardown EXIT
health_of() { docker inspect -f '{{.State.Health.Status}}' "$P-$1" 2>/dev/null; }
wait_healthy() {
  local limit=$2 start=$SECONDS
  until [ "$(health_of "$1")" = healthy ]; do (( SECONDS - start > limit )) && return 1; sleep 10; done
}
rootq() { docker exec -e MYSQL_PWD="$(sed -n 's/^MYSQL_ROOT_PASSWORD=//p' "$D/.env")" "$P-db" mysql -uroot -N -B -e "$1"; }
state_all() { rootq "SELECT CONCAT(k, '=', v) FROM forever_deploy.state ORDER BY k" | paste -sd' ' -; }
# tls_ok <port> <ca-file> [name]: a verified TLS handshake for <name> (default: the login host name)
tls_ok() {
  local name=${3:-trinity.actual.battle.net}
  echo | timeout 10 openssl s_client -connect "127.0.0.1:$1" -servername "$name" \
    -verify_hostname "$name" -verify_return_error -CAfile "$2" >/dev/null 2>&1
}
# wait_for <seconds> <command...>: poll until the command succeeds (1 on timeout)
wait_for() {
  local limit=$1 start=$SECONDS
  shift
  until "$@"; do (( SECONDS - start > limit )) && return 1; sleep 5; done
}
db_init_exited() { [ "$(docker inspect -f '{{.State.Status}}' "$P-db-init" 2>/dev/null)" = exited ]; }
auto_populating() { [ "$(docker logs "$P-worldserver" 2>&1 | grep -c 'auto populating')" -gt 0 ]; }
port_accepts() { timeout 2 bash -c "exec 3<>/dev/tcp/127.0.0.1/$1" 2>/dev/null; }
login_open() { tls_ok 1119 "$D/pki/ca/forever_root_ca.crt"; }
# shellcheck disable=SC2016  # expands inside the container
world_listening() { docker exec "$P-worldserver" bash -c 'exec 3<>/dev/tcp/127.0.0.1/8095' 2>/dev/null; }
# login_closed_until_healthy <seconds>: login stayed closed while worldserver was not yet healthy (observed at least once)
login_closed_until_healthy() {
  local limit=$1 start=$SECONDS seen=0
  until [ "$(health_of worldserver)" = healthy ]; do
    seen=$((seen + 1))
    if login_open; then echo "login opened before worldserver was healthy" >&2; return 1; fi
    (( SECONDS - start > limit )) && return 1
    sleep 5
  done
  [ "$seen" -gt 0 ] || { echo "worldserver was already healthy: nothing was observed" >&2; return 1; }
}

scenario_fresh() {
  setup fresh
  up_async
  assert_ok "login closed until worldserver is healthy" login_closed_until_healthy 3600
  assert_ok "docker compose up succeeded" up_wait
  assert_ok "bnetserver healthy" wait_healthy bnetserver 300
  assert_ok "login open (TLS handshake on 1119)" login_open
  assert_ok "World initialized in the log" grep -q "World initialized" "$D/logs/Server.log"
  assert_eq "realm address" 127.0.0.1 "$(rootq 'SELECT address FROM auth.realmlist WHERE id = 70')"
  assert_eq "realm port" 8095 "$(rootq 'SELECT port FROM auth.realmlist WHERE id = 70')"
  assert_eq "deployed version committed by the health check" "$tag" \
    "$(rootq "SELECT v FROM forever_deploy.state WHERE k = 'deployed_version'")"
  assert_ok "TLS 1119 verifies trinity.actual.battle.net" tls_ok 1119 "$D/pki/ca/forever_root_ca.crt"
  assert_ok "TLS 8081 verifies trinity.actual.battle.net" tls_ok 8081 "$D/pki/ca/forever_root_ca.crt"
  mkdir -p "$D/wrong"
  cp -r "$D/pki/ca" "$D/wrong/"
  CERT_HOST=wrong.actual.battle.net "$repo/scripts/gen-certs.sh" "$D/wrong" >/dev/null 2>&1
  # stdin stays open through a FIFO (s_server exits on EOF); teardown kills the server on every path
  mkfifo "$D/wrong/stdin"
  openssl s_server -accept 127.0.0.1:18443 -cert "$D/wrong/forever.cert.pem" -key "$D/wrong/forever.key.pem" -quiet \
    <"$D/wrong/stdin" >/dev/null 2>&1 &
  SRV_PID=$!
  exec 8>"$D/wrong/stdin"
  assert_ok "the wrong-name test server accepts connections" wait_for 30 port_accepts 18443
  assert_ok "positive control: the same server verifies under its own name" \
    tls_ok 18443 "$D/pki/ca/forever_root_ca.crt" wrong.actual.battle.net
  assert_fails "a trusted certificate for another name is rejected" tls_ok 18443 "$D/pki/ca/forever_root_ca.crt"
  kill "$SRV_PID" 2>/dev/null; exec 8>&-; SRV_PID=""
  assert_ok "worldserver listens on 8095 inside its container" world_listening
  teardown
}

scenario_dump_failure() {
  local realm before
  setup dumpfail
  up_async
  assert_ok "first install: docker compose up succeeded" up_wait
  assert_ok "first install healthy" wait_healthy worldserver 600
  dc stop bnetserver backup worldserver >/dev/null 2>&1
  realm=$(rootq 'SELECT CONCAT(address, ":", port) FROM auth.realmlist WHERE id = 70')
  before=$(state_all)
  chmod 0555 "$D/backups"
  printf 'services:\n  worldserver:\n    environment:\n      FOREVER_VERSION: test-next-version\n' > "$D/docker-compose.override.yml"
  dc up -d --no-deps worldserver >/dev/null 2>&1
  sleep 90
  assert_ok "worldserver refused to start" bash -c "docker logs '$P-worldserver' 2>&1 | grep -q 'the pre-update dump failed'"
  assert_eq "realm row unchanged" "$realm" "$(rootq 'SELECT CONCAT(address, ":", port) FROM auth.realmlist WHERE id = 70')"
  assert_eq "state unchanged" "$before" "$(state_all)"
  assert_fails "login stays closed" login_open
  chmod 0777 "$D/backups"
  teardown
}

scenario_interrupted_import() {
  setup interrupted
  dc up -d db-init >/dev/null 2>&1 || { fail "starting database and db-init"; return; }
  wait_for 3600 db_init_exited || { fail "db-init did not exit within 3600 s"; return; }
  dc up -d --no-deps worldserver >/dev/null 2>&1
  wait_for 1800 auto_populating || { fail "the first database setup did not start within 1800 s"; return; }
  sleep 20
  docker kill "$P-worldserver" >/dev/null 2>&1
  dc up -d --no-deps worldserver >/dev/null 2>&1
  sleep 90
  assert_ok "a restart after an interrupted import stops with the recovery text" \
    bash -c "docker logs '$P-worldserver' 2>&1 | grep -q 'The first database setup did not finish'"
  assert_eq "exit code 3" 3 "$(docker inspect -f '{{.State.ExitCode}}' "$P-worldserver")"
  teardown
}

scenario_delayed_mysql() {
  local job rc start
  setup delayed
  dc run --rm --no-deps -T db-init > "$D/db-init.log" 2>&1 &
  job=$!
  sleep 30
  dc up -d --no-deps database >/dev/null 2>&1
  start=$SECONDS
  while kill -0 "$job" 2>/dev/null; do
    if (( SECONDS - start > 1800 )); then kill "$job" 2>/dev/null; fail "db-init did not finish within 1800 s"; return; fi
    sleep 2
  done
  wait "$job"
  rc=$?
  assert_eq "db-init waited for MySQL and succeeded" 0 "$rc"
  assert_ok "db-init logged its wait" grep -q "waiting for MySQL" "$D/db-init.log"
  teardown
}

scenario_missing_bot_migration() {
  local m start
  setup nomig
  docker run --rm --entrypoint tar "$image" -C /src/TrinityCore/sql -cf - playerbot_v2 | tar -xf - -C "$D"
  m=$(docker run --rm --entrypoint cat "$image" /opt/trinitycore/bot-required.txt | sed -n 's/^# migration \([0-9]*\).*/\1/p')
  assert_ok "the image names its required bot migration" test -n "$m"
  rm -f "$D/playerbot_v2/$(printf '%04d' "$m")"_*.sql
  printf 'services:\n  worldserver:\n    volumes:\n      - %s/playerbot_v2:/src/TrinityCore/sql/playerbot_v2:ro\n' "$D" \
    > "$D/docker-compose.override.yml"
  dc up -d db-init >/dev/null 2>&1 || { fail "starting database and db-init"; return; }
  wait_for 3600 db_init_exited || { fail "db-init did not exit within 3600 s"; return; }
  # start each server on its own: naming both in one --no-deps command keeps bnetserver's dependency on a healthy
  # worldserver, which this fixture prevents; bnetserver's own gate must keep login closed
  dc up -d --no-deps worldserver >/dev/null 2>&1 || { fail "starting worldserver"; return; }
  dc up -d --no-deps bnetserver >/dev/null 2>&1 || { fail "starting bnetserver"; return; }
  start=$SECONDS
  until grep -q "World initialized" "$D/logs/Server.log" 2>/dev/null; do
    if (( SECONDS - start > 3600 )); then fail "worldserver did not finish loading within an hour"; break; fi
    sleep 15
  done
  sleep 180
  assert_ok "the module reports the missing migration" grep -q "Bot migration $m is not applied" "$D/logs/Server.log"
  assert_fails "worldserver is not healthy" test "$(health_of worldserver)" = healthy
  assert_ok "bnetserver waits at its login gate" bash -c "docker logs '$P-bnetserver' 2>&1 | grep -q 'login gate closed'"
  assert_fails "login stays closed" login_open
  teardown
}

scenario_daemon_restart() {
  local rc
  if [ "$(id -u)" != 0 ] && ! sudo -n true 2>/dev/null; then
    fail "daemon-restart needs root or passwordless sudo"
    return
  fi
  setup restart
  up_async
  assert_ok "first install: docker compose up succeeded" up_wait
  assert_ok "bnetserver healthy" wait_healthy bnetserver 300
  printf 'services:\n  worldserver:\n    environment:\n      FOREVER_TEST_START_DELAY: "120"\n' > "$D/docker-compose.override.yml"
  dc up -d >/dev/null 2>&1
  assert_ok "healthy again with the start delay" wait_healthy worldserver 1800
  if [ "$(id -u)" = 0 ]; then systemctl restart docker; else sudo -n systemctl restart docker; fi
  rc=$?
  assert_eq "the Docker daemon restarted" 0 "$rc"
  wait_for 300 docker info >/dev/null 2>&1 || { fail "the Docker daemon was not back within 300 s"; return; }
  assert_ok "after a daemon restart, login stays closed until worldserver is healthy" login_closed_until_healthy 1800
  assert_ok "login opens afterwards" wait_healthy bnetserver 600
  assert_ok "login open (TLS handshake on 1119)" login_open
  teardown
}

case "$scenario" in
  fresh) scenario_fresh ;;
  dump-failure) scenario_dump_failure ;;
  interrupted-import) scenario_interrupted_import ;;
  delayed-mysql) scenario_delayed_mysql ;;
  missing-bot-migration) scenario_missing_bot_migration ;;
  daemon-restart) scenario_daemon_restart ;;
  *) echo "unknown scenario: $scenario" >&2; exit 1 ;;
esac
finish
