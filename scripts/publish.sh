#!/bin/bash
# Idempotent publishing (design §9.2 step 3, §9.3).
#   publish.sh exists    --repo <registry/name> --version <V>                 prints true or false; fails on a registry error
#   publish.sh release   --image <local> --repo <registry/name> --version <V> --ref <R> --gh-repo <owner/name> --run-sha <sha>
#   publish.sh move-tags --repo <registry/name> --version <V> --ref <R> --gh-repo <owner/name> --run-sha <sha>
# release:   pushes :<V> only when the registry confirms it is absent; creates the GitHub Release <V> at <sha> if absent;
#            uploads the add-on zip if absent.
# move-tags: re-reads main's head and the newest upstream tag now; moves :<R> only when <sha> is main's head, and
#            :latest only when, in addition, <R> is the newest upstream tag.
# Only MANIFEST_UNKNOWN / NAME_UNKNOWN mean "not published"; any other registry error (authentication, rate limit,
# network) stops the script, so a transient failure can never lead to overwriting an existing tag.
# PUBLISH_INSECURE=1 talks plain HTTP to the registry (tests with a local registry only). CRANE_CMD replaces crane
# (tests only).
set -euo pipefail
CRANE_IMAGE=${CRANE_IMAGE:-gcr.io/go-containerregistry/crane:v0.22.1@sha256:1f968817b95790bed063f71175aa6b8ff879fa17064020415f3e18bb6e6a36e1}
UPSTREAM=${UPSTREAM:-Karrz1/ForeverCore}
TAG_RE='^v[0-9]+\.[0-9]+\.[0-9]+(\.[0-9]+)?$'
sub=${1:?usage: publish.sh exists|release|move-tags --repo R --version V [--ref T --gh-repo O/N --run-sha S --image I]}
shift
image="" repo="" version="" ref="" gh_repo="" run_sha=""
while [ $# -gt 0 ]; do
  case "$1" in
    --image) image=$2 ;;
    --repo) repo=$2 ;;
    --version) version=$2 ;;
    --ref) ref=$2 ;;
    --gh-repo) gh_repo=$2 ;;
    --run-sha) run_sha=$2 ;;
    *) echo "publish: unknown argument $1" >&2; exit 1 ;;
  esac
  shift 2
done
if [ -z "$repo" ] || [ -z "$version" ]; then echo "publish: --repo and --version are required" >&2; exit 1; fi
if [ "$sub" != exists ] && { [ -z "$ref" ] || [ -z "$gh_repo" ] || [ -z "$run_sha" ]; }; then
  echo "publish: --ref, --gh-repo and --run-sha are required for $sub" >&2; exit 1
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

crane() {
  if [ -n "${CRANE_CMD:-}" ]; then "$CRANE_CMD" "$@"; return; fi
  local args=(--rm --network host) extra=() cfg=${DOCKER_CONFIG:-$HOME/.docker}
  # crane's image runs as uid 65532, and the registry login (mode 600) is readable only by its owner: run as the caller
  if [ -f "$cfg/config.json" ]; then args+=(--user "$(id -u):$(id -g)" -v "$cfg:/docker-config:ro" -e DOCKER_CONFIG=/docker-config); fi
  if [ "${PUBLISH_INSECURE:-0}" = 1 ]; then extra=(--insecure); fi
  docker run "${args[@]}" "$CRANE_IMAGE" "$@" "${extra[@]}"
}

# manifest_state <ref>: prints present or absent; returns 1 on any other registry answer
manifest_state() {
  local out
  if out=$(crane digest "$1" 2>&1); then echo present; return 0; fi
  if grep -qE 'MANIFEST_UNKNOWN|NAME_UNKNOWN' <<<"$out"; then echo absent; return 0; fi
  echo "publish: cannot tell whether $1 exists (registry error): $(tail -n 1 <<<"$out")" >&2
  return 1
}

# addon_zip <image> <zip>: the ForeverBots add-on shipped in the image
addon_zip() {
  local cid
  docker image inspect "$1" >/dev/null 2>&1 || docker pull -q "$1" >/dev/null
  cid=$(docker create "$1")
  docker cp "$cid:/opt/trinitycore/addons" "$work/addons" >/dev/null
  docker rm "$cid" >/dev/null
  (cd "$work/addons" && zip -qr "$2" .)
}

cmd_exists() {
  local state
  state=$(manifest_state "$repo:$version") || exit 1
  if [ "$state" = present ]; then echo true; else echo false; fi
}

cmd_release() {
  local asset="ForeverBots-addon-$version.zip" state
  state=$(manifest_state "$repo:$version") || exit 1
  if [ "$state" = present ]; then
    echo "publish: $repo:$version is already published"
  else
    [ -n "$image" ] || { echo "publish: --image is required to push $repo:$version" >&2; exit 1; }
    docker image inspect "$image" >/dev/null 2>&1 || { echo "publish: local image $image not found" >&2; exit 1; }
    docker tag "$image" "$repo:$version"
    docker push "$repo:$version"
  fi
  if ! gh release view "$version" -R "$gh_repo" >/dev/null 2>&1; then
    gh release create "$version" -R "$gh_repo" --target "$run_sha" --title "ForeverCore $ref ($version)" \
      --notes "Image \`$repo:$version\`, built from ForeverCore [$ref](https://github.com/$UPSTREAM/tree/$ref). Upstream release notes: https://github.com/Karrz1/Karrz-playerbots-wow-forever/releases/tag/$ref"
  fi
  if ! gh release view "$version" -R "$gh_repo" --json assets --jq '.assets[].name' | grep -qx "$asset"; then
    addon_zip "$repo:$version" "$work/$asset"
    gh release upload "$version" -R "$gh_repo" "$work/$asset"
  fi
  echo "publish: release $version complete"
}

cmd_move_tags() {
  local head newest state
  head=$(gh api "repos/$gh_repo/commits/main" --jq .sha)
  newest=$(gh api "repos/$UPSTREAM/tags?per_page=100" --paginate --jq '.[].name' | grep -E "$TAG_RE" | sort -V | tail -n 1)
  state=$(manifest_state "$repo:$version") || exit 1
  [ "$state" = present ] || { echo "publish: $repo:$version is not published" >&2; exit 1; }
  if [ "$run_sha" != "$head" ]; then
    echo "publish: $run_sha is not main's head ($head): moving tags left alone"
    return 0
  fi
  crane tag "$repo:$version" "$ref"
  echo "publish: :$ref -> $version"
  if [ "$ref" = "$newest" ]; then
    crane tag "$repo:$version" latest
    echo "publish: :latest -> $version"
  else
    echo "publish: $ref is not the newest upstream tag ($newest): :latest left alone"
  fi
}

case "$sub" in
  exists) cmd_exists ;;
  release) cmd_release ;;
  move-tags) cmd_move_tags ;;
  *) echo "publish: unknown subcommand $sub" >&2; exit 1 ;;
esac
