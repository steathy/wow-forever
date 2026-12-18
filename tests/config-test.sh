#!/bin/bash
# Config generation test (design §13 Config test).
# Usage: tests/config-test.sh --upstream <tag>   (upstream .dist files and drop-ins, entrypoint run on this host)
#        tests/config-test.sh --image <image>    (the built image)
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); repo=$(dirname "$here")
# shellcheck source=tests/lib.sh
. "$here/lib.sh"
mode=${1:?usage: config-test.sh --upstream <tag> | --image <image>}
target=${2:?missing tag or image}
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
mkdir -p "$work/ov" "$work/sql/custom/auth"

if [ "$mode" = --upstream ]; then
  ref=$target
  raw() { gh api "repos/Karrz1/ForeverCore/contents/$1?ref=$ref" -H "Accept: application/vnd.github.raw"; }
  mkdir -p "$work/tc/etc/worldserver.conf.d" "$work/data/dbc/enUS"
  raw src/server/worldserver/worldserver.conf.dist > "$work/tc/etc/worldserver.conf.dist"
  raw src/server/bnetserver/bnetserver.conf.dist > "$work/tc/etc/bnetserver.conf.dist"
  for f in $(gh api "repos/Karrz1/ForeverCore/contents/src/modules/PlayerbotV2/conf?ref=$ref" \
               --jq '.[].name | select(endswith(".conf"))'); do
    raw "src/modules/PlayerbotV2/conf/$f" > "$work/tc/etc/worldserver.conf.d/$f"
  done
  gh release download "$ref" -R Karrz1/Karrz-playerbots-wow-forever -p client-builds.txt \
    -O "$work/tc/client-builds.txt" --clobber
  builds_file=$work/tc/client-builds.txt
else
  image=$target
  docker run --rm --entrypoint cat "$image" /opt/trinitycore/client-builds.txt > "$work/client-builds.txt"
  builds_file=$work/client-builds.txt
  ref=$(docker run --rm --entrypoint bash "$image" -c 'echo "$FOREVER_REF"')
fi

# gen <out-dir> [VAR=value...]: run print-config with test values, print its output, return its exit code
gen() {
  local out=$1; shift
  mkdir -p "$out"
  if [ "$mode" = --upstream ]; then
    env -i PATH="$PATH" TC_ROOT="$work/tc" TC_SQL="$work/sql" DATA_DIR="$work/data" RUN_DIR="$out" \
      OVERRIDES_DIR="$work/ov" DB_PASSWORD=testpass SERVER_ADDRESS=198.51.100.10 "$@" \
      bash "$repo/docker/entrypoint.sh" print-config
  else
    local args=() kv
    for kv in "$@"; do args+=(-e "$kv"); done
    docker run --rm --user "$(id -u):$(id -g)" -v "$out:/run/forever" -v "$work/ov:/overrides:ro" \
      -v "$work/sql/custom/auth:/src/TrinityCore/sql/custom/auth" \
      -e DB_PASSWORD=testpass -e SERVER_ADDRESS=198.51.100.10 "${args[@]}" "$image" print-config
  fi
}
ws() { conf_effective "$1/etc/worldserver.conf" "$1/etc/worldserver.conf.d" "$2"; }
bn() { conf_effective "$1/etc/bnetserver.conf" "$1/etc/bnetserver.conf.d" "$2"; }
as_set() { tr -d '"' <<<"$1" | tr ',' '\n' | sed '/^$/d' | LC_ALL=C sort -u | paste -sd, -; }
expected_builds() {
  { sed -e 's/\r$//' "$builds_file" | grep -E '^[0-9]+$'; [ -n "${1:-}" ] && tr ',' '\n' <<<"$1"; } \
    | grep -vx 70707 | LC_ALL=C sort -u | paste -sd, -
}
if [ "$mode" = --upstream ]; then
  cmd_ws() { echo "worldserver-cmd: $work/tc/bin/worldserver -c $1/etc/worldserver.conf --config-dir $1/etc/worldserver.conf.d"; }
  cmd_bn() { echo "bnetserver-cmd: $work/tc/bin/bnetserver -c $1/etc/bnetserver.conf --config-dir $1/etc/bnetserver.conf.d"; }
else
  cmd_ws() { echo "worldserver-cmd: /opt/trinitycore/bin/worldserver -c /run/forever/etc/worldserver.conf --config-dir /run/forever/etc/worldserver.conf.d"; }
  cmd_bn() { echo "bnetserver-cmd: /opt/trinitycore/bin/bnetserver -c /run/forever/etc/bnetserver.conf --config-dir /run/forever/etc/bnetserver.conf.d"; }
fi
override_sql=$work/sql/custom/auth/2099_12_31_99_auth_client_build_override.sql

