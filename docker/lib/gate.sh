#!/bin/bash
# The login gate (design §7.4). Sourced after common.sh.

# gate_open: worldserver listens AND its readiness token belongs to its current start
gate_open() {
  local start ready
  tcp_open "$WORLD_HOST" "$WORLD_PORT" || return 1
  start=$(cat "$READY_DIR/world-start-id" 2>/dev/null) || return 1
  ready=$(cat "$READY_DIR/world-ready" 2>/dev/null) || return 1
  [ -n "$start" ] && [ "$ready" = "$start" ]
}

# gate_wait: block until the gate opens (no time limit)
gate_wait() {
  local n=0
  until gate_open; do
    [ $((n % 12)) = 0 ] && log "waiting for worldserver to be ready (login gate closed)"
    n=$((n + 1))
    sleep 5 & wait $!
  done
  log "login gate open"
}
