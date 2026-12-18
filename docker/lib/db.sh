#!/bin/bash
# Database access, db-init, deployment state, the start decision, dumps, the bot seed and the health commit
# (design §7.1-§7.4, §10.2). Sourced after common.sh.
# shellcheck disable=SC2034  # START_PATH and TABLES are read by start.sh and the tests

declare -A STATE=()
declare -A TABLES=()
START_PATH=""

mysql_app() { MYSQL_PWD="$DB_PASSWORD" mysql --protocol=TCP -h"$DB_HOST" -P"$DB_PORT" -u"$DB_USER" "$@"; }
mysql_root() { MYSQL_PWD="$MYSQL_ROOT_PASSWORD" mysql --protocol=TCP -h"$DB_HOST" -P"$DB_PORT" -uroot "$@"; }
q_app() { mysql_app -N -B -e "$1"; }
q_root() { mysql_root -N -B -e "$1"; }

db_init() {
  local binlog="" trust="" s sql
  [ -n "${MYSQL_ROOT_PASSWORD:-}" ] || die 1 "MYSQL_ROOT_PASSWORD is not set (db-init only)"
  require_safe_password
  log "waiting for MySQL at $DB_HOST:$DB_PORT over TCP (up to 5 minutes)"
  wait_for 300 q_root "SELECT 1" || die 1 "MySQL at $DB_HOST:$DB_PORT did not accept a root login over TCP within 5 minutes"
  read -r binlog trust < <(q_root "SELECT @@log_bin, @@log_bin_trust_function_creators")
  [ -n "$binlog" ] || die 1 "cannot read @@log_bin"
  if [ "$binlog" != 0 ] && [ "$trust" != 1 ]; then
    die 1 "binary logging is on: start MySQL with --skip-log-bin (as docker-compose.yml does), or the bot triggers cannot be created (error 1419)"
  fi
  sql="CREATE DATABASE IF NOT EXISTS auth DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
    CREATE DATABASE IF NOT EXISTS characters DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
    CREATE DATABASE IF NOT EXISTS world DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
    CREATE DATABASE IF NOT EXISTS hotfixes DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
    CREATE DATABASE IF NOT EXISTS playerbot DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci;
    CREATE DATABASE IF NOT EXISTS forever_deploy DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
    CREATE TABLE IF NOT EXISTS forever_deploy.state (k VARCHAR(64) NOT NULL PRIMARY KEY, v VARCHAR(255) NOT NULL) ENGINE=InnoDB;
    CREATE USER IF NOT EXISTS '$DB_USER'@'%' IDENTIFIED BY '$DB_PASSWORD';
    ALTER USER '$DB_USER'@'%' IDENTIFIED BY '$DB_PASSWORD';"
  for s in auth characters world hotfixes playerbot forever_deploy; do
    sql+=" GRANT ALL PRIVILEGES ON \`$s\`.* TO '$DB_USER'@'%';"
  done
  q_root "$sql" || die 1 "database setup failed"
  log "databases, state table and user '$DB_USER' are ready"
}

# state_load: every state key into STATE (an absent key means "not set")
state_load() {
  local out k v
  out=$(q_app "SELECT k, v FROM forever_deploy.state") || die 1 "cannot read forever_deploy.state (did db-init run?)"
  STATE=()
  while IFS=$'\t' read -r k v; do [ -n "$k" ] && STATE[$k]=$v; done <<<"$out"
}
has() { [ -n "${STATE[$1]+x}" ]; }
state_dump() { local k; for k in "${!STATE[@]}"; do printf '%s=%s ' "$k" "${STATE[$k]}"; done; echo; }
safe_value() { [[ "$1" =~ ^[A-Za-z0-9._,:+-]*$ ]] || die 1 "refusing an unsafe state value: '$1'"; }
# state_set <key> <value>
state_set() {
  safe_value "$2"
  q_app "INSERT INTO forever_deploy.state (k, v) VALUES ('$1', '$2') ON DUPLICATE KEY UPDATE v = VALUES(v)" \
    || die 1 "cannot write state key $1"
  STATE[$1]=$2
}

