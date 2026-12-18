#!/bin/bash
# Daily backups (design §7.1 backup-daemon, §10.2). Sourced after common, db and gate.

# next_run_in [now]: seconds from <now> (epoch seconds, default the current time) until the next BACKUP_TIME of the
# local time zone (TZ) strictly after it, at least 60. A day on which BACKUP_TIME does not exist (the DST gap, which
# GNU date rejects) is skipped. Days are stepped from noon, which every day has, so a 23- or 25-hour day neither
# skips nor repeats a date, and a time that exists twice (the fall-back hour) is run once.
next_run_in() {
  local now=${1:-} noon n day target
  [ -n "$now" ] || now=$(date +%s)
  noon=$(date -d "$(date -d "@$now" +%F) 12:00" +%s)
  for n in 0 1 2 3; do
    day=$(date -d "@$((noon + n * 86400))" +%F)
    target=$(date -d "$day $BACKUP_TIME" +%s 2>/dev/null) || continue
    if [ "$target" -gt "$now" ]; then
      if [ $((target - now)) -lt 60 ]; then echo 60; else echo $((target - now)); fi
      return 0
    fi
  done
  echo 86400   # unreachable for a valid HH:MM: no day lacks it twice in a row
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
    sleep "$(next_run_in "$(date +%s)")" & wait $!
    daily_backup
    sleep 61 & wait $!
  done
}
