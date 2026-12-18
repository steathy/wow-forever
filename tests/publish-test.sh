#!/bin/bash
# publish.sh against a local registry and a fake gh (design §13 Publish test).
# shellcheck disable=SC2317  # helpers run through trap and the assert_* wrappers
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); repo=$(dirname "$here")
# shellcheck source=tests/lib.sh
. "$here/lib.sh"
CRANE=${CRANE_IMAGE:-gcr.io/go-containerregistry/crane:v0.22.1@sha256:1f968817b95790bed063f71175aa6b8ff879fa17064020415f3e18bb6e6a36e1}
work=$(mktemp -d); reg=fcreg$$; rport=$((35100 + RANDOM % 800)); areg=fcareg$$; aport=$((36000 + RANDOM % 800))
cleanup() {
  docker rm -fv "$reg" "$areg" >/dev/null 2>&1
  docker rmi -f "fc-pub-a:$$" "fc-pub-b:$$" "fc-pub-c:$$" "fc-pub-d:$$" >/dev/null 2>&1
  rm -rf "$work"
}
trap cleanup EXIT
docker run -d --name "$reg" -p "127.0.0.1:$rport:5000" registry:2 >/dev/null || { echo "cannot start the registry" >&2; exit 1; }
R=127.0.0.1:$rport/forevercore
mkdir -p "$work/bin" "$work/logbin" "$work/gh/releases"
cat > "$work/bin/gh" <<'STUB'
#!/bin/bash
# Fake gh for publish-test.sh; state lives in $GH_STUB.
case "$1 $2" in
  "api repos/"*)
    case "$2" in
      */commits/main) cat "$GH_STUB/main_head" ;;
      */tags*) cat "$GH_STUB/tags" ;;
      *) exit 2 ;;
    esac ;;
  "release view")
    [ -d "$GH_STUB/releases/$3" ] || exit 1
    if [ "${6:-}" = --json ]; then ls "$GH_STUB/releases/$3"; fi
    exit 0 ;;
  "release create") mkdir -p "$GH_STUB/releases/$3" ;;
  "release upload")
    [ "${GH_STUB_FAIL_UPLOAD:-0}" = 1 ] && exit 1
    cp "$6" "$GH_STUB/releases/$3/" ;;
  *) echo "gh stub: unexpected: $*" >&2; exit 2 ;;
esac
STUB
# A crane that fails every lookup with a registry error other than "not found"
cat > "$work/bin/crane-error" <<'STUB'
#!/bin/bash
case "${CRANE_FAIL:-}" in
  auth) echo 'Error: GET https://registry.example/v2/x/manifests/y: UNAUTHORIZED: authentication required' >&2 ;;
  ratelimit) echo 'Error: GET https://registry.example/v2/x/manifests/y: TOOMANYREQUESTS: rate limit exceeded' >&2 ;;
  *) echo 'Error: Get "https://registry.example/v2/": dial tcp: i/o timeout' >&2 ;;
esac
exit 1
STUB
# A docker wrapper that records every push
cat > "$work/logbin/docker" <<'STUB'
#!/bin/bash
if [ "$1" = push ]; then echo "$*" >> "$DOCKER_PUSH_LOG"; fi
exec "$REAL_DOCKER" "$@"
STUB
chmod +x "$work/bin/gh" "$work/bin/crane-error" "$work/logbin/docker"
real_docker=$(command -v docker)
export PATH="$work/bin:$PATH" GH_STUB="$work/gh" PUBLISH_INSECURE=1
printf 'v1.0.0\nv0.9.0\ninit\n' > "$work/gh/tags"

