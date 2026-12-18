#!/bin/bash
# Database test (design §13 DB test) on a disposable MySQL started with the stack's server flags.
# Usage: tests/db-test.sh <image>     (takes several minutes: the first import loads the Forever world)
# shellcheck disable=SC2317  # helpers run through trap and the assert_* wrappers
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=tests/lib.sh
. "$here/lib.sh"
image=${1:?usage: db-test.sh <image>}
id=fcdb$$; net=$id-net; db=$id-db; root_pw=root$$x; app_pw=app$$x
A=v0.0.1-aaaaaaa; B=v0.0.2-bbbbbbb; C=v0.0.3-ccccccc
bk=$(mktemp -d); chmod 0777 "$bk"
# inbk <script>: run a shell script inside the image (as 99:100) with the backups folder mounted
inbk() { docker run --rm -v "$bk:/backups" --entrypoint bash "$image" -c "$1"; }
cleanup() {
  docker run --rm -v "$bk:/backups" --user 0 --entrypoint bash "$image" -c 'rm -rf /backups/*' >/dev/null 2>&1
  rmdir "$bk" 2>/dev/null
  docker rm -fv "$db" >/dev/null 2>&1
  docker network rm "$net" >/dev/null 2>&1
}
trap cleanup EXIT
docker network create "$net" >/dev/null
docker run -d --name "$db" --network "$net" -e MYSQL_ROOT_PASSWORD="$root_pw" mysql:8.4 \
  --max-allowed-packet=1G --skip-log-bin --innodb-buffer-pool-size=1G \
  --character-set-server=utf8mb4 --collation-server=utf8mb4_unicode_ci >/dev/null
rootq() { docker exec -e MYSQL_PWD="$root_pw" "$db" mysql --protocol=TCP -h127.0.0.1 -uroot -N -B -e "$1"; }
# fc <version> <command...>: the image against the test database; FC_ENV adds "VAR=value" pairs (space separated)
fc() {
  local v=$1 e envs=()
  shift
  for e in ${FC_ENV:-}; do envs+=(-e "$e"); done
  docker run --rm --network "$net" -e DB_HOST="$db" -e DB_PASSWORD="$app_pw" -e MYSQL_ROOT_PASSWORD="$root_pw" \
    -e SERVER_ADDRESS=198.51.100.10 -e FOREVER_VERSION="$v" "${envs[@]}" -v "$bk:/backups" "$image" "$@"
}
st() { rootq "SELECT v FROM forever_deploy.state WHERE k = '$1'"; }
st_all() { rootq "SELECT CONCAT(k, '=', v) FROM forever_deploy.state ORDER BY k" | paste -sd' ' -; }
marker() { rootq "SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA = 'characters' AND TABLE_NAME = 'zz_marker'"; }
counts() {
  rootq "SELECT (SELECT COUNT(*) FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = 'playerbot'),
                (SELECT COUNT(*) FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = 'playerbot' AND ACTION_TIMING = 'BEFORE')" | tr '\t' ' '
}
pre_list() { inbk 'ls -1 /backups/pre-update 2>/dev/null'; }

for _ in $(seq 1 120); do rootq "SELECT 1" >/dev/null 2>&1 && break; sleep 2; done
assert_eq "binary logging is off" 0 "$(rootq 'SELECT @@log_bin')"

