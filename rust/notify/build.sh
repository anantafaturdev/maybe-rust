#!/bin/sh
# Builds private/honest-notify.apk. The address and the token of the app are built into it, so keep it to yourself.
# They come from APP_DOMAIN and NOTIFY_TOKEN in ../app/.env.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
value() { sed -n "s/^$1=//p" "$here/../app/.env"; }
NOTIFY_URL="https://$(value APP_DOMAIN)/notifications"
NOTIFY_TOKEN=$(value NOTIFY_TOKEN)
export NOTIFY_URL NOTIFY_TOKEN
[ -n "$NOTIFY_TOKEN" ] || { echo "NOTIFY_TOKEN is not set in ../app/.env" >&2; exit 1; }
mkdir -p "$here/private"
chmod 700 "$here/private"
docker build -q -t honest-notify-build "$here" >/dev/null
docker run --rm -e NOTIFY_URL -e NOTIFY_TOKEN -v "$here:/app:ro" -v "$here/private:/private" \
    -v "$here/../app/assets/fonts/geist:/font:ro" honest-notify-build sh -euc '
    work=$(mktemp -d)
    mkdir -p $work/src $work/classes $work/dex
    cp -r /app/src/. $work/src
    printf "package dev.honestnotify;\nfinal class Config {\n    static final String URL = \"%s\";\n    static final String TOKEN = \"%s\";\n}\n" \
        "$NOTIFY_URL" "$NOTIFY_TOKEN" > $work/src/dev/honestnotify/Config.java
    # Android cannot read woff2, which is the same font in another wrapper.
    cp -r /app/res $work/res && mkdir $work/res/font
    python3 -c "import sys; from fontTools.ttLib import TTFont; f = TTFont(sys.argv[1]); f.flavor = None; f.save(sys.argv[2])" \
        "/font/Geist[wght].woff2" $work/res/font/geist.ttf
    aapt2 compile --dir $work/res -o $work/res.zip
    aapt2 link -o $work/app.apk -I /opt/android.jar --manifest /app/AndroidManifest.xml --java $work/src \
        --min-sdk-version 29 --target-sdk-version 34 --version-code 3 --version-name 3 $work/res.zip
    javac -source 8 -target 8 -Xlint:-options -cp /opt/android.jar -d $work/classes $(find $work/src -name "*.java")
    java -cp /opt/r8.jar com.android.tools.r8.D8 --release --min-api 29 --lib /opt/android.jar --output $work/dex \
        $(find $work/classes -name "*.class")
    cd $work/dex && zip -q $work/app.apk classes.dex
    # An update has to be signed with the same key, so it is kept.
    if [ ! -f /private/key.p12 ]; then
        head -c 24 /dev/urandom | base64 > /private/key.password
        keytool -genkeypair -keystore /private/key.p12 -storetype PKCS12 -storepass:file /private/key.password \
            -alias app -keyalg RSA -keysize 3072 -validity 10000 -dname CN=honest-notify
    fi
    zipalign -f 4 $work/app.apk $work/aligned.apk
    apksigner sign --ks /private/key.p12 --ks-pass file:/private/key.password --out /private/honest-notify.apk $work/aligned.apk
    apksigner verify /private/honest-notify.apk
    rm -f /private/honest-notify.apk.idsig
'
ls -l "$here/private/honest-notify.apk"
