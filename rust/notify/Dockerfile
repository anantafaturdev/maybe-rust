# The tools that build the Android app, for arm64 and amd64 alike. Google's own build tools are only for amd64.
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    default-jdk-headless aapt apksigner zipalign zip unzip curl python3-fonttools python3-brotli ca-certificates \
 && rm -rf /var/lib/apt/lists/*
RUN curl -fsSL -o /tmp/platform.zip https://dl.google.com/android/repository/platform-34-ext7_r03.zip \
 && unzip -j /tmp/platform.zip '*/android.jar' -d /opt \
 && rm /tmp/platform.zip \
 && curl -fsSL -o /opt/r8.jar https://dl.google.com/dl/android/maven2/com/android/tools/r8/8.7.18/r8-8.7.18.jar
