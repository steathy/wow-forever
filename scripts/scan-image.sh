#!/bin/bash
# Pre-publish image scan (design §13 Image scan). Usage: scripts/scan-image.sh <image> [patterns-file]
# Exit codes: 0 clean, 1 findings, 2 the scan itself failed (nothing may be published).
# An image that carries attestation (or any other non-image) manifests is a finding: they would be pushed unscanned.
# Needs docker, curl and jq.
# Private site patterns come from the file argument, else $SCAN_PRIVATE_PATTERNS, else
# ~/.config/wow-forever/private-patterns. Output names files, line numbers and pattern numbers, never a matched text.
set -uo pipefail
GITLEAKS_IMAGE=${GITLEAKS_IMAGE:-ghcr.io/gitleaks/gitleaks:v8.21.2}
repo=$(cd "$(dirname "$0")/.." && pwd)
image=${1:?usage: scan-image.sh <image> [patterns-file]}
work=$(mktemp -d)
scan=$work/scan
cid=""
# shellcheck disable=SC2317  # runs through the EXIT trap
cleanup() { if [ -n "$cid" ]; then docker rm -f "$cid" >/dev/null 2>&1; fi; rm -rf "$work"; }
trap cleanup EXIT
broken() { echo "scan: FAILED TO SCAN: $*" >&2; exit 2; }
mkdir -p "$scan/fs" "$scan/meta"

# The private patterns (kept outside the scanned folder)
patterns=$work/patterns
if [ -n "${2:-}" ]; then cp "$2" "$patterns" || broken "cannot read $2"
elif [ -n "${SCAN_PRIVATE_PATTERNS:-}" ]; then printf '%s\n' "$SCAN_PRIVATE_PATTERNS" > "$patterns"
elif [ -f "$HOME/.config/wow-forever/private-patterns" ]; then cp "$HOME/.config/wow-forever/private-patterns" "$patterns"
else broken "no private patterns (README, Publishing)"; fi
sed -i -e 's/\r$//' -e '/^[[:space:]]*$/d' -e '/^#/d' "$patterns" || broken "cannot read the patterns"
# `read` skips a last line without a newline, which would silently drop that pattern (fail open): end the file with one
[ -z "$(tail -c 1 "$patterns")" ] || printf '\n' >> "$patterns"
[ -s "$patterns" ] || broken "the private pattern list is empty"
while IFS= read -r p; do
  grep -qE -e "$p" /dev/null
  [ $? -le 1 ] || broken "the pattern list holds an invalid regular expression"
done < "$patterns"
findings=0

# (m) manifests that docker push publishes with the image but this scan does not read (provenance and SBOM
# attestations). Only the containerd image store keeps them; the Engine API lists them with ?manifests=1. A store
# without a manifest list (the classic one) has nothing else to push. Prints kinds and digests, never their content.
store=$(docker info --format '{{json .DriverStatus}}') || broken "docker info failed"
endpoint=$(docker context inspect --format '{{.Endpoints.docker.Host}}') || broken "cannot read the Docker endpoint"
[[ "$endpoint" == unix://* ]] || broken "the Docker endpoint is not a local socket: cannot list the image's manifests"
iid=$(docker image inspect --format '{{.Id}}' "$image") || broken "docker image inspect failed"
[[ "$iid" =~ ^sha256:[0-9a-f]{64}$ ]] || broken "unexpected image ID"
curl -fsS --unix-socket "${endpoint#unix://}" "http://localhost/images/$iid/json?manifests=1" \
  > "$work/manifests.json" 2> "$work/manifests.err" \
  || { head -n 3 "$work/manifests.err" >&2; broken "the Engine API did not list the image's manifests"; }
jq -r 'if .Manifests == null then "none" else (.Manifests[] | [(.Kind // "unknown"), (.ID // "unknown")] | @tsv) end' \
  "$work/manifests.json" > "$work/manifests.txt" 2>/dev/null || broken "cannot read the image's manifest list"
if [ "$(cat "$work/manifests.txt")" = none ]; then
  case $store in *io.containerd.snapshotter*) broken "the containerd image store returned no manifest list" ;; esac
else
  grep -q $'^image\t' "$work/manifests.txt" || broken "the manifest list holds no image manifest"
  while IFS=$'\t' read -r kind digest; do
    [ "$kind" = image ] && continue
    echo "scan: the image carries $kind manifests that the scan does not cover ($digest)"
    findings=1
  done < "$work/manifests.txt"
fi

# The image's filesystem and metadata: every step must succeed
cid=$(docker create "$image") || broken "cannot create a container from $image"
docker export "$cid" > "$work/fs.tar" || broken "docker export failed"
tar -x --no-same-owner --no-same-permissions -C "$scan/fs" -f "$work/fs.tar" || broken "cannot unpack the exported filesystem"
rm -f "$work/fs.tar"
docker image inspect "$image" > "$scan/meta/inspect.json" || broken "docker image inspect failed"
docker history --no-trunc --format '{{.CreatedBy}}' "$image" > "$scan/meta/history.txt" || broken "docker history failed"
if [ ! -s "$scan/meta/inspect.json" ] || [ ! -s "$scan/meta/history.txt" ]; then broken "empty image metadata"; fi
for required in opt/forever/entrypoint.sh opt/forever/lib/common.sh opt/trinitycore/bin/worldserver \
                opt/trinitycore/client-builds.txt opt/trinitycore/bot-required.txt; do
  [ -s "$scan/fs/$required" ] || broken "the exported filesystem lacks /$required"
done

# (a1) credentials anywhere
gl_args=(dir /scan --no-banner --redact -v --exit-code 3 --gitleaks-ignore-path /ignore)
if [ -n "${GITLEAKS_MAX_MB:-}" ]; then gl_args+=(--max-target-megabytes "$GITLEAKS_MAX_MB"); fi
docker run --rm -v "$scan:/scan:ro" -v "$repo/scripts/gitleaks-ignore:/ignore:ro" "$GITLEAKS_IMAGE" "${gl_args[@]}" \
  > "$work/gitleaks.log" 2>&1
rc=$?
case $rc in
  0) echo "scan: no credentials found" ;;
  3) echo "scan: credentials found:"; grep -E '^(File|RuleID|Line|Fingerprint):' "$work/gitleaks.log"; findings=1 ;;
  *) tail -n 20 "$work/gitleaks.log" >&2; broken "gitleaks exited $rc" ;;
