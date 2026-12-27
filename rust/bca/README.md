# BCA statement reader

Signs in to the mobile site of BCA, reads the statement of the last 7 days, and leaves one JSON file for the app, which [adds what is new](../app/README.md#bca-statements). A small Chromium signs in once and hands the session cookies to the Rust reader `bca_fetch`, which fetches and checks the statement; both run in one container that starts, does this once and ends. It only reads: it never opens a page for payments.

## Set up

1. Build the image. The base is the image of the browser tests, because it has Playwright and only the small Chromium. The `Dockerfile` says how to use the official image instead.

   ```sh
   cargo build --release
   docker build -t maybe-e2e ../e2e   # once
   docker build -t maybe-bca .
   ```

2. Put the login into `/etc/maybe-bca.env`, outside of this repository, and keep it to root: `chmod 600 /etc/maybe-bca.env`.

   ```sh
   BCA_USER_ID=...
   BCA_PIN=...
   ```

3. Set `BCA_IMPORT_AFTER` for the app, and leave `BCA_DRY_RUN` on until its reports look right.

4. Try it with `./run.sh`, then add it to the cron of root, for 08:00 and 20:00 in Jakarta. If the machine is in that time zone (`timedatectl`):

   ```
   0 8,20 * * * /path/to/rust/bca/run.sh >>/var/log/maybe-bca.log 2>&1
   ```

   The cron of Debian and Ubuntu uses the time zone of the machine. In UTC it is `0 1,13 * * *`.

`ENV_FILE`, `STATE` and `VOLUME` in front of the command change where `run.sh` looks: `/etc/maybe-bca.env`, `/var/lib/maybe-bca` and `maybe-rust_app-data`. It needs Docker 26 or newer.

BCA allows one session at a time. The reader logs out when it is done. Do not use the site or the app of the bank with the same login while a run is still going. If the logout itself fails, BCA ends the session by itself after some minutes.

## After a refused login

**Nothing signs in again until you remove `/var/lib/maybe-bca/login.lock`.** BCA blocks a login after a few wrong PINs, so there is one attempt per run and none after a refused one. The lock is written before the login is sent and removed when it worked, so it also stays when nobody saw how the login ended, such as after a power failure. The bot tells about it once. Check the login yourself, then:

```sh
rm /var/lib/maybe-bca/login.lock
```

## What is safe

- The login is only in the environment of the container. It is in no file, message or log. What the site says in a dialog is reported without the user ID, the PIN and any number.
- The session cookies are kept in a private temporary file in the container and removed after the statement is read. The reader logs out after reading, including when the statement is refused, so the next login is not blocked.
- No page and no screenshot is saved.
- The container runs as user 65532 with at most 500 MiB, and sees only the folder `bca` of the data volume, not the database.
- A file has another name until it is complete.
- It fails instead of guessing: if a row or a balance cannot be read, if the opening balance and the rows do not add up to the closing one, or if a page is unfamiliar. The app checks the sum again. The report says at which step it failed.

## The file

```json
{"version":1,"made_at":"...","from":"2026-12-28","to":"2027-01-03","opening":"100000.00","closing":"85000.00",
 "rows":[{"date":"2027-01-02","amount":"15000.00","direction":"DB","description":"QR PAYMENT COFFEE"}]}
```

`date` is `null` while a row is pending. After a failure there is only `version`, `made_at` and `error`.

## Test

`./test.sh` builds the Rust reader, then runs the reader and `run.sh` against [an invented site](test/site.js) in throwaway containers. It does not open the site of the bank.
