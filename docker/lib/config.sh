#!/bin/bash
# Config generation (design §7.3). Sourced after common.sh.

WS_ETC="$RUN_DIR/etc"
WS_CONF="$WS_ETC/worldserver.conf"
WS_CONFD="$WS_ETC/worldserver.conf.d"
BN_CONF="$WS_ETC/bnetserver.conf"
BN_CONFD="$WS_ETC/bnetserver.conf.d"
# shellcheck disable=SC2034  # used by entrypoint.sh and start.sh
WS_ARGS=(-c "$WS_CONF" --config-dir "$WS_CONFD")
# shellcheck disable=SC2034  # used by entrypoint.sh
BN_ARGS=(-c "$BN_CONF" --config-dir "$BN_CONFD")
OVERRIDE_SQL_NAME=2099_12_31_99_auth_client_build_override.sql

# Keys only the image sets: every key of zzzz-docker.conf, plus Logger.server.loading. Exact names, then prefixes.
WS_MANAGED_KEYS="LoginDatabaseInfo WorldDatabaseInfo CharacterDatabaseInfo HotfixDatabaseInfo RealmID Expansion BindIP
  WorldServerPort DataDir LogsDir SourceDirectory MySQLExecutable Network.SkipBuildAuthKeyCheck
  Network.EnterEncryptedModeRegionGroup Realm.CfgContentSetID Realm.SuperDistrictID DBC.Locale mmap.enablePathFinding
  Ra.Enable SOAP.Enabled Realm.AlsoAcceptBuilds Playerbot.Enable Playerbot.World.Enable Playerbot.SharedDatabase
  Appender.Server Logger.server Logger.server.loading"
WS_MANAGED_PREFIXES="Updates."
BN_MANAGED_KEYS="LoginDatabaseInfo BindIP BattlenetPort CertificatesFile PrivateKeyFile LogsDir Realm.CfgContentSetID
  Realm.SuperDistrictID Realm.AlsoAcceptBuilds"
BN_MANAGED_PREFIXES="LoginREST."

# is_managed <worldserver|bnetserver> <key>
is_managed() {
  local keys prefixes k
  if [ "$1" = worldserver ]; then keys=$WS_MANAGED_KEYS; prefixes=$WS_MANAGED_PREFIXES
  else keys=$BN_MANAGED_KEYS; prefixes=$BN_MANAGED_PREFIXES; fi
  for k in $keys; do [ "$k" = "$2" ] && return 0; done
  for k in $prefixes; do [[ "$2" == "$k"* ]] && return 0; done
  return 1
}

# env_hint <key>: the .env variable that controls a managed key, if any
env_hint() {
  case "$1" in
    WorldServerPort) echo WORLD_PORT ;;
    Playerbot.Enable) echo PLAYERBOT_ENABLE ;;
    Playerbot.World.Enable) echo PLAYERBOT_WORLD_ENABLE ;;
    mmap.enablePathFinding) echo MMAP_PATHFINDING ;;
    Realm.AlsoAcceptBuilds) echo CLIENT_BUILD ;;
    *DatabaseInfo) echo DB_PASSWORD ;;
    *) echo "" ;;
  esac
}

# conf_keys <file>: the keys assigned in a TrinityCore config file
conf_keys() {
  sed -e 's/\r$//' "$1" | awk '{ l = $0; sub(/^[ \t]+/, "", l) }
    l ~ /^#/ || l ~ /^\[/ || l !~ /=/ { next }
    { k = l; sub(/[ \t]*=.*/, "", k); print k }'
}

# dist_value <file> <key>: the first value assigned to <key>
dist_value() {
  sed -e 's/\r$//' "$1" | awk -v k="$2" '{ l = $0; sub(/^[ \t]+/, "", l) }
    l ~ /^#/ || l !~ /=/ { next }
    { n = l; sub(/[ \t]*=.*/, "", n); if (n == k) { v = l; sub(/^[^=]*=[ \t]*/, "", v); print v; exit } }'
}