# mkimg <name>: a tiny image with an add-on folder; the test stops if it cannot be built
mkimg() {
  printf 'FROM busybox:1.36\nRUN mkdir -p /opt/trinitycore/addons/ForeverBots && echo %s > /opt/trinitycore/addons/ForeverBots/ForeverBots.toc\n' "$1" \
    | docker build -q -t "fc-pub-$1:$$" - >/dev/null
}
for n in a b c d; do mkimg "$n" || { echo "cannot build the fixture image fc-pub-$n" >&2; exit 1; }; done
# pub <name> <version> <ref> <run-sha>
pub() {
  "$repo/scripts/publish.sh" release --image "fc-pub-$1:$$" --repo "$R" --version "$2" --ref "$3" --gh-repo test/repo --run-sha "$4" \
    && "$repo/scripts/publish.sh" move-tags --repo "$R" --version "$2" --ref "$3" --gh-repo test/repo --run-sha "$4"
}
dg() { docker run --rm --network host "$CRANE" digest "$R:$1" --insecure 2>/dev/null; }
# same <tag> <tag>: both tags resolve, to the same digest
same() { local x y; x=$(dg "$1"); y=$(dg "$2"); [ -n "$x" ] && [ "$x" = "$y" ]; }
asset() { echo "$work/gh/releases/$1/ForeverBots-addon-$1.zip"; }

echo shaA > "$work/gh/main_head"
assert_eq "exists before the first publish" false "$("$repo/scripts/publish.sh" exists --repo "$R" --version v1.0.0-aaaaaaa)"
assert_ok "publish A" pub a v1.0.0-aaaaaaa v1.0.0 shaA
assert_eq "exists after the publish" true "$("$repo/scripts/publish.sh" exists --repo "$R" --version v1.0.0-aaaaaaa)"
assert_ok ":v1.0.0 -> A" same v1.0.0-aaaaaaa v1.0.0
assert_ok ":latest -> A" same v1.0.0-aaaaaaa latest
assert_ok "A's add-on asset" test -f "$(asset v1.0.0-aaaaaaa)"

echo shaB > "$work/gh/main_head"
assert_ok "publish B" pub b v1.0.0-bbbbbbb v1.0.0 shaB
assert_ok ":v1.0.0 -> B" same v1.0.0-bbbbbbb v1.0.0
assert_ok ":latest -> B" same v1.0.0-bbbbbbb latest

rm -rf "$work/gh/releases/v1.0.0-aaaaaaa"
assert_ok "retry of A after B" pub a v1.0.0-aaaaaaa v1.0.0 shaA
assert_ok "A's release repaired" test -d "$work/gh/releases/v1.0.0-aaaaaaa"
assert_ok "A's add-on asset repaired" test -f "$(asset v1.0.0-aaaaaaa)"
assert_ok ":v1.0.0 still -> B" same v1.0.0-bbbbbbb v1.0.0
assert_ok ":latest still -> B" same v1.0.0-bbbbbbb latest

echo shaC > "$work/gh/main_head"
GH_STUB_FAIL_UPLOAD=1 assert_fails "an interrupted run fails" "$repo/scripts/publish.sh" release --image "fc-pub-c:$$" \
  --repo "$R" --version v1.0.0-ccccccc --ref v1.0.0 --gh-repo test/repo --run-sha shaC
assert_ok "the interrupted run pushed C's image" test -n "$(dg v1.0.0-ccccccc)"
assert_ok "the retry completes C" pub c v1.0.0-ccccccc v1.0.0 shaC
assert_ok "C's add-on asset uploaded on the retry" test -f "$(asset v1.0.0-ccccccc)"
assert_ok ":latest -> C" same v1.0.0-ccccccc latest

latest=$(dg latest)
assert_ok "publish D for the older tag v0.9.0" pub d v0.9.0-ddddddd v0.9.0 shaC
assert_ok ":v0.9.0 -> D" same v0.9.0-ddddddd v0.9.0
assert_eq ":latest unchanged by an older tag" "$latest" "$(dg latest)"
assert_ok "latest still resolves" test -n "$latest"

