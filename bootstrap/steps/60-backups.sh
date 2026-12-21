# 60-backups — nightly DB dumps → restic → offsite (design doc §15).
# Needs /etc/majnet/restic.env with RESTIC_REPOSITORY, RESTIC_PASSWORD and
# any backend creds. Optional BACKUP_DISCORD_WEBHOOK: a failed run posts there
# (the same webhook the reconciler alerts to; a node that is down is already
# alerted by the reconciler). Skipped entirely when the file is absent.

if [[ ! -f /etc/majnet/restic.env ]]; then
  warn "no /etc/majnet/restic.env — skipping backup setup (phase-5 wiring)"
  return 0
fi

install_stdin /usr/local/bin/majnet-backup 0755 <<'EOF'
#!/usr/bin/env bash
# Nightly: dump every majnet DB engine present on this node, then restic.
set -euo pipefail
shopt -s nullglob
source /etc/majnet/restic.env
alert() {
  [[ -n "${BACKUP_DISCORD_WEBHOOK:-}" ]] || return 0
  curl -fsS -m 10 --retry 3 -H 'Content-Type: application/json' \
    -d "{\"content\":\"🔴 Backup failed on **$(hostname)** — \`journalctl -u majnet-backup\`\"}" \
    "$BACKUP_DISCORD_WEBHOOK" >/dev/null || true
}
# Status for the reconciler's host probe (dashboard + stale-backup alert):
# last-success.json is restic's JSON summary, last-failure is a timestamp
# marker; the probe reads each file's mtime.
STATUS_DIR=/var/lib/majnet-backup
mkdir -p "$STATUS_DIR"
trap 'touch "$STATUS_DIR/last-failure"; alert' ERR
restic cat config &>/dev/null || restic init
DUMP_DIR=/var/backups/majnet
mkdir -p "$DUMP_DIR"
chmod 0700 "$DUMP_DIR"
rm -f "$DUMP_DIR"/*.gz  # pre-dedup format

if docker container inspect majnet-postgres &>/dev/null; then
  docker exec majnet-postgres pg_dumpall -U postgres > "$DUMP_DIR/postgres.sql"
fi
if docker container inspect majnet-mariadb &>/dev/null; then
  docker exec majnet-mariadb sh -c 'mariadb-dump -uroot -p"$MARIADB_ROOT_PASSWORD" --all-databases' > "$DUMP_DIR/mariadb.sql"
fi
if docker container inspect majnet-mongodb &>/dev/null; then
  docker exec majnet-mongodb sh -c 'mongodump -u root -p "$(cat /run/secrets/mongodb-root)" --authenticationDatabase admin --archive' > "$DUMP_DIR/mongodb.archive"
fi
if docker container inspect majnet-valkey &>/dev/null; then
  docker exec majnet-valkey sh -c 'valkey-cli -a "$(cat /run/secrets/valkey-root)" --no-auth-warning --rdb /dev/stdout' > "$DUMP_DIR/valkey.rdb"
fi

# SQLite files (vaultwarden, Grafana, bot/reconciler state, …): a plain copy
# of a file the app is writing can land torn, so take each through SQLite's
# online backup into $DUMP_DIR/sqlite/<original path>. Restore from that copy.
rm -rf "$DUMP_DIR/sqlite"
roots=(/var/lib/majnet-* /var/lib/docker/volumes/majnet-*/_data)
while IFS= read -r -d '' f; do
  [[ "$(head -c 15 "$f")" == "SQLite format 3" ]] || continue
  mkdir -p "$DUMP_DIR/sqlite$(dirname "$f")"
  sqlite3 -cmd '.timeout 30000' "$f" ".backup '$DUMP_DIR/sqlite$f'"
done < <((( ${#roots[@]} )) && find "${roots[@]}" -type f \( -name '*.db' -o -name '*.sqlite' -o -name '*.sqlite3' \) -print0)

# Dumps + platform state (age keys, PKI, bot/reconciler SQLite) + app volumes
# + per-project Tailscale state. Engine data volumes (postgres-data, …) are
# skipped: the dumps cover them. Loki/Tempo telemetry is skipped: it is large
# (GBs) and regenerates. Dumps stay uncompressed so restic dedups night to
# night; restic compresses them itself.
# ponytail: other app files are still copied live (no app quiesce) — add a
# per-app pre-backup hook if an app keeps state outside SQLite/the DB engines.
restic backup "$DUMP_DIR" /etc/majnet /var/lib/majnet-* \
  /var/lib/docker/volumes/majnet-*/_data /var/lib/docker/volumes/proj-*-ts-state/_data \
  --exclude '/var/lib/docker/volumes/*-loki-*/_data' --exclude '/var/lib/docker/volumes/*-tempo-*/_data' \
  --tag majnet --host "$(hostname)" --json | tail -n1 > "$STATUS_DIR/summary.tmp"
# Group by host+tags, not restic's default host+paths: the path list changes
# whenever an app volume comes or goes, and each old path set would otherwise
# form its own group that retention never ages out.
KEEP=(--tag majnet --host "$(hostname)" --group-by "host,tags"
  --keep-last 1 --keep-daily 14 --keep-weekly 8 --keep-monthly 6)
restic forget "${KEEP[@]}" --prune
mv "$STATUS_DIR/summary.tmp" "$STATUS_DIR/last-success.json"
# The full snapshot list + repo size, for the dashboard Backups tab. Written
# here because only the node holds the repo credentials; the reconciler just
# reads the files.
restic snapshots --json --tag majnet --host "$(hostname)" > "$STATUS_DIR/snapshots.tmp"
mv "$STATUS_DIR/snapshots.tmp" "$STATUS_DIR/snapshots.json"
restic stats --json --mode raw-data > "$STATUS_DIR/stats.tmp"
mv "$STATUS_DIR/stats.tmp" "$STATUS_DIR/stats.json"
# Why each snapshot is kept (latest / daily / weekly / monthly): the same
# policy as a dry run, so the dashboard labels match what restic keeps.
restic forget "${KEEP[@]}" --dry-run --json > "$STATUS_DIR/retention.tmp"
mv "$STATUS_DIR/retention.tmp" "$STATUS_DIR/retention.json"
EOF

install_stdin /etc/systemd/system/majnet-backup.service 0644 <<'EOF'
[Unit]
Description=MajNet nightly backup (dumps + restic)
[Service]
Type=oneshot
ExecStart=/usr/local/bin/majnet-backup
EOF

install_stdin /etc/systemd/system/majnet-backup.timer 0644 <<'EOF'
[Unit]
Description=MajNet nightly backup
[Timer]
OnCalendar=*-*-* 03:30:00
RandomizedDelaySec=15m
Persistent=true
[Install]
WantedBy=timers.target
EOF

systemctl daemon-reload
systemctl enable --now majnet-backup.timer
reset_changed
