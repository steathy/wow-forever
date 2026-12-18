#!/bin/bash
# wow-forever entrypoint: one image, one role per command (design §7.1).
set -u -o pipefail
umask 027
FOREVER_HOME=${FOREVER_HOME:-$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)}
# shellcheck source=docker/lib/common.sh
. "$FOREVER_HOME/lib/common.sh"
# shellcheck source=docker/lib/config.sh
. "$FOREVER_HOME/lib/config.sh"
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
  # -- commands added by later tasks go above this line --
  *)
    exec "$cmd" "$@"
    ;;
esac
