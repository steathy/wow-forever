#!/bin/bash
# wow-forever entrypoint: one image, one role per command (design §7.1).
set -u -o pipefail
umask 027
FOREVER_HOME=${FOREVER_HOME:-$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)}
# shellcheck source=docker/lib/common.sh
. "$FOREVER_HOME/lib/common.sh"
# shellcheck source=docker/lib/config.sh
. "$FOREVER_HOME/lib/config.sh"
# shellcheck source=docker/lib/db.sh
. "$FOREVER_HOME/lib/db.sh"
# shellcheck source=docker/lib/realm.sh
. "$FOREVER_HOME/lib/realm.sh"
# shellcheck source=docker/lib/start.sh
. "$FOREVER_HOME/lib/start.sh"
# shellcheck source=docker/lib/gate.sh
. "$FOREVER_HOME/lib/gate.sh"
# shellcheck source=docker/lib/backup.sh
. "$FOREVER_HOME/lib/backup.sh"
# -- libraries added by later tasks go above this line --

cmd=${1:-worldserver}
[ $# -gt 0 ] && shift
case "$cmd" in
  print-config)
    require_safe_password
    gen_worldserver
    gen_bnetserver
    echo "worldserver-cmd: $TC_ROOT/bin/worldserver ${WS_ARGS[*]}"
    echo "bnetserver-cmd: $TC_ROOT/bin/bnetserver ${BN_ARGS[*]}"
    ;;
  version)
    echo "$FOREVER_VERSION"
    ;;
  extract)
    exec "$FOREVER_HOME/extract.sh" "$@"
    ;;
  db-init)
    db_init
    ;;
  db-prepare)
    start_sequence 0
    ;;
  db-update-only)
    require_safe_password
    gen_worldserver
    wait_for 300 q_app "SELECT 1" || die 1 "the database is not reachable as $DB_USER within 5 minutes"
    cd "$TC_ROOT/bin" || die 1 "missing $TC_ROOT/bin"
    exec "$TC_ROOT/bin/worldserver" "${WS_ARGS[@]}" -u
    ;;
  worldserver)
    start_sequence 1
    rm -f "$LOGS_DIR/Server.log"
    exec "$TC_ROOT/bin/worldserver" "${WS_ARGS[@]}"
    ;;
  call)
    fn=${1:-}
    [ $# -gt 0 ] && shift
    case " $CALLABLE " in
      *" $fn "*) require_safe_password; "$fn" "$@" ;;
      *) die 1 "call: '$fn' is not callable" ;;
    esac
    ;;
  restore)
    [ $# -eq 1 ] || die 1 "usage: restore <archive>"
    require_safe_password
    restore_archive "$1"
    ;;
  bnetserver)
    require_safe_password
    gen_bnetserver
    if [ ! -f "$CERTS_DIR/forever.cert.pem" ] || [ ! -f "$CERTS_DIR/forever.key.pem" ]; then
      die 1 "missing $CERTS_DIR/forever.cert.pem or $CERTS_DIR/forever.key.pem (scripts/gen-certs.sh, README)"
    fi
    wait_for 300 q_app "SELECT 1" || die 1 "the database is not reachable as $DB_USER within 5 minutes"
    trap 'exit 0' TERM INT
    gate_wait
    trap - TERM INT
    exec "$TC_ROOT/bin/bnetserver" "${BN_ARGS[@]}"
    ;;
  backup-daemon)
    backup_daemon
    ;;
  backup-now)
    require_safe_password
    backup_now
    ;;
  # -- commands added by later tasks go above this line --
  *)
    exec "$cmd" "$@"
    ;;
esac
