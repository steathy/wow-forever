#!/bin/bash
# Paths, defaults and small helpers shared by every command (design §7). Sourced, never run.

: "${TC_ROOT:=/opt/trinitycore}"          # the installed server
: "${TC_SQL:=/src/TrinityCore/sql}"       # the sql tree; SourceDirectory is its parent
: "${RUN_DIR:=/run/forever}"              # generated configs
: "${READY_DIR:=/shared/ready}"           # readiness tokens (§7.4)
: "${BACKUP_DIR:=/backups}"
: "${CERTS_DIR:=/certs}"
: "${OVERRIDES_DIR:=/overrides}"
: "${LOGS_DIR:=$TC_ROOT/logs}"
: "${DATA_DIR:=$TC_ROOT/data}"
: "${DB_HOST:=database}"
: "${DB_PORT:=3306}"
: "${DB_USER:=trinity}"
: "${WORLD_HOST:=worldserver}"
: "${WORLD_PORT:=8095}"
: "${REALM_ID:=70}"
: "${REALM_NAME:=Forever}"
: "${SERVER_ADDRESS:=}"
: "${PLAYERBOT_ENABLE:=1}"
: "${PLAYERBOT_WORLD_ENABLE:=0}"
: "${MMAP_PATHFINDING:=1}"
: "${CLIENT_BUILD:=}"
: "${PRE_UPDATE_KEEP:=5}"
: "${BACKUP_TIME:=04:30}"
: "${BACKUP_KEEP_DAYS:=7}"
: "${FOREVER_SKIP_BACKUP:=0}"
: "${FOREVER_VERSION:=dev}"

# shellcheck disable=SC2034  # used by the other libraries
GAME_SCHEMAS="auth characters world hotfixes playerbot"
# shellcheck disable=SC2034
PRE_UPDATE_SCHEMAS="auth characters playerbot world hotfixes forever_deploy"
# shellcheck disable=SC2034
DAILY_SCHEMAS="auth characters playerbot forever_deploy"
# shellcheck disable=SC2034
LOGIN_HOSTNAME=trinity.actual.battle.net
# The build realm 70 is created with (auth SQL); tests/db-test.sh checks it against the database.
# shellcheck disable=SC2034
REALM_NATIVE_BUILD=70707

log() { printf '[forever] %s\n' "$*" >&2; }
die() { local code=$1; shift; printf '[forever] ERROR: %s\n' "$*" >&2; exit "$code"; }

# tcp_open <host> <port>: 0 if a TCP connection succeeds within 3 seconds
# shellcheck disable=SC2016  # $1 and $2 expand in the inner bash, which receives them as arguments
tcp_open() { timeout 3 bash -c 'exec 3<>"/dev/tcp/$1/$2"' _ "$1" "$2" 2>/dev/null; }

# wait_for <seconds> <command...>: retry every 2 seconds until the command succeeds; 1 on timeout
wait_for() {
  local limit=$1 start=$SECONDS
  shift
  until "$@" >/dev/null 2>&1; do
    (( SECONDS - start >= limit )) && return 1
    sleep 2
  done
}

# The DatabaseInfo strings are "host;port;user;password;db", so the password stays simple.
require_safe_password() {
  [ -n "${DB_PASSWORD:-}" ] || die 1 "DB_PASSWORD is not set (see .env)"
  [[ "$DB_PASSWORD" =~ ^[A-Za-z0-9._~+-]+$ ]] \
    || die 1 "DB_PASSWORD may contain only letters, digits and . _ ~ + - (generate one with: openssl rand -hex 24)"
}
