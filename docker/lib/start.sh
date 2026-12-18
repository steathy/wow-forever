#!/bin/bash
# The worldserver start sequence (design §7.2). Sourced after common, config, db and realm.
# Functions the `call` command may run (tests and operators).
# shellcheck disable=SC2034  # read by entrypoint.sh
CALLABLE="dump_schemas archive_schemas commit_pending invalidate_readiness state_dump daily_backup"

# step 0: a new start id, no ready token, no Server.log from an earlier start (design §7.4)
invalidate_readiness() {
  local id
  mkdir -p "$READY_DIR" 2>/dev/null
  id=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
  { printf '%s' "$id" > "$READY_DIR/world-start-id.tmp" && mv -f "$READY_DIR/world-start-id.tmp" "$READY_DIR/world-start-id"; } \
    || die 1 "cannot write $READY_DIR (permissions of the forever-run volume?)"
  rm -f "$READY_DIR/world-ready" || die 1 "cannot remove $READY_DIR/world-ready"
  rm -f "$LOGS_DIR/Server.log"
}

check_data() {
  local d missing=0
  for d in dbc maps vmaps; do [ -d "$DATA_DIR/$d" ] || { log "missing $DATA_DIR/$d"; missing=1; }; done
  [ -f "$DATA_DIR/vmaps/GameObjectModels.dtree" ] || { log "missing $DATA_DIR/vmaps/GameObjectModels.dtree"; missing=1; }
  [ "$missing" = 0 ] || die 1 "the game data is incomplete: extract it from the client into the data folder (README, Game data)"
  if ! ls "$DATA_DIR"/mmaps/*.mmap >/dev/null 2>&1 && { [ "$PLAYERBOT_WORLD_ENABLE" = 1 ] || [ "$MMAP_PATHFINDING" = 1 ]; }; then
    log "WARNING: no navigation mesh in data/mmaps: world bots are not placed and creatures move without pathfinding (README, Game data)"
  fi
}

# start_sequence <check-data 0|1>: design §7.2 steps 0-7; the caller starts the server (step 8)
start_sequence() {
  invalidate_readiness
  if [ -n "${FOREVER_TEST_START_DELAY:-}" ]; then
    log "test delay: ${FOREVER_TEST_START_DELAY}s"
    sleep "$FOREVER_TEST_START_DELAY"
  fi
  require_safe_password
  safe_value "$FOREVER_VERSION"
  gen_worldserver
  if [ "$1" = 1 ]; then check_data; fi
  wait_for 300 q_app "SELECT 1" || die 1 "the database is not reachable as $DB_USER within 5 minutes"
  decide_start
  log "start path: $START_PATH (image $FOREVER_VERSION, deployed ${STATE[deployed_version]:-none}, pending ${STATE[pending_version]:-none})"
  if [ "$START_PATH" = upgrade ]; then pre_update_dump; fi
  cd "$TC_ROOT/bin" || die 1 "missing $TC_ROOT/bin"
  "$TC_ROOT/bin/worldserver" "${WS_ARGS[@]}" -u \
    || die 1 "the database update failed (see the worldserver log); rollback archive: ${STATE[pending_archive]:-none}"
  seed_playerbot
  realm_update
  state_set client_build "$CLIENT_BUILD"
  if [ "$START_PATH" = fresh ]; then commit_fresh_install; fi
  log "databases ready"
}
