# Running and upgrading the Rust app

The Rust app is one container: the web server and the background jobs run in
the same process, and the database is a SQLite file in the data volume.

## Files

- `rust/app/compose.yaml` - the compose file, one `app` service and one volume.
- `rust/app/Dockerfile` - builds the image (distroless, static, about 29 MB).
- `rust/app/README.md` - every setting (SMTP, Gmail, Plaid, OpenAI, ...).

## Start

```bash
cd rust/app
cp .env.example .env      # fill in what you need; at least APP_DOMAIN and HTTPS behind a proxy
docker compose up -d --build
docker compose logs -f app
```

The app listens on `127.0.0.1:3000`. Put a reverse proxy in front for HTTPS.
For a try without a proxy set `HTTPS=false` and leave `APP_DOMAIN` unset.

The database file is `/data/app.sqlite3` inside the volume `app-data`.
The session key is `/data/app.sqlite3.secret` next to it. Without that file the
app makes a new one and everybody has to sign in again.

## Upgrade

1. **Back up first.** Use `rust/app/backup.sh` (see below) or copy the volume
   while the app is stopped.
2. `git pull` and `docker compose up -d --build` in `rust/app`.
3. Watch the log: `docker compose logs -f app`. Unfinished jobs are done again
   after a restart; a sync, import or export that was running starts over.
4. Check the health: `docker inspect --format '{{.State.Health.Status}}' maybe-rust`.

Downgrade is the same with an older image tag. The database keeps the same
format, so going back to the previous image needs only the old tag.

## Backup and restore

`rust/app/backup.sh` makes a consistent copy of the database while the app is
running, with SQLite `VACUUM INTO` (no downtime, no half-written pages):

```bash
./backup.sh /backups/maybe-$(date +%F).sqlite3
```

Restore: stop the app, copy the backup over `/data/app.sqlite3`, start again.

```bash
docker compose stop app
docker run --rm -v rust_app-data:/data -v /backups:/backups:ro \
  alpine cp /backups/maybe-2026-12-26.sqlite3 /data/app.sqlite3
docker compose start app
```

The `.secret` file is not in the backup: keep it somewhere safe or users must
sign in again after a restore.
