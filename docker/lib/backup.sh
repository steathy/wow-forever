#!/bin/bash
# Daily backups (design §7.1 backup-daemon, §10.2). Sourced after common, db and gate.

# next_run_in: seconds until the next BACKUP_TIME (local time of TZ)
next_run_in() {
  local now target
  now=$(date +%s)
  target=$(date -d "today $BACKUP_TIME" +%s)
  [ "$target" -le "$now" ] && target=$(date -d "tomorrow $BACKUP_TIME" +%s)
  echo $((target - now))
}

prune_daily() {
  find "$BACKUP_DIR/daily" -maxdepth 1 -type f -name 'daily-*.sql.gz' -mtime +"$((BACKUP_KEEP_DAYS - 1))" -delete 2>/dev/null
}

# daily_backup: one run; skips (0) unless the gate is open and the install is committed with nothing pending.
# DAILY_ARCHIVE is the archive this run wrote, empty when it skipped or failed.
daily_backup() {
  local archive
  DAILY_ARCHIVE=""
  if ! gate_open; then log "daily backup skipped: worldserver is not ready"; return 0; fi
  state_load
  if ! has install_complete || ! has deployed_version; then log "daily backup skipped: the first install has not finished"; return 0; fi
  if has pending_version; then log "daily backup skipped: the upgrade to ${STATE[pending_version]} has not finished"; return 0; fi
  archive="$BACKUP_DIR/daily/daily-${STATE[deployed_version]}-$(date +%Y%m%d-%H%M%S).sql.gz"
  # shellcheck disable=SC2086
  if dump_schemas "$archive" $DAILY_SCHEMAS; then
    log "daily backup written: $archive"
    DAILY_ARCHIVE=$archive
    prune_daily
  else
    log "ERROR: the daily backup failed; earlier archives are kept"
    return 1
  fi
}

# backup_now: one manual run (entrypoint backup-now); prints the archive it wrote, 1 when it wrote nothing
backup_now() {
  daily_backup || return 1
  [ -n "$DAILY_ARCHIVE" ] || { log "backup-now wrote no archive (reason above)"; return 1; }
  printf '%s\n' "$DAILY_ARCHIVE"
}

backup_daemon() {
  require_safe_password
  [[ "$BACKUP_TIME" =~ ^([01][0-9]|2[0-3]):[0-5][0-9]$ ]] || die 1 "BACKUP_TIME must be HH:MM, got '$BACKUP_TIME'"
  [[ "$BACKUP_KEEP_DAYS" =~ ^[1-9][0-9]*$ ]] || die 1 "BACKUP_KEEP_DAYS must be a positive number"
  trap 'exit 0' TERM INT
  log "daily backups at $BACKUP_TIME ($(date +%Z)), kept $BACKUP_KEEP_DAYS days, in $BACKUP_DIR/daily"
  while true; do
    sleep "$(next_run_in)" & wait $!
    daily_backup
    sleep 61 & wait $!
  done
}
