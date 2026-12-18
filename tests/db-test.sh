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

section_restore() {
  local f
  rootq "DROP TABLE IF EXISTS characters.zz_marker"
  assert_ok "full dump of the six schemas" fc "$B" call dump_schemas /backups/pre-update/pre-update-round-trip.sql.gz \
    auth characters playerbot world hotfixes forever_deploy
  rootq "CREATE TABLE characters.zz_marker (v INT)"
  FC_ENV=CONFIRM_RESTORE=yes assert_ok "restore of the full archive" fc "$B" restore /backups/pre-update/pre-update-round-trip.sql.gz
  assert_eq "restore reverted the modification" 0 "$(marker)"
  assert_eq "restored routines and BEFORE triggers match the seed" "$BASE_ROUTINES $BASE_BEFORE" "$(counts)"
  assert_eq "restore prints the .env lines" "FOREVER_TAG=$B" \
    "$(FC_ENV=CONFIRM_RESTORE=yes fc "$B" restore /backups/pre-update/pre-update-round-trip.sql.gz 2>/dev/null | grep '^FOREVER_TAG=')"

  rootq "CREATE TABLE characters.zz_marker (v INT)"
  # shellcheck disable=SC2016  # runs inside the image, where the expansions happen
  inbk 'cd /backups/pre-update && head -c $(( $(stat -c %s pre-update-round-trip.sql.gz) / 2 )) pre-update-round-trip.sql.gz > pre-update-truncated.sql.gz && zcat pre-update-round-trip.sql.gz | sed "\$d" | gzip > pre-update-nofooter.sql.gz'
  assert_ok "five-schema dump" fc "$B" call dump_schemas /backups/pre-update/pre-update-five.sql.gz \
    auth characters playerbot world hotfixes
  for f in truncated nofooter five; do
    FC_ENV=CONFIRM_RESTORE=yes assert_fails "restore refuses the $f archive" fc "$B" restore "/backups/pre-update/pre-update-$f.sql.gz"
    assert_eq "nothing dropped ($f)" 1 "$(marker)"
  done
  assert_fails "restore without CONFIRM_RESTORE" fc "$B" restore /backups/pre-update/pre-update-round-trip.sql.gz
  assert_eq "nothing dropped without confirmation" 1 "$(marker)"
}

section_daily() {
  rootq "DROP TABLE IF EXISTS characters.zz_marker"
  assert_ok "daily dump at B" fc "$B" call dump_schemas "/backups/daily/daily-$B-1.sql.gz" auth characters playerbot forever_deploy
  rootq "CREATE TABLE characters.zz_marker (v INT)"
  rootq "UPDATE forever_deploy.state SET v = '$C' WHERE k = 'deployed_version'"
  FC_ENV=CONFIRM_RESTORE=yes assert_fails "daily archive from another version is refused" fc "$B" restore "/backups/daily/daily-$B-1.sql.gz"
  assert_eq "refusal left the schemas alone" 1 "$(marker)"
  assert_eq "refusal left the state alone" "$C" "$(st deployed_version)"
  rootq "UPDATE forever_deploy.state SET v = '$B' WHERE k = 'deployed_version'"
  FC_ENV=CONFIRM_RESTORE=yes assert_ok "daily archive at the same version restores" fc "$B" restore "/backups/daily/daily-$B-1.sql.gz"
  assert_eq "daily restore reverted the modification" 0 "$(marker)"
  assert_eq "daily restore keeps routines and triggers" "$BASE_ROUTINES $BASE_BEFORE" "$(counts)"
}

