#!/bin/bash
# Image smoke test (design §9.2 step 2) and the shared-volume permission test (§13 Volume test).
# Usage: tests/smoke-test.sh <image> <tdb-world-file> <tdb-hotfixes-file>
# shellcheck disable=SC2016  # the single-quoted commands run inside the image, where they expand
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=tests/lib.sh
. "$here/lib.sh"
image=${1:?usage: smoke-test.sh <image> <tdb-world-file> <tdb-hotfixes-file>}
world=${2:?}; hotfixes=${3:?}
inimg() { docker run --rm --entrypoint bash "$image" -c "$1"; }

assert_ok "worldserver --version" inimg 'worldserver --version'
assert_ok "bnetserver --version" inimg 'bnetserver --version'
# ldd every ELF file in bin/ (which also holds the TDB .sql and default .pem files) and lib/; no libc in the output
# means ldd never ran, so an empty "not found" list proves nothing
libs=$(inimg 'for f in /opt/trinitycore/bin/* /opt/trinitycore/lib/*; do [ "$(head -c 4 "$f" | tail -c 3)" = ELF ] && ldd "$f"; done 2>&1')
assert_ok "ldd ran on the image's binaries and libraries" grep -q 'libc\.so' <<<"$libs"
assert_eq "no missing shared libraries" "" "$(grep 'not found' <<<"$libs")"
for t in mapextractor vmap4extractor vmap4assembler mmaps_generator; do
  assert_ok "$t present" inimg "test -x /opt/trinitycore/bin/$t"
done
assert_ok "TDB world file $world" inimg "test -s /opt/trinitycore/bin/$world"
assert_ok "TDB hotfixes file $hotfixes" inimg "test -s /opt/trinitycore/bin/$hotfixes"
assert_ok "client-builds.txt lists builds" inimg 'grep -qE "^[0-9]+$" /opt/trinitycore/client-builds.txt'
assert_eq "no default bnetserver key or certificate" absent \
  "$(inimg 'test -e /opt/trinitycore/bin/bnetserver.key.pem || test -e /opt/trinitycore/bin/bnetserver.cert.pem || echo absent')"
assert_ok "bot-required.txt lists columns" inimg 'grep -qvE "^(#|$)" /opt/trinitycore/bot-required.txt'
assert_ok "ForeverBots add-on present" inimg 'test -n "$(ls -A /opt/trinitycore/addons)"'
assert_eq "runs as 99:100" "99:100" "$(inimg 'echo "$(id -u):$(id -g)"')"
assert_eq "/shared/ready owned by 99:100" "99:100" "$(inimg 'stat -c %u:%g /shared/ready')"
assert_eq "auth custom SQL folder writable by 99" yes "$(inimg 'test -w /src/TrinityCore/sql/custom/auth && echo yes')"
v=$(docker run --rm "$image" version)
assert_ok "version command prints a version" test -n "$v"
assert_eq "version command matches FOREVER_VERSION in the image" "$(inimg 'echo "$FOREVER_VERSION"')" "$v"
assert_eq "version command matches the image's version label" \
  "$(docker image inspect -f '{{index .Config.Labels "org.opencontainers.image.version"}}' "$image")" "$v"

vol=fc-smoke-$$
docker volume create "$vol" >/dev/null
assert_ok "rw mount: create both token files" docker run --rm -v "$vol:/shared" --entrypoint bash "$image" \
  -c 'echo a > /shared/ready/world-start-id && echo a > /shared/ready/world-ready'
assert_ok "rw mount: replace both token files" docker run --rm -v "$vol:/shared" --entrypoint bash "$image" \
  -c 'echo b > /shared/ready/world-start-id.tmp && mv -f /shared/ready/world-start-id.tmp /shared/ready/world-start-id && rm -f /shared/ready/world-ready'
assert_eq "ro mount: can read" b "$(docker run --rm -v "$vol:/shared:ro" --entrypoint cat "$image" /shared/ready/world-start-id)"
assert_exit "ro mount: cannot write" 1 docker run --rm -v "$vol:/shared:ro" --entrypoint bash "$image" \
  -c 'echo x > /shared/ready/world-ready'
docker volume rm "$vol" >/dev/null
finish