# check_overrides <server>: exit 2 if overrides/<server>.conf sets an image-managed key
check_overrides() {
  local server=$1 file="$OVERRIDES_DIR/$1.conf" key hint
  [ -f "$file" ] || return 0
  while IFS= read -r key; do
    is_managed "$server" "$key" || continue
    hint=$(env_hint "$key")
    if [ -n "$hint" ]; then die 2 "overrides/$server.conf sets $key, which the image manages: set $hint in .env instead"
    else die 2 "overrides/$server.conf sets $key, which is fixed by the image: remove that line"; fi
  done < <(conf_keys "$file")
}

validate_client_build() {
  [ -z "$CLIENT_BUILD" ] || [[ "$CLIENT_BUILD" =~ ^[0-9]+(,[0-9]+)*$ ]] \
    || die 1 "CLIENT_BUILD must be a build number or a comma-separated list (e.g. 71427), got '$CLIENT_BUILD'"
}

# accepted_builds: the image's client list minus the realm's native build, plus CLIENT_BUILD, as "a,b,c"
accepted_builds() {
  {
    sed -e 's/\r$//' "$TC_ROOT/client-builds.txt" | grep -E '^[0-9]+$'
    [ -n "$CLIENT_BUILD" ] && tr ',' '\n' <<<"$CLIENT_BUILD"
  } | grep -vx "$REALM_NATIVE_BUILD" | awk '!seen[$0]++' | paste -sd, -
}