# Registry errors other than "not found" stop the release before any push, even with an existing tag
for mode in auth ratelimit transport; do
  : > "$work/pushes"
  CRANE_CMD="$work/bin/crane-error" CRANE_FAIL=$mode REAL_DOCKER=$real_docker DOCKER_PUSH_LOG="$work/pushes" \
    PATH="$work/logbin:$PATH" assert_fails "a $mode error stops the release" "$repo/scripts/publish.sh" release \
    --image "fc-pub-a:$$" --repo "$R" --version v1.0.0-aaaaaaa --ref v1.0.0 --gh-repo test/repo --run-sha shaC
  assert_eq "no push after a $mode error" "" "$(cat "$work/pushes")"
  CRANE_CMD="$work/bin/crane-error" CRANE_FAIL=$mode assert_fails "exists fails on a $mode error" \
    "$repo/scripts/publish.sh" exists --repo "$R" --version v1.0.0-aaaaaaa
done
assert_ok "A's immutable tag is unchanged" test -n "$(dg v1.0.0-aaaaaaa)"
# An authenticated registry: crane runs in a container as another uid and must still read the caller's mode-600 login
# (the unauthenticated registry above cannot tell: crane then works anonymously). Throwaway credentials, temporary config.
auser=fctest; apass=$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')
mkdir -p "$work/auth" "$work/dockercfg" "$work/emptycfg"
docker run --rm --entrypoint htpasswd httpd:2.4-alpine -Bbn "$auser" "$apass" > "$work/auth/htpasswd" \
  || { echo "cannot create the htpasswd file" >&2; exit 1; }
docker run -d --name "$areg" -p "127.0.0.1:$aport:5000" -v "$work/auth:/auth:ro" -e REGISTRY_AUTH=htpasswd \
  -e REGISTRY_AUTH_HTPASSWD_REALM=fctest -e REGISTRY_AUTH_HTPASSWD_PATH=/auth/htpasswd registry:2 >/dev/null \
  || { echo "cannot start the authenticated registry" >&2; exit 1; }
AR=127.0.0.1:$aport/forevercore
for _ in $(seq 1 30); do
  [ "$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$aport/v2/")" = 401 ] && break
  sleep 1
done
printf '%s' "$apass" | DOCKER_CONFIG="$work/dockercfg" docker login "127.0.0.1:$aport" -u "$auser" --password-stdin >/dev/null \
  || { echo "cannot log in to the authenticated registry" >&2; exit 1; }
chmod 700 "$work/dockercfg"; chmod 600 "$work/dockercfg/config.json"   # as docker login leaves them
chmod 700 "$work/emptycfg"
adg() {
  docker run --rm --network host --user "$(id -u):$(id -g)" -v "$work/dockercfg:/docker-config:ro" -e DOCKER_CONFIG=/docker-config \
    "$CRANE" digest "$AR:$1" --insecure 2>/dev/null
}
apub() {
  DOCKER_CONFIG="$work/dockercfg" "$repo/scripts/publish.sh" release --image "fc-pub-a:$$" --repo "$AR" --version v1.0.0-aaaaaaa \
    --ref v1.0.0 --gh-repo test/repo --run-sha shaE \
    && DOCKER_CONFIG="$work/dockercfg" "$repo/scripts/publish.sh" move-tags --repo "$AR" --version v1.0.0-aaaaaaa --ref v1.0.0 \
      --gh-repo test/repo --run-sha shaE
}
rm -rf "$work/gh/releases/v1.0.0-aaaaaaa"
echo shaE > "$work/gh/main_head"
assert_ok "authenticated registry: release and move-tags" apub
arel=$(adg v1.0.0-aaaaaaa)
assert_ok "authenticated registry: the release exists" test -n "$arel"
assert_eq "authenticated registry: :v1.0.0 -> the release" "$arel" "$(adg v1.0.0)"
assert_eq "authenticated registry: :latest -> the release" "$arel" "$(adg latest)"
DOCKER_CONFIG="$work/emptycfg" assert_fails "without credentials crane cannot tag on the authenticated registry" \
  "$repo/scripts/publish.sh" move-tags --repo "$AR" --version v1.0.0-aaaaaaa --ref v1.0.0 --gh-repo test/repo --run-sha shaE
finish
