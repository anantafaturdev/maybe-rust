# Running and upgrading the Rust app

The Rust app is one container: the web server and the background jobs run in
the same process, and the database is a SQLite file in the data volume.

## Files

- `rust/app/compose.yaml` - the compose file, one `app` service and one volume.
- `rust/app/Dockerfile` - builds the image (distroless, static, about 29 MB).
- `rust/app/README.md` - every setting (SMTP, Gmail, OpenAI, Telegram, ...).

## Start

```bash
cd rust/app
nano .env                 # at least APP_DOMAIN (without https://) behind a proxy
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
2. `git pull`, then `docker compose pull && docker compose up -d` in `rust/app`.
   This downloads the image (amd64 or arm64) that GitHub published after the
   checks passed on `main`. While the package is private, run
   `docker login ghcr.io` first with a token that has only `read:packages`.
   To build on this machine instead: `docker compose up -d --build`.
3. Watch the log: `docker compose logs -f app`. Unfinished jobs are done again
   after a restart; a sync that was running starts over.
4. Check the health: `docker inspect --format '{{.State.Health.Status}}' maybe-rust`.

Downgrade is the same with an older image tag (every published image is also
tagged with its commit). The database keeps the same
format, so going back to the previous image needs only the old tag.

## Backup and restore

`rust/app/backup.sh` makes a new folder with a consistent copy of the database
(`app.sqlite3`), the session key (`app.sqlite3.secret`), uploaded files and the
Gmail rules, while the app runs:

```bash
cd rust/app
./backup.sh /backups/maybe-$(date +%F)
```

The settings in `.env` are not part of it. Keep a copy of them somewhere safe.

Restore into an empty volume, with the app stopped:

```bash
docker compose -p maybe-rust down          # keeps the old volume
docker volume rm maybe-rust_app-data       # deletes the current data: be sure
docker volume create maybe-rust_app-data
docker run --rm -v maybe-rust_app-data:/data -v /backups/maybe-2026-12-26:/backup:ro \
  alpine sh -c 'cp -R /backup/. /data/ && chown -R 65532:65532 /data'
docker compose -p maybe-rust up -d
```
