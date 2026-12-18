#!/bin/bash
# Builds and tests an image on the build workstation (design §9.3). Never pushes.
# Usage: scripts/build-local.sh [forever_ref]            build + all image tests (clean, committed tree only)
#        FOREVER_DEV=1 scripts/build-local.sh [ref]      allow uncommitted changes; the version gets a -dev suffix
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
echo "build-local: building $image"
# No provenance or SBOM attestation: the scan cannot read them, docker push would publish them, and buildx would
# record the git remote in the provenance (BUILDX_GIT_INFO=0 keeps the git details out of the build altogether)
BUILDX_GIT_INFO=0 docker buildx build --load --provenance=false --sbom=false -f docker/Dockerfile -t "$image" \
  --build-arg FOREVER_REF="$FOREVER_REF" --build-arg FOREVER_VERSION="$FOREVER_VERSION" --build-arg OUR_SHA="$OUR_SHA" \
  --build-arg TDB_URL="$TDB_URL" --build-arg TDB_SHA256="$TDB_SHA256" \
  --build-arg TDB_WORLD_FILE="$TDB_WORLD_FILE" --build-arg TDB_HOTFIXES_FILE="$TDB_HOTFIXES_FILE" \
  --build-arg CLIENT_BUILDS="$CLIENT_BUILDS" --build-arg BUILD_JOBS="${BUILD_JOBS:-20}" .
tests/smoke-test.sh "$image" "$TDB_WORLD_FILE" "$TDB_HOTFIXES_FILE"
tests/config-test.sh --image "$image"
[ "${SKIP_DB_TEST:-0}" = 1 ] || tests/db-test.sh "$image"
tests/scan-test.sh "$image"
scripts/scan-image.sh "$image"
# -- image tests added by later tasks go above this line --
echo "build-local: built and tested $image"
