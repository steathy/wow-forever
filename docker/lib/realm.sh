#!/bin/bash
# The realm row (design §7.2 step 6). Sourced after common.sh and db.sh.
# Only realm 70 is touched. Upstream's migrations already remove the ruleset realms 71-73 and test realm 74; any
# other realm row is someone's own and is left alone (logged, so an unexpected offline realm is explained).
realm_update() {
  local others
  [[ "$SERVER_ADDRESS" =~ ^[A-Za-z0-9.-]+$ ]] || die 1 "SERVER_ADDRESS is not set or not an address: '$SERVER_ADDRESS'"
  [[ "$REALM_NAME" =~ ^[A-Za-z0-9\ _-]{1,32}$ ]] || die 1 "REALM_NAME may use letters, digits, spaces, _ and - (1 to 32 characters)"
  [[ "$WORLD_PORT" =~ ^[0-9]+$ ]] || die 1 "WORLD_PORT must be a number"
  q_app "UPDATE auth.realmlist SET name = '$REALM_NAME', address = '$SERVER_ADDRESS', localAddress = '$SERVER_ADDRESS',
                localSubnetMask = '255.255.255.0', port = $WORLD_PORT WHERE id = $REALM_ID" \
    || die 1 "updating realm $REALM_ID failed (does another realm already use the name '$REALM_NAME'? change REALM_NAME)"
  [ "$(q_app "SELECT COUNT(*) FROM auth.realmlist WHERE id = $REALM_ID")" = 1 ] \
    || die 1 "realm $REALM_ID is missing from auth.realmlist after the database setup"
  others=$(q_app "SELECT IFNULL(GROUP_CONCAT(id ORDER BY id), '') FROM auth.realmlist WHERE id <> $REALM_ID") \
    || die 1 "cannot read auth.realmlist"
  if [ -n "$others" ]; then
    log "note: auth.realmlist also lists realm(s) $others, which this stack does not serve (shown offline); left unchanged"
  fi
}