# dbc_locale_index: DBC.Locale number of the extracted client language (enUS preferred)
dbc_locale_index() {
  local names=(enUS koKR frFR deDE zhCN zhTW esES esMX ruRU none ptBR itIT) name="" d i
  for d in "$DATA_DIR"/dbc/*/; do
    if [ -d "$d" ]; then name=$(basename "$d"); break; fi
  done
  [ -d "$DATA_DIR/dbc/enUS" ] && name=enUS
  for i in "${!names[@]}"; do [ "${names[$i]}" = "$name" ] && { echo "$i"; return; }; done
  echo 0
}

dbinfo() { printf '"%s;%s;%s;%s;%s"' "$DB_HOST" "$DB_PORT" "$DB_USER" "$DB_PASSWORD" "$1"; }

# copy_dropins <installed dir> <target dir>: every installed drop-in, so module defaults still load first
copy_dropins() {
  rm -rf "$2"
  mkdir -p "$2"
  if [ -d "$1" ]; then cp -r "$1"/. "$2"/; fi
}

# write_overrides <server> <target dir>: the operator's overrides, loaded last
write_overrides() {
  if [ -f "$OVERRIDES_DIR/$1.conf" ]; then
    { echo "[$1]"; sed -e 's/\r$//' "$OVERRIDES_DIR/$1.conf"; } > "$2/zzzzz-overrides.conf"
  fi
}

# write_client_build_sql: build_info rows for CLIENT_BUILD, applied by the auth updater (design §7.3)
write_client_build_sql() {
  local f="$TC_SQL/custom/auth/$OVERRIDE_SQL_NAME" b
  if [ -z "$CLIENT_BUILD" ]; then rm -f "$f"; return 0; fi
  {
    echo "-- Generated by the wow-forever entrypoint from CLIENT_BUILD=$CLIENT_BUILD"
    for b in ${CLIENT_BUILD//,/ }; do
      echo "DELETE FROM \`build_info\` WHERE \`build\`=$b;"
      echo "INSERT INTO \`build_info\` (\`build\`,\`majorVersion\`,\`minorVersion\`,\`bugfixVersion\`,\`hotfixVersion\`) VALUES ($b,1,60,1,NULL);"
    done
  } > "$f" || die 1 "cannot write $f"
}

gen_worldserver() {
  local dist="$TC_ROOT/etc/worldserver.conf.dist" appender logger
  check_overrides worldserver
  validate_client_build
  [ -f "$dist" ] || die 1 "missing $dist"
  appender=$(dist_value "$dist" Appender.Server)
  logger=$(dist_value "$dist" Logger.server)
  if [ -z "$appender" ] || [ -z "$logger" ]; then die 1 "Appender.Server or Logger.server missing in $dist"; fi
  mkdir -p "$WS_ETC"
  cp "$dist" "$WS_CONF"
  copy_dropins "$TC_ROOT/etc/worldserver.conf.d" "$WS_CONFD"
  cat > "$WS_CONFD/zzz-forever-defaults.conf" <<EOF
[worldserver]
# Repack gameplay defaults (overrides/worldserver.conf may change them).
Classic.GuildFinder = 1
Classic.Shop.Enabled = 1
AccountInstancesPerHour = 5
PlayerSave.Stats.MinLevel = 1
Logger.sql.sql = 5,DBErrors
EOF
  cat > "$WS_CONFD/zzzz-docker.conf" <<EOF
[worldserver]
# Generated on every start from the environment; image-managed keys only (design §7.3). Use .env, not this file.
LoginDatabaseInfo = $(dbinfo auth)
WorldDatabaseInfo = $(dbinfo world)
CharacterDatabaseInfo = $(dbinfo characters)
HotfixDatabaseInfo = $(dbinfo hotfixes)
RealmID = $REALM_ID
Expansion = 0
BindIP = "0.0.0.0"
WorldServerPort = $WORLD_PORT
DataDir = "$DATA_DIR"
LogsDir = "$LOGS_DIR"
SourceDirectory = "$(dirname "$TC_SQL")"
MySQLExecutable = "/usr/bin/mysql"
Network.SkipBuildAuthKeyCheck = 1
Network.EnterEncryptedModeRegionGroup = 8
Realm.CfgContentSetID = 137
Realm.SuperDistrictID = 2
Updates.EnableDatabases = 15
Updates.AutoSetup = 1
DBC.Locale = $(dbc_locale_index)
mmap.enablePathFinding = $MMAP_PATHFINDING
Ra.Enable = 0
SOAP.Enabled = 0
Realm.AlsoAcceptBuilds = "$(accepted_builds)"
Playerbot.Enable = $PLAYERBOT_ENABLE
Playerbot.World.Enable = $PLAYERBOT_WORLD_ENABLE
Playerbot.SharedDatabase = "playerbot"
Appender.Server = $appender
Logger.server = $logger
EOF
  write_overrides worldserver "$WS_CONFD"
  write_client_build_sql
}

gen_bnetserver() {
  local dist="$TC_ROOT/etc/bnetserver.conf.dist"
  check_overrides bnetserver
  validate_client_build
  [ -f "$dist" ] || die 1 "missing $dist"
  mkdir -p "$WS_ETC"
  cp "$dist" "$BN_CONF"
  copy_dropins "$TC_ROOT/etc/bnetserver.conf.d" "$BN_CONFD"
  cat > "$BN_CONFD/zzzz-docker.conf" <<EOF
[bnetserver]
# Generated on every start from the environment; image-managed keys only (design §7.3). Use .env, not this file.
LoginDatabaseInfo = $(dbinfo auth)
BindIP = "0.0.0.0"
BattlenetPort = 1119
LoginREST.Port = 8081
LoginREST.ExternalAddress = $LOGIN_HOSTNAME
LoginREST.LocalAddress = $LOGIN_HOSTNAME
CertificatesFile = "$CERTS_DIR/forever.cert.pem"
PrivateKeyFile = "$CERTS_DIR/forever.key.pem"
LogsDir = "$LOGS_DIR"
Realm.CfgContentSetID = 137
Realm.SuperDistrictID = 2
Realm.AlsoAcceptBuilds = "$(accepted_builds)"
EOF
  write_overrides bnetserver "$BN_CONFD"
}