esac

# (a2) private IPv4 addresses anywhere (numeric octets only)
o='(25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])'
ip_re="(^|[^0-9.])(10\.$o\.$o\.$o|172\.(1[6-9]|2[0-9]|3[01])\.$o\.$o|192\.168\.$o\.$o)([^0-9.]|\$)"
grep -rInE "$ip_re" "$scan/fs" "$scan/meta" > "$work/ip-hits.txt" 2> "$work/ip-errors.txt"
rc=$?
if [ "$rc" -gt 1 ]; then head -n 5 "$work/ip-errors.txt" >&2; broken "the address scan failed (grep exit $rc)"; fi
allow=$repo/scripts/scan-allow.txt
while IFS= read -r hit; do
  file=${hit%%:*}; rest=${hit#*:}; lineno=${rest%%:*}; text=${rest#*:}
  rel=${file#"$scan/"}
  h=$(printf '%s' "$text" | sha256sum | cut -d' ' -f1)
  grep -qxF "$rel"$'\t'"$h" "$allow" && continue
  echo "scan: private address in $rel line $lineno"
  if [ "${SCAN_SHOW_CANDIDATES:-0}" = 1 ]; then printf '  allow-list candidate: %s\t%s\n' "$rel" "$h"; fi
  findings=1
done < "$work/ip-hits.txt"

# (b) site names in the files our Dockerfile adds or generates, and in the image metadata
ours=(opt/forever opt/trinitycore/client-builds.txt opt/trinitycore/bot-required.txt)
i=0
while IFS= read -r p; do
  i=$((i + 1))
  for path in "${ours[@]}"; do
    grep -rlIiE -e "$p" "$scan/fs/$path" > "$work/name-hits.txt" 2>/dev/null
    rc=$?
    [ "$rc" -le 1 ] || broken "the name scan failed on /$path (grep exit $rc)"
    while IFS= read -r f; do echo "scan: private pattern $i matched in /${f#"$scan/fs/"}"; findings=1; done < "$work/name-hits.txt"
  done
  grep -lIiE -e "$p" "$scan/meta/inspect.json" "$scan/meta/history.txt" > "$work/name-hits.txt" 2>/dev/null
  rc=$?
  [ "$rc" -le 1 ] || broken "the name scan failed on the image metadata (grep exit $rc)"
  while IFS= read -r f; do echo "scan: private pattern $i matched in image metadata (${f#"$scan/meta/"})"; findings=1; done < "$work/name-hits.txt"
done < "$patterns"

if [ "$findings" = 0 ]; then echo "scan: clean"; exit 0; fi
echo "scan: FINDINGS (see above)"
exit 1