# Review round 4, finding 1: a failed retry must not let an older daily archive mix versions.
section_failed_retry() {
  local ab rc n
  ab=$(pre_list | grep "^pre-update-$A-to-$B-" | head -n 1)
  assert_ok "A->B archive found" test -n "$ab"
  FC_ENV=CONFIRM_RESTORE=yes assert_ok "roll back to A" fc "$A" restore "/backups/pre-update/$ab"
  assert_eq "rolled back: deployed A" "$A" "$(st deployed_version)"
  assert_eq "rolled back: nothing pending" "" "$(st pending_version)"
  rootq "REVOKE INSERT, DELETE ON auth.* FROM 'trinity'@'%'"
  FC_ENV=CLIENT_BUILD=99999 fc "$B" db-prepare >/dev/null 2>&1
  rc=$?
  rootq "GRANT INSERT, DELETE ON auth.* TO 'trinity'@'%'"
  assert_ok "retry of B with a failing migration fails" test "$rc" -ne 0
  assert_eq "failed retry: deployed still A" "$A" "$(st deployed_version)"
  assert_eq "failed retry: pending B" "$B" "$(st pending_version)"
  rootq "CREATE TABLE characters.zz_marker (v INT)"
  FC_ENV=CONFIRM_RESTORE=yes assert_fails "daily archive of B refused while B is pending" fc "$B" restore "/backups/daily/daily-$B-1.sql.gz"
  assert_eq "pending refusal left the schemas alone" 1 "$(marker)"
  n=$(pre_list | wc -l)
  FC_ENV=CLIENT_BUILD=99999 assert_ok "second retry of B succeeds" fc "$B" db-prepare
  assert_eq "second retry took no new dump" "$n" "$(pre_list | wc -l)"
  assert_exit "C while B is pending exits 3" 3 fc "$C" db-prepare
  assert_ok "health commit as B" fc "$B" call commit_pending
  assert_eq "committed: deployed B" "$B" "$(st deployed_version)"
  FC_ENV=CONFIRM_RESTORE=yes assert_ok "daily archive of B restores after the commit" fc "$B" restore "/backups/daily/daily-$B-1.sql.gz"
}

# Pre-publish review I5: an image older than the deployed version exits 3 and changes nothing; the same upstream ref
# with another packaging sha is still an upgrade.
section_downgrade() {
  local before files out rc
  before=$(st_all); files=$(pre_list)
  out=$(fc "$A" db-prepare 2>&1); rc=$?
  assert_eq "an older image (A over B) exits 3" 3 "$rc"
  assert_ok "the message names both versions" grep -qF "this image ($A) is older than the deployed version ($B)" <<<"$out"
  assert_eq "older image: state unchanged" "$before" "$(st_all)"
  assert_eq "older image: no new dump" "$files" "$(pre_list)"
  assert_exit "an older four-part ref (v0.0.1.9 over v0.0.2) exits 3" 3 fc v0.0.1.9-eeeeeee db-prepare
  assert_eq "older four-part ref: state unchanged" "$before" "$(st_all)"
  # the upgrade path's first database step, the pre-update dump, is made to fail, so the database stays as it is
  rootq "REVOKE SELECT ON auth.* FROM 'trinity'@'%'"
  out=$(fc v0.0.2-ddddddd db-prepare 2>&1); rc=$?
  rootq "GRANT SELECT ON auth.* TO 'trinity'@'%'"
  assert_ok "same ref, other sha: takes the upgrade path" grep -qF "start path: upgrade" <<<"$out"
  assert_eq "same ref, other sha: the failed dump exits 1, not 3" 1 "$rc"
  assert_eq "same ref, other sha: state unchanged after the failed dump" "$before" "$(st_all)"
  assert_eq "same ref, other sha: no archive or partial file left" "$files" "$(pre_list)"
}

# Pre-publish review M1: a restore that stops part way leaves the install marked incomplete, so the next start exits 3
# instead of running on half-dropped databases. The daily archive drops auth, characters, playerbot, forever_deploy
# in that order; playerbot's DROP is made to fail.
section_partial_restore() {
  local daily=/backups/daily/daily-$B-1.sql.gz
  rootq "REVOKE DROP ON playerbot.* FROM 'trinity'@'%'"
  FC_ENV=CONFIRM_RESTORE=yes assert_fails "a restore whose DROP fails part way fails" fc "$B" restore "$daily"
  rootq "GRANT DROP ON playerbot.* TO 'trinity'@'%'"
  assert_eq "the stopped restore dropped auth" 0 "$(rootq "SELECT COUNT(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = 'auth'")"
  assert_eq "the stopped restore left the install marked incomplete" "" "$(st install_complete)"
  assert_exit "the next start after the stopped restore exits 3" 3 fc "$B" db-prepare
  FC_ENV=CONFIRM_RESTORE=yes assert_ok "restoring again succeeds" fc "$B" restore "$daily"
  assert_eq "the restore brought install_complete back" 1 "$(st install_complete)"
  assert_eq "the restore brought deployed B back" "$B" "$(st deployed_version)"
  assert_eq "routines and BEFORE triggers after the second restore" "$BASE_ROUTINES $BASE_BEFORE" "$(counts)"
}

section_start
section_upgrade
section_restore
section_daily
section_failed_retry
section_downgrade
section_partial_restore
# -- sections added by later tasks go above this line --
finish
