# Weekly restore test

Backups you haven't restored are hopes, not backups (§15: weekly restore test).

**Automated:** `majnet-restore-test.timer` (bootstrap step 60) runs every
Sunday ~05:00 on each node: `restic check`, restore of the latest snapshot's
dumps, `integrity_check` on every SQLite copy, and the Postgres dump loaded
into a throwaway container and compared with the live database list. A failure
posts to the Discord alert webhook. Run it now: `systemctl start
majnet-restore-test`, then `journalctl -u majnet-restore-test`. The steps below
are the same by hand, and cover the engines the timer does not load-test.

```sh
ssh majnet@<node>
source /etc/majnet/restic.env

restic snapshots --tag majnet --host "$(hostname)" | tail -5          # 1. snapshots exist + recent
restic check                                      # 2. repository integrity

# 3. restore into a scratch dir
restic restore latest --tag majnet --host "$(hostname)" --target /tmp/restore-test --include /var/backups/majnet
cd /tmp/restore-test/var/backups/majnet
```

Then load each engine's dump into a throwaway container (formats per
`bootstrap/steps/60-backups.sh`); only test the engines the node runs.

## SQLite (`sqlite/<original path>`, sqlite3 .backup)

```sh
find sqlite -type f -exec sh -c 'echo "$1: $(sqlite3 "$1" "pragma integrity_check")"' _ {} \;
```

To restore one, stop the app and copy the file back over the original path.

## postgres (`postgres.sql`, pg_dumpall)

```sh
docker run -d --name restore-test -e POSTGRES_HOST_AUTH_METHOD=trust postgres:17
docker exec -i restore-test psql -U postgres < postgres.sql
docker exec restore-test psql -U postgres -lqt
docker exec restore-test psql -U postgres -d <project>_<app>_production -c 'select count(*) from <important_table>;'
docker rm -f restore-test
```

## mariadb (`mariadb.sql`, mariadb-dump --all-databases)

```sh
docker run -d --name restore-test -e MARIADB_ALLOW_EMPTY_ROOT_PASSWORD=1 mariadb:11
docker exec -i restore-test mariadb -uroot < mariadb.sql
docker exec restore-test mariadb -uroot -e 'show databases; select count(*) from <db>.<important_table>;'
docker rm -f restore-test
```

## mongodb (`mongodb.archive`, mongodump --archive)

```sh
docker run -d --name restore-test mongo:8      # throwaway: no auth
docker exec -i restore-test mongorestore --archive < mongodb.archive
docker exec restore-test mongosh --quiet --eval 'db.getMongo().getDBNames()'
docker exec restore-test mongosh --quiet <db> --eval 'db.<important_collection>.countDocuments()'
docker rm -f restore-test
```

## valkey (`valkey.rdb`, valkey-cli --rdb)

An RDB is loaded at startup from the data dir, not replayed through a client
— mount it as `dump.rdb` (append-only mode off, or the RDB is ignored):

```sh
cp valkey.rdb dump.rdb
docker run -d --name restore-test -v "$PWD/dump.rdb:/data/dump.rdb" valkey/valkey:8
docker exec restore-test valkey-cli dbsize        # > 0
docker exec restore-test valkey-cli --scan | head
docker rm -f restore-test
```

## Wrap up

```sh
rm -rf /tmp/restore-test
```

Record date + snapshot ID + result. If step 1 shows stale snapshots, check `systemctl status majnet-backup.timer` first — the most common failure is the timer silently never firing after a rebuild.
