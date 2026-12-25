# syntax=docker/dockerfile:1

# One small image with the whole app. See "Docker" in README.md.
#
# It can be built for amd64 and arm64 on either of them, without emulation: every step runs on the machine that
# builds, and the compiler makes a program for the other one.

# The stylesheet and scripts, which are the same on every processor.
FROM --platform=$BUILDPLATFORM node:26-trixie-slim AS assets
WORKDIR /app/assets
COPY assets/package.json assets/package-lock.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY assets ./
# Tailwind looks here for the classes that are used.
COPY templates ../templates
COPY src ../src
RUN node build.mjs /out

# Finds the right compiler settings and libraries for the other processor.
FROM --platform=$BUILDPLATFORM tonistiigi/xx:1.9.0 AS xx

# Alpine, because its C library can be built into the program. Then the program needs nothing from the image.
FROM --platform=$BUILDPLATFORM rust:1.100.1-alpine3.24 AS program
COPY --from=xx / /
RUN apk add --no-cache clang lld
WORKDIR /app
ARG TARGETPLATFORM
RUN xx-apk add --no-cache gcc musl-dev
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY templates templates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target,id=app-target-$TARGETPLATFORM \
    xx-cargo build --release --locked --bin app \
 && mkdir -p /out/data \
 && cp "target/$(xx-cargo --print-target-triple)/release/app" /out/app \
 && xx-verify --static /out/app

# No shell and no packages, only a user without rights, /tmp and certificates.
FROM gcr.io/distroless/static-debian13:nonroot
COPY --from=program /out/app /app
COPY --from=assets /out /assets
# A new volume takes over the owner of this folder.
COPY --from=program --chown=65532:65532 --chmod=700 /out/data /data
ENV DATABASE_PATH=/data/app.sqlite3 ASSETS_DIR=/assets
USER 65532:65532
VOLUME /data
EXPOSE 3000
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --start-interval=1s CMD ["/app", "health"]
ENTRYPOINT ["/app"]
CMD ["serve"]
