#!/bin/bash
# Self-test of tests/lib.sh, mainly conf_effective (the config test relies on it).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=tests/lib.sh
. "$here/lib.sh"
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
mkdir -p "$work/d/sub"
printf '[worldserver]\nRealmID = 1\nBindIP = "127.0.0.1"\n# RealmID = 9\nAppender.Server=2,2,0,Server.log,w,104857600,3\n' > "$work/main.conf"
printf '[worldserver]\nRealmID = 5\n' > "$work/d/a.conf"
printf '[worldserver]\nRealmID = 70\n' > "$work/d/zz.conf"
printf '[worldserver]\nRealmID = 99\n' > "$work/d/zz.conf.dist"
printf '[worldserver]\nBindIP = "0.0.0.0"\n' > "$work/d/sub/b.conf"
assert_eq "last .conf in name order wins" 70 "$(conf_effective "$work/main.conf" "$work/d" RealmID)"
assert_eq ".conf.dist files are not loaded" 70 "$(conf_effective "$work/main.conf" "$work/d" RealmID)"
assert_eq "quoted values are kept verbatim" '"0.0.0.0"' "$(conf_effective "$work/main.conf" "$work/d" BindIP)"
assert_eq "key without spaces around =" "2,2,0,Server.log,w,104857600,3" "$(conf_effective "$work/main.conf" "$work/d" Appender.Server)"
assert_eq "unknown key is empty" "" "$(conf_effective "$work/main.conf" "$work/d" Nope)"
assert_exit "assert_exit sees the exit code" 3 bash -c 'exit 3'
finish
