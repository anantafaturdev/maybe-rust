# Honest Notify

A small Android app for the Honest card, which sends no email. It reads the notifications of the Honest app (`com.honestbank.android`) and of no other, and sends them to `POST /notifications` of the finance app. See "Card notifications" in [`rust/app`](../app/README.md).

Android gives an app with notification access all notifications. This one looks at the package name first and drops every other one.

## Build

Set `APP_DOMAIN` and `NOTIFY_TOKEN` in `../app/.env`, then run `./build.sh`. It needs only Docker, also on arm64. The result is `private/honest-notify.apk`.

The APK contains the token, so do not share it. With the token somebody can add transactions, but read nothing. `private/` also holds the signing key, which is needed to install an update over the old app. Neither is in git.

## Install

1. Copy the APK to the phone and open it. Samsung's Auto Blocker has to be off for this.
2. Open Honest Notify and tap **Allow notification access**. If Android says "Restricted setting", open Settings > Apps > Honest Notify, tap the three dots, then **Allow restricted settings**.
3. In Settings > Battery > Background usage limits, add it to **Never sleeping apps**.
4. Tap **Send a test**. The activity has to say "Your server answered".

If the phone refuses the file with "App not installed", use `adb install honest-notify.apk` from a computer.

## If it does not send

What could not be sent waits on the phone and is tried again. "Stopped by the Cloudflare login" means that Cloudflare Access wants a sign-in: add an application for the path `/notifications` with a Bypass policy for everyone. The token still protects it. "Blocked by Cloudflare" means a challenge: Security > Analytics > Events says which feature did it. A custom rule with the action Skip works for all of them but Bot Fight Mode, which can only be switched off.
