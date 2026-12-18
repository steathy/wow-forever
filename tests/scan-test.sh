#!/bin/bash
# scan-image.sh: the real image is clean, each planted value is found for its own reason, an attestation manifest is
# a finding, and a broken scan (docker export, inspect or history failing, the Engine API failing, or a missing image)
# exits 2 (design §13 Image scan).
# Usage: tests/scan-test.sh <image>
# shellcheck disable=SC2317  # helpers run through trap and the assert_* wrappers
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); repo=$(dirname "$here")
# shellcheck source=tests/lib.sh
. "$here/lib.sh"
image=${1:?usage: scan-test.sh <image>}
work=$(mktemp -d); tag=fc-scan-$$
trap 'rm -rf "$work"; docker rmi -f "$tag:ip" "$tag:cred" "$tag:host" "$tag:att" >/dev/null 2>&1' EXIT
pat=$work/patterns
# the test pattern first (pattern 1), then the public generic list (CI's), then this workstation's private list
printf 'zz-test-site-name\n' > "$pat"
cat "$repo/scripts/scan-generic-patterns.txt" >> "$pat"
[ -f "$HOME/.config/wow-forever/private-patterns" ] && cat "$HOME/.config/wow-forever/private-patterns" >> "$pat"
# plant <tag> <shell command> [build option...]: an image derived from the one under test, with one planted file.
# Built by the daemon's own builder (it sees the local image), without attestations unless an option asks for one,
# so each plant is found for its own reason only.
builder=$(docker context show)
plant() {
  local t=$1 cmd=$2
  shift 2
  printf 'FROM %s\nUSER 0\nRUN %s\n' "$image" "$cmd" \
    | docker buildx build --builder "$builder" --load -q --provenance=false --sbom=false "$@" -t "$t" - >/dev/null
}
# kinds <image>: the kinds of the image's manifests, as the Engine API lists them (containerd image store only)
kinds() {
  local sock id
  sock=$(docker context inspect --format '{{.Endpoints.docker.Host}}'); sock=${sock#unix://}
  id=$(docker image inspect --format '{{.Id}}' "$1")
  curl -fsS --unix-socket "$sock" "http://localhost/images/$id/json?manifests=1" | jq -r '[.Manifests[].Kind] | join(" ")'
}
containerd=0
docker info --format '{{json .DriverStatus}}' | grep -q 'io.containerd.snapshotter' && containerd=1
# scan_says <image> <exit code> <text>: the scan exits with <exit code> and prints <text> (patterns: $SCAN_PAT or $pat)
scan_says() {
  local out rc
  out=$("$repo/scripts/scan-image.sh" "$1" "${SCAN_PAT:-$pat}" 2>&1)
  rc=$?
  [ "$rc" = "$2" ] && grep -qF -- "$3" <<<"$out"
}

assert_ok "the real image is clean (TDB game text included)" scan_says "$image" 0 "scan: clean"
if [ "$containerd" = 1 ]; then
  assert_eq "the image under test carries only an image manifest" image "$(kinds "$image")"
fi

# A private-range address assembled from numbers, so no literal address is stored in this file
addr=$(printf '%d.%d.%d.%d' 192 168 $((RANDOM % 200 + 20)) 50)
assert_ok "plant a private address" plant "$tag:ip" "echo 'server = $addr' > /opt/trinitycore/etc/planted.conf"
assert_ok "the planted address is found" scan_says "$tag:ip" 1 "private address in fs/opt/trinitycore/etc/planted.conf"

token="ghp_$(head -c 96 /dev/urandom | base64 | tr -dc 'A-Za-z0-9' | cut -c1-36)"
assert_ok "plant a credential" plant "$tag:cred" "echo 'GITHUB_TOKEN=$token' > /opt/trinitycore/etc/planted.env"
assert_ok "the planted credential is found" scan_says "$tag:cred" 1 "scan: credentials found"

assert_ok "plant a host name in our layer" plant "$tag:host" "echo 'Host = zz-test-site-name.example' > /opt/forever/planted.conf"
assert_ok "the planted host name is found" scan_says "$tag:host" 1 "private pattern 1 matched in /opt/forever/planted.conf"
printf 'zz-test-site-name' > "$work/patterns-nonl"
SCAN_PAT=$work/patterns-nonl assert_ok "a pattern file without a final newline still matches" \
  scan_says "$tag:host" 1 "private pattern 1 matched in /opt/forever/planted.conf"

# An attestation manifest (here provenance) would be pushed with the image without being scanned: a finding.
# Only the containerd image store keeps attestations; the classic store has nothing besides the image to push.
if [ "$containerd" = 1 ]; then
  assert_eq "the plants carry only an image manifest" "image image image" \
    "$(kinds "$tag:ip") $(kinds "$tag:cred") $(kinds "$tag:host")"
  assert_ok "plant an image with a provenance attestation" plant "$tag:att" "true" --provenance=mode=min
  assert_eq "the plant carries an attestation manifest" "image attestation" "$(kinds "$tag:att")"
  assert_ok "the attestation manifest is found" \
    scan_says "$tag:att" 1 "the image carries attestation manifests that the scan does not cover"
else
  echo "skip: the classic image store keeps no attestation manifests"
fi

# A broken scan must exit 2, never 0: a docker stub that fails one step
mkdir -p "$work/stub"
cat > "$work/stub/docker" <<'STUB'
#!/bin/bash
if [ "$1" = "${FAIL_STEP:-}" ]; then exit 17; fi
if [ "$1 ${2:-}" = "image inspect" ] && [ "${FAIL_STEP:-}" = inspect ]; then exit 17; fi
exec "$REAL_DOCKER" "$@"
STUB
chmod +x "$work/stub/docker"
real_docker=$(command -v docker)
for step in export inspect history; do
  REAL_DOCKER=$real_docker FAIL_STEP=$step PATH="$work/stub:$PATH" \
    assert_ok "a failing docker $step makes the scan exit 2" scan_says "$image" 2 "FAILED TO SCAN"
done
mkdir -p "$work/nocurl"
printf '#!/bin/bash\nexit 7\n' > "$work/nocurl/curl"
chmod +x "$work/nocurl/curl"
PATH="$work/nocurl:$PATH" assert_ok "a failing Engine API call makes the scan exit 2" scan_says "$image" 2 "FAILED TO SCAN"
assert_ok "a missing image makes the scan exit 2" scan_says "fc-scan-missing-$$:none" 2 "FAILED TO SCAN"
finish
