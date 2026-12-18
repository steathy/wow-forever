#!/bin/bash
# Builds and tests an image on the build workstation (design §9.3). Never pushes.
# Usage: scripts/build-local.sh [forever_ref]            build + all image tests (clean, committed tree only)
#        FOREVER_DEV=1 scripts/build-local.sh [ref]      allow uncommitted changes; the version gets a -dev suffix
# The image is built and tested as forevercore-candidate:<version>. Only when every image test and the scan have
# passed does it get the publishable name bluerocky/forevercore:<version>; a failed run (or SKIP_DB_TEST=1) leaves
# no image under that name, so scripts/publish.sh can only push an image that passed.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
if [ "${FOREVER_DEV:-0}" != 1 ]; then
  if ! git diff --quiet || ! git diff --cached --quiet || [ -n "$(git ls-files --others --exclude-standard)" ]; then
    echo "build-local: uncommitted changes; commit first, or set FOREVER_DEV=1 for a test build" >&2
    exit 1
  fi
fi
resolved=$(scripts/resolve-upstream.sh "${1:-}")
while IFS='=' read -r k v; do [ -n "$k" ] && printf -v "$k" '%s' "$v"; done <<<"$resolved"
[ "${FOREVER_DEV:-0}" = 1 ] && FOREVER_VERSION="${FOREVER_VERSION}-dev"
image="bluerocky/forevercore:$FOREVER_VERSION"
candidate="forevercore-candidate:$FOREVER_VERSION"
# shellcheck disable=SC2317  # runs through the EXIT trap
on_exit() {
  local rc=$?
  [ "$rc" = 0 ] || echo "build-local: FAILED (exit $rc): nothing is tagged $image; the candidate $candidate is kept for inspection" >&2
}
trap on_exit EXIT
# An image left under the publishable name by an earlier run would survive a failed one: untag it first
if docker image inspect "$image" >/dev/null 2>&1; then
  echo "build-local: untagging the existing $image; it is tagged again only after every test and the scan pass"
  docker image rm "$image" >/dev/null
fi
echo "build-local: building $candidate"
# No provenance or SBOM attestation: the scan cannot read them, docker push would publish them, and buildx would
# record the git remote in the provenance (BUILDX_GIT_INFO=0 keeps the git details out of the build altogether)
BUILDX_GIT_INFO=0 docker buildx build --load --provenance=false --sbom=false -f docker/Dockerfile -t "$candidate" \
  --build-arg FOREVER_REF="$FOREVER_REF" --build-arg FOREVER_VERSION="$FOREVER_VERSION" --build-arg OUR_SHA="$OUR_SHA" \
  --build-arg TDB_URL="$TDB_URL" --build-arg TDB_SHA256="$TDB_SHA256" \
  --build-arg TDB_WORLD_FILE="$TDB_WORLD_FILE" --build-arg TDB_HOTFIXES_FILE="$TDB_HOTFIXES_FILE" \
  --build-arg CLIENT_BUILDS="$CLIENT_BUILDS" --build-arg BUILD_JOBS="${BUILD_JOBS:-20}" .
tests/smoke-test.sh "$candidate" "$TDB_WORLD_FILE" "$TDB_HOTFIXES_FILE"
tests/config-test.sh --image "$candidate"
[ "${SKIP_DB_TEST:-0}" = 1 ] || tests/db-test.sh "$candidate"
tests/scan-test.sh "$candidate"
scripts/scan-image.sh "$candidate"
# -- image tests added by later tasks go above this line --
if [ "${SKIP_DB_TEST:-0}" = 1 ]; then
  echo "build-local: built and tested $candidate without the DB test (SKIP_DB_TEST=1); not tagged $image"
  exit 0
fi
docker tag "$candidate" "$image"
echo "build-local: $image is image $(docker image inspect --format '{{.Id}}' "$image")"
docker image rm "$candidate" >/dev/null || echo "build-local: could not untag $candidate (remove it by hand)" >&2
echo "build-local: built and tested $image"