# 1. defaults
o=$work/default
outp=$(gen "$o" PLAYERBOT_ENABLE=1 PLAYERBOT_WORLD_ENABLE=0 WORLD_PORT=8095); rc=$?
assert_eq "print-config exits 0" 0 "$rc"
assert_eq "RealmID" 70 "$(ws "$o" RealmID)"
assert_eq "WorldServerPort" 8095 "$(ws "$o" WorldServerPort)"
assert_eq "worldserver BindIP" '"0.0.0.0"' "$(ws "$o" BindIP)"
assert_eq "bnetserver CertificatesFile" '"/certs/forever.cert.pem"' "$(bn "$o" CertificatesFile)"
assert_eq "bnetserver LoginREST.ExternalAddress" trinity.actual.battle.net "$(bn "$o" LoginREST.ExternalAddress)"
assert_eq "AlsoAcceptBuilds identical in both servers" "$(ws "$o" Realm.AlsoAcceptBuilds)" "$(bn "$o" Realm.AlsoAcceptBuilds)"
assert_eq "AlsoAcceptBuilds = list minus 70707" "$(expected_builds)" "$(as_set "$(ws "$o" Realm.AlsoAcceptBuilds)")"
if [ "$ref" = v0.1.43 ]; then
  assert_eq "v0.1.43 accepts 18 builds" 18 "$(as_set "$(ws "$o" Realm.AlsoAcceptBuilds)" | tr ',' '\n' | wc -l)"
fi
assert_eq "installed drop-ins are copied" yes "$([ -f "$o/etc/worldserver.conf.d/zz-forever-bots.conf" ] && echo yes)"
assert_eq "effective Playerbot.World.Enable" 0 "$(ws "$o" Playerbot.World.Enable)"
assert_eq "effective Playerbot.Enable" 1 "$(ws "$o" Playerbot.Enable)"
assert_eq "Appender.Server mode is w" w "$(ws "$o" Appender.Server | cut -d, -f5)"
assert_eq "worldserver command line" "$(cmd_ws "$o")" "$(grep '^worldserver-cmd:' <<<"$outp")"
assert_eq "bnetserver command line" "$(cmd_bn "$o")" "$(grep '^bnetserver-cmd:' <<<"$outp")"
assert_eq "no override SQL without CLIENT_BUILD" no "$([ -e "$override_sql" ] && echo yes || echo no)"

# 2. CLIENT_BUILD extras
o=$work/extra
gen "$o" CLIENT_BUILD=99999 >/dev/null
assert_eq "CLIENT_BUILD merged" "$(expected_builds 99999)" "$(as_set "$(ws "$o" Realm.AlsoAcceptBuilds)")"
assert_eq "CLIENT_BUILD in bnetserver too" "$(ws "$o" Realm.AlsoAcceptBuilds)" "$(bn "$o" Realm.AlsoAcceptBuilds)"
assert_ok "override SQL adds build_info 99999" grep -q '(99999,1,60,1,NULL)' "$override_sql"
gen "$work/extra-cleared" >/dev/null
assert_eq "override SQL removed when CLIENT_BUILD is empty" no "$([ -e "$override_sql" ] && echo yes || echo no)"
assert_exit "malformed CLIENT_BUILD exits 1" 1 gen "$work/bad" CLIENT_BUILD=71427x

# 3. overrides of non-managed keys win
printf 'Classic.Shop.Enabled = 0\n' > "$work/ov/worldserver.conf"
printf 'WrongPass.MaxCount = 7\n' > "$work/ov/bnetserver.conf"
o=$work/ov1
gen "$o" >/dev/null
assert_eq "worldserver override wins" 0 "$(ws "$o" Classic.Shop.Enabled)"
assert_eq "bnetserver override wins" 7 "$(bn "$o" WrongPass.MaxCount)"
rm -f "$work/ov/"*.conf

# 4. overrides of image-managed keys exit 2
reject() { # reject <name> <server> <line> [VAR=value...]
  local name=$1 server=$2 line=$3; shift 3
  rm -f "$work/ov/"*.conf
  printf '%s\n' "$line" > "$work/ov/$server.conf"
  gen "$work/rej" "$@" >/dev/null 2>&1
  assert_eq "$name exits 2" 2 "$?"
}
reject "Playerbot.Enable = 0 with PLAYERBOT_ENABLE=1" worldserver 'Playerbot.Enable = 0' PLAYERBOT_ENABLE=1
reject "Playerbot.Enable = 1 with PLAYERBOT_ENABLE=0" worldserver 'Playerbot.Enable = 1' PLAYERBOT_ENABLE=0
reject "WorldServerPort override" worldserver 'WorldServerPort = 9000'
reject "Appender.Server append mode" worldserver 'Appender.Server=2,2,0,Server.log,a,104857600,3'
reject "Logger.server override" worldserver 'Logger.server=3,Console'
reject "Logger.server.loading override" worldserver 'Logger.server.loading=3,Console'
reject "Updates.* override" worldserver 'Updates.AutoSetup = 0'
reject "bnetserver CertificatesFile override" bnetserver 'CertificatesFile = "/tmp/x.pem"'
reject "bnetserver LoginREST.* override" bnetserver 'LoginREST.Port = 9443'
rm -f "$work/ov/"*.conf
finish