# count_tables: number of tables per game schema into TABLES
count_tables() {
  local out s n
  out=$(q_app "SELECT TABLE_SCHEMA, COUNT(*) FROM information_schema.TABLES
               WHERE TABLE_SCHEMA IN ('auth', 'characters', 'world', 'hotfixes', 'playerbot') GROUP BY TABLE_SCHEMA") \
    || die 1 "cannot query information_schema"
  TABLES=([auth]=0 [characters]=0 [world]=0 [hotfixes]=0 [playerbot]=0)
  while IFS=$'\t' read -r s n; do [ -n "$s" ] && TABLES[$s]=$n; done <<<"$out"
}

incomplete_install_text() {
  echo "The first database setup did not finish. If this server has never been played on, remove the database volume and start again: docker compose down; docker volume rm forever_forever-database; docker compose up -d. If it has been played on, restore a backup (README, Backups and rollback). Nothing was cleared."
}

# decide_start: sets START_PATH (design §7.2 step 3) or exits 3
decide_start() {
  local any=0 s
  state_load
  count_tables
  for s in $GAME_SCHEMAS; do [ "${TABLES[$s]}" != 0 ] && any=1; done
  if ! has install_complete; then
    [ "$any" = 1 ] && die 3 "$(incomplete_install_text)"
    START_PATH=fresh
    return
  fi
  if ! has playerbot_seeded && [ "${TABLES[playerbot]}" != 0 ]; then
    die 3 "The bot database has data but no seed record: restore a backup (README, Backups and rollback) or, on a disposable install, recreate the database volume. Nothing was reseeded."
  fi
  if has pending_version; then
    if [ "${STATE[pending_version]}" != "$FOREVER_VERSION" ]; then
      die 3 "An upgrade to ${STATE[pending_version]} is in progress (archive ${STATE[pending_archive]:-none}). Deploy ${STATE[pending_version]} again to finish it, or roll back with that archive (README, Backups and rollback). Nothing was changed."
    fi
    START_PATH=retry
    return
  fi
  has deployed_version || die 3 "inconsistent deployment state: $(state_dump)"
  if [ "${STATE[deployed_version]}" = "$FOREVER_VERSION" ]; then START_PATH=same; return; fi
  # An older upstream ref must never run its updater against a newer schema: a rollback restores the update's
  # pre-update archive first, and then takes the same-version path. The same ref with another packaging sha is an
  # upgrade. The ref is the part before the first "-" (<ref>-<sha7>, or <ref>-<sha7>-dev for a test build).
  local mine=${FOREVER_VERSION%%-*} deployed=${STATE[deployed_version]%%-*}
  if [ "$mine" != "$deployed" ] && [ "$(printf '%s\n' "$mine" "$deployed" | sort -V | head -n 1)" = "$mine" ]; then
    die 3 "this image ($FOREVER_VERSION) is older than the deployed version (${STATE[deployed_version]}); roll back with its pre-update archive (README, Roll back an update) instead. Nothing was changed."
  fi
  START_PATH=upgrade
}

# archive_schemas <archive>: the sorted schema names of an archive's CREATE DATABASE statements
# shellcheck disable=SC2016  # the backticks are literal characters of the SQL, not command substitution
archive_schemas() { zcat -- "$1" | sed -n -E 's/^CREATE DATABASE [^`]*`([^`]+)`.*/\1/p' | LC_ALL=C sort; }

# dump_schemas <archive> <schema>...: 0 only if <archive> is complete; never leaves a partial file (design §10.2)
dump_schemas() {
  local archive=$1 partial=$1.partial
  shift
  mkdir -p "$(dirname "$archive")" || return 1
  if ! MYSQL_PWD="$DB_PASSWORD" mysqldump --protocol=TCP -h"$DB_HOST" -P"$DB_PORT" -u"$DB_USER" \
         --single-transaction --no-tablespaces --hex-blob --routines --triggers --databases "$@" | gzip > "$partial"; then
    rm -f "$partial"; return 1
  fi
  gzip -t "$partial" 2>/dev/null || { rm -f "$partial"; return 1; }
  [ "$(zcat -- "$partial" | tail -n 1 | cut -c1-17)" = "-- Dump completed" ] || { rm -f "$partial"; return 1; }
  [ "$(archive_schemas "$partial")" = "$(printf '%s\n' "$@" | LC_ALL=C sort)" ] || { rm -f "$partial"; return 1; }
  mv -f -- "$partial" "$archive" || { rm -f "$partial"; return 1; }
}

# prune_pre_update <protected-name>: keep the newest PRE_UPDATE_KEEP archives, never the protected one
prune_pre_update() {
  local protect=$1 n=0 f
  while IFS= read -r f; do
    n=$((n + 1))
    [ "$(basename "$f")" = "$protect" ] && continue
    [ "$n" -gt "$PRE_UPDATE_KEEP" ] && rm -f -- "$f"
  done < <(ls -1t "$BACKUP_DIR"/pre-update/pre-update-*.sql.gz 2>/dev/null)
}

# pre_update_dump: archive the six schemas, then record the pending upgrade (design §7.2 step 3)
pre_update_dump() {
  local old=${STATE[deployed_version]} archive name
  archive="$BACKUP_DIR/pre-update/pre-update-${old}-to-${FOREVER_VERSION}-$(date +%Y%m%d-%H%M%S).sql.gz"
  log "pre-update dump of $PRE_UPDATE_SCHEMAS to $archive"
  # shellcheck disable=SC2086
  if dump_schemas "$archive" $PRE_UPDATE_SCHEMAS; then
    name=$(basename "$archive")
  elif [ "$FOREVER_SKIP_BACKUP" = 1 ]; then
    log "WARNING: the pre-update dump failed; continuing without one because FOREVER_SKIP_BACKUP=1"
    name=none
  else
    die 1 "the pre-update dump failed; nothing was changed. Fix the cause (disk space, permissions of the backups folder) and start again."
  fi
  q_app "START TRANSACTION;
    INSERT INTO forever_deploy.state (k, v) VALUES ('pending_version', '$FOREVER_VERSION') ON DUPLICATE KEY UPDATE v = VALUES(v);
    INSERT INTO forever_deploy.state (k, v) VALUES ('pending_archive', '$name') ON DUPLICATE KEY UPDATE v = VALUES(v);
    COMMIT;" || die 1 "could not record the pending upgrade"
  STATE[pending_version]=$FOREVER_VERSION
  STATE[pending_archive]=$name
  prune_pre_update "$name"
}

# seed_playerbot: the bots' shared database, once (design §7.2 step 5)
seed_playerbot() {
  local dir=$TC_SQL/playerbot_shared
  has playerbot_seeded && return 0
  count_tables
  [ "${TABLES[playerbot]}" = 0 ] || die 3 "The bot database has data but no seed record: restore a backup or recreate a disposable volume. Nothing was reseeded."
  log "seeding the bots' shared database"
  mysql_app playerbot < "$dir/playerbot_shared_schema.sql" || die 1 "importing playerbot_shared_schema.sql failed"
  mysql_app playerbot < "$dir/playerbot_shared_data.sql" || die 1 "importing playerbot_shared_data.sql failed"
  state_set playerbot_seeded 1
}

# commit_fresh_install: the first install's database work is done (design §7.2 step 7)
commit_fresh_install() {
  q_app "START TRANSACTION;
    INSERT INTO forever_deploy.state (k, v) VALUES ('install_complete', '1') ON DUPLICATE KEY UPDATE v = VALUES(v);
    INSERT INTO forever_deploy.state (k, v) VALUES ('pending_version', '$FOREVER_VERSION') ON DUPLICATE KEY UPDATE v = VALUES(v);
    COMMIT;" || die 1 "could not record the finished first install"
}

# commit_pending: the health commit (design §7.4 step 4); 0 when nothing is pending or the commit succeeded
commit_pending() {
  local pv
  pv=$(q_app "SELECT v FROM forever_deploy.state WHERE k = 'pending_version'") || return 1
  [ -z "$pv" ] && return 0
  [ "$pv" = "$FOREVER_VERSION" ] || return 1
  q_app "START TRANSACTION;
    INSERT INTO forever_deploy.state (k, v) VALUES ('deployed_version', '$FOREVER_VERSION') ON DUPLICATE KEY UPDATE v = VALUES(v);
    DELETE FROM forever_deploy.state WHERE k IN ('pending_version', 'pending_archive');
    COMMIT;"
}

# bot_columns_present: every column of the bot module's required migration exists (design §7.4)
bot_columns_present() {
  local col n
  while IFS= read -r col; do
    case "$col" in ''|'#'*) continue ;; esac
    n=$(q_app "SELECT COUNT(*) FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = 'characters'
               AND TABLE_NAME = 'playerbot_v2_character' AND COLUMN_NAME = '$col'") || return 1
    [ "$n" = 1 ] || return 1
  done < "$TC_ROOT/bot-required.txt"
}

# archive_state_value <archive> <key>: a forever_deploy.state value saved in an archive
archive_state_value() {
  zcat -- "$1" | grep -o "('$2','[^']*')" | sed -n -E "1s/^\('$2','([^']*)'\)\$/\1/p"
}

# archive_object_counts <archive>: "<routines> <triggers> <before-triggers>" defined in an archive
archive_object_counts() {
  zcat -- "$1" | awk '
    /CREATE/ && /(PROCEDURE|FUNCTION) `/ { r++ }
    /CREATE/ && /TRIGGER `/ { t++; if ($0 ~ /TRIGGER `[^`]+` BEFORE /) b++ }
    END { print r + 0, t + 0, b + 0 }'
}

# db_object_counts <schema>...: the same counts in the database
db_object_counts() {
  local list
  list=$(printf "'%s'," "$@")
  list=${list%,}
  q_app "SELECT (SELECT COUNT(*) FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA IN ($list)),
                (SELECT COUNT(*) FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA IN ($list)),
                (SELECT COUNT(*) FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA IN ($list) AND ACTION_TIMING = 'BEFORE')" \
    | tr '\t' ' '
}

# restore_archive <archive>: design §10.3. Every check runs before the first DROP.
restore_archive() {
  local file=$1 kind expected av s want got
  [ "${CONFIRM_RESTORE:-}" = yes ] || die 1 "restore replaces databases: run it with CONFIRM_RESTORE=yes"
  [ -f "$file" ] || die 1 "no such archive: $file"
  case "$(basename "$file")" in
    pre-update-*) kind=pre-update; expected=$PRE_UPDATE_SCHEMAS ;;
    daily-*) kind=daily; expected=$DAILY_SCHEMAS ;;
    *) die 1 "the archive name must start with pre-update- or daily-" ;;
  esac
  log "checking $file"
  gzip -t -- "$file" 2>/dev/null || die 1 "the archive is corrupt (gzip -t failed); nothing was changed"
  [ "$(zcat -- "$file" | tail -n 1 | cut -c1-17)" = "-- Dump completed" ] \
    || die 1 "the archive is incomplete (no '-- Dump completed' line); nothing was changed"
  # shellcheck disable=SC2086
  [ "$(archive_schemas "$file")" = "$(printf '%s\n' $expected | LC_ALL=C sort)" ] \
    || die 1 "the archive does not hold exactly the $kind schemas ($expected); nothing was changed"
  if [ "$kind" = daily ]; then
    av=$(archive_state_value "$file" deployed_version)
    state_load
    [ -n "$av" ] || die 1 "the daily archive records no deployed_version; nothing was changed"
    if has pending_version; then
      die 1 "an upgrade to ${STATE[pending_version]} is pending: finish it, or roll back with its pre-update archive first; nothing was changed"
    fi
    [ "$av" = "${STATE[deployed_version]:-}" ] \
      || die 1 "the daily archive is from $av but the database is at ${STATE[deployed_version]:-unknown}: use a pre-update archive to change versions; nothing was changed"
  fi
  [ "$(q_app "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER = '$DB_USER' AND ID <> CONNECTION_ID()")" = 0 ] \
    || die 1 "other connections are open: stop worldserver, bnetserver and backup first; nothing was changed"
  log "restoring the $kind archive $(basename "$file")"
  # From here on the install counts as incomplete until the import brings back the archive's own state (forever_deploy
  # is the last schema of every archive), so a restore that stops part way ends in exit 3 on the next start instead
  # of a server on half-dropped databases.
  q_app "DELETE FROM forever_deploy.state WHERE k = 'install_complete'" \
    || die 1 "cannot mark the install incomplete before the restore; nothing was dropped"
  for s in $expected; do q_app "DROP DATABASE IF EXISTS \`$s\`" || die 1 "dropping $s failed: restore again before starting"; done
  zcat -- "$file" | mysql_app || die 1 "the import failed: the databases are incomplete, restore again before starting"
  want=$(archive_object_counts "$file")
  # shellcheck disable=SC2086
  got=$(db_object_counts $expected)
  [ "$want" = "$got" ] \
    || die 1 "restored but unverified: the routines/triggers ($got) differ from the archive ($want); do not start the server; restore again"
  state_load
  log "restored. Set these two lines in .env, then Update Stack:"
  printf 'FOREVER_TAG=%s\nCLIENT_BUILD=%s\n' "${STATE[deployed_version]:-}" "${STATE[client_build]:-}"
}
