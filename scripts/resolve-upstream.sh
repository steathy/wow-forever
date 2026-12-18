#!/bin/bash
# Resolves everything a build needs for one ForeverCore release tag (design §6.2) and prints KEY=value lines.
# Usage: scripts/resolve-upstream.sh [forever_ref]     (default: the newest v<maj>.<min>.<patch>[.<n>] tag)
# Needs an authenticated gh and a git checkout of this repo (for our commit).
set -euo pipefail
UPSTREAM=Karrz1/ForeverCore
REPACK=Karrz1/Karrz-playerbots-wow-forever
TAG_RE='^v[0-9]+\.[0-9]+\.[0-9]+(\.[0-9]+)?$'
repo=$(cd "$(dirname "$0")/.." && pwd)

die() { echo "resolve-upstream: $*" >&2; exit 1; }
raw() { gh api "repos/$UPSTREAM/contents/$1?ref=$2" -H "Accept: application/vnd.github.raw"; }

newest=$(gh api "repos/$UPSTREAM/tags?per_page=100" --paginate --jq '.[].name' | grep -E "$TAG_RE" | sort -V | tail -n 1) \
  || die "cannot list the upstream tags"
[ -n "$newest" ] || die "no upstream release tag found"
ref=${1:-$newest}
[[ "$ref" =~ $TAG_RE ]] || die "not a release tag: $ref"

rev=$(raw revision_data.h.in.cmake "$ref") || die "cannot read revision_data.h.in.cmake at $ref"
world=$(sed -n -E 's/^#define DATABASE_FULL_DATABASE +"([^"]+)".*/\1/p' <<<"$rev")
hotfixes=$(sed -n -E 's/^#define DATABASE_HOTFIXES_DATABASE +"([^"]+)".*/\1/p' <<<"$rev")
date=$(sed -n -E 's/^TDB_full_world_forever_([0-9]{4}_[0-9]{2}_[0-9]{2})\.sql$/\1/p' <<<"$world")
if [ -z "$world" ] || [ -z "$hotfixes" ] || [ -z "$date" ]; then die "cannot read the TDB file names of $ref"; fi
[ "$hotfixes" = "TDB_full_hotfixes_forever_${date}.sql" ] || die "world and hotfixes TDB dates differ in $ref"
tdb_tag="forever-tdb-${date//_/-}"
asset="TDB_full_forever_${date}.7z"
line=$(gh api "repos/$UPSTREAM/releases/tags/$tdb_tag" \
         --jq ".assets[] | select(.name == \"$asset\") | \"\(.browser_download_url) \(.digest)\"") \
  || die "release $tdb_tag not found"
tdb_url=${line%% *}; tdb_digest=${line#* }
if [ -z "$tdb_url" ] || [[ "$tdb_digest" != sha256:* ]]; then die "release $tdb_tag has no $asset with a sha256 digest"; fi

builds_file=$(mktemp); trap 'rm -f "$builds_file"' EXIT
gh release download "$ref" -R "$REPACK" -p client-builds.txt -O "$builds_file" --clobber >/dev/null 2>&1 \
  || die "repack release $ref has no client-builds.txt"
builds=$(sed -e 's/\r$//' "$builds_file" | grep -E '^[0-9]+$' | paste -sd, -)
[ -n "$builds" ] || die "client-builds.txt of $ref lists no build"

auth_sql=$(
  raw sql/base/auth_database.sql "$ref"
  for f in $(gh api "repos/$UPSTREAM/contents/sql/custom/auth?ref=$ref" --jq '.[].name | select(endswith(".sql"))'); do
    raw "sql/custom/auth/$f" "$ref"
  done
) || die "cannot read the auth SQL of $ref"
for b in ${builds//,/ }; do
  grep -qE "\(${b},1,60,1," <<<"$auth_sql" || die "build $b of client-builds.txt has no build_info row in $ref"
done

sha=$(git -C "$repo" rev-parse HEAD)
cat <<EOF
FOREVER_REF=$ref
FOREVER_VERSION=$ref-${sha:0:7}
IS_NEWEST=$([ "$ref" = "$newest" ] && echo true || echo false)
TDB_URL=$tdb_url
TDB_SHA256=${tdb_digest#sha256:}
TDB_WORLD_FILE=$world
TDB_HOTFIXES_FILE=$hotfixes
CLIENT_BUILDS=$builds
OUR_SHA=$sha
EOF