section_start() {
  assert_ok "db-init on a fresh volume" fc "$A" db-init
  assert_eq "state table exists and is empty" 0 "$(rootq 'SELECT COUNT(*) FROM forever_deploy.state')"
  assert_ok "db-prepare as A (fresh install, imports the world)" fc "$A" db-prepare
  assert_ok "db-update-only exits 0" fc "$A" db-update-only
  assert_eq "realm 70 has contentSetId" 1 "$(rootq "SELECT COUNT(*) FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = 'auth' AND TABLE_NAME = 'realmlist' AND COLUMN_NAME = 'contentSetId'")"
  assert_eq "realm 70 native build = REALM_NATIVE_BUILD" 70707 "$(rootq 'SELECT gamebuild FROM auth.realmlist WHERE id = 70')"
  assert_eq "realm 70 address" 198.51.100.10 "$(rootq 'SELECT address FROM auth.realmlist WHERE id = 70')"
  assert_eq "realm 70 port" 8095 "$(rootq 'SELECT port FROM auth.realmlist WHERE id = 70')"
  assert_eq "only realm 70 is listed" 70 "$(rootq 'SELECT GROUP_CONCAT(id) FROM auth.realmlist')"
  local b missing=0
  for b in $(docker run --rm --entrypoint cat "$image" /opt/trinitycore/client-builds.txt | grep -E '^[0-9]+$'); do
    [ "$(rootq "SELECT COUNT(*) FROM auth.build_info WHERE build = $b")" = 1 ] || missing=$((missing + 1))
  done
  assert_eq "every image build has a build_info row" 0 "$missing"
  read -r BASE_ROUTINES BASE_BEFORE <<<"$(counts)"
  echo "baseline: $BASE_ROUTINES routines, $BASE_BEFORE BEFORE triggers in playerbot"
  assert_ok "bot seed created routines" test "$BASE_ROUTINES" -gt 0
  assert_ok "bot seed created BEFORE triggers" test "$BASE_BEFORE" -gt 0
  assert_eq "fresh: install_complete" 1 "$(st install_complete)"
  assert_eq "fresh: pending is A" "$A" "$(st pending_version)"
  assert_eq "fresh: bot seed recorded" 1 "$(st playerbot_seeded)"
  assert_eq "fresh: client_build recorded (empty)" "client_build=" "$(rootq "SELECT CONCAT(k, '=', v) FROM forever_deploy.state WHERE k = 'client_build'")"
  assert_eq "fresh: no pre-update archive" "" "$(pre_list)"
  assert_ok "health commit as A" fc "$A" call commit_pending
  assert_eq "deployed is A" "$A" "$(st deployed_version)"
  assert_eq "no pending after the commit" "" "$(st pending_version)"
  local before
  before=$(st_all)
  assert_ok "second db-init" fc "$A" db-init
  assert_eq "second db-init keeps every state row" "$before" "$(st_all)"
  rootq "INSERT INTO auth.realmlist (id, name, address, port, gamebuild) VALUES (91, 'zz-test-realm', '127.0.0.1', 8099, 70707);
         INSERT INTO auth.realmcharacters (realmid, acctid, numchars) VALUES (91, 1, 4)"
  assert_ok "same-version start with an unrelated realm present" fc "$A" db-prepare
  assert_eq "same version: no pre-update archive" "" "$(pre_list)"
  assert_eq "the unrelated realm survives" 1 "$(rootq 'SELECT COUNT(*) FROM auth.realmlist WHERE id = 91')"
  assert_eq "its character count survives" 4 "$(rootq 'SELECT numchars FROM auth.realmcharacters WHERE realmid = 91')"
  rootq "DELETE FROM auth.realmcharacters WHERE realmid = 91; DELETE FROM auth.realmlist WHERE id = 91"
}

section_upgrade() {
  assert_ok "upgrade A -> B" fc "$B" db-prepare
  assert_eq "pending is B" "$B" "$(st pending_version)"
  assert_eq "deployed stays A until the health commit" "$A" "$(st deployed_version)"
  local arch n rc files before
  arch=$(st pending_archive)
  assert_ok "pending archive exists" inbk "test -s /backups/pre-update/$arch"
  assert_eq "pending archive holds the six schemas" "auth characters forever_deploy hotfixes playerbot world" \
    "$(fc "$B" call archive_schemas "/backups/pre-update/$arch" | paste -sd' ' -)"
  n=$(pre_list | wc -l)
  assert_ok "retry of B" fc "$B" db-prepare
  assert_eq "retry takes no new dump" "$n" "$(pre_list | wc -l)"
  assert_exit "start of C while B is pending exits 3" 3 fc "$C" db-prepare
  assert_ok "health commit as B" fc "$B" call commit_pending
  assert_eq "deployed is B" "$B" "$(st deployed_version)"

  # late dump failure: the sixth schema is unreadable
  rootq "CREATE TABLE characters.zz_marker (v INT)"
  files=$(pre_list); before=$(st_all)
  rootq "REVOKE ALL PRIVILEGES ON forever_deploy.* FROM 'trinity'@'%'"
  fc "$B" call dump_schemas /backups/pre-update/pre-update-late-failure.sql.gz \
    auth characters playerbot world hotfixes forever_deploy >/dev/null 2>&1
  rc=$?
  rootq "GRANT ALL PRIVILEGES ON forever_deploy.* TO 'trinity'@'%'"
  assert_ok "late dump failure returns non-zero" test "$rc" -ne 0
  assert_eq "no archive or partial file left" "$files" "$(pre_list)"
  assert_eq "state unchanged" "$before" "$(st_all)"
  assert_eq "schemas unchanged" 1 "$(marker)"

  # states that need a human
  rootq "DELETE FROM forever_deploy.state WHERE k = 'install_complete'"
  assert_exit "install_complete missing with tables present exits 3" 3 fc "$B" db-prepare
  rootq "INSERT INTO forever_deploy.state VALUES ('install_complete', '1')"
  rootq "DELETE FROM forever_deploy.state WHERE k = 'playerbot_seeded'"
  assert_exit "seed record missing with a populated playerbot exits 3" 3 fc "$B" db-prepare
  rootq "INSERT INTO forever_deploy.state VALUES ('playerbot_seeded', '1')"
}

section_start
section_upgrade
# -- sections added by later tasks go above this line --
finish
