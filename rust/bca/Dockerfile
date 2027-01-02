# Reads a BCA statement once and ends. See README.md.
#
# Build the Rust reader first, so the image can copy it without a Rust toolchain:
#   cargo build --release
#   docker build -t maybe-bca .
# The browser is Blood Browser, one file taken from its own image, and Playwright drives it without a browser of its own.
# Its version is fixed, because it sees the login of the bank.
FROM ghcr.io/context-dot-dev/blood-browser:0.1.14@sha256:12343a44e5bd7d149901e3797134084972164f31de98d83e900031ed81216e79 AS browser

FROM node:26-trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
 && npm install --prefix /opt/playwright --no-fund --no-audit playwright-core@1.66.1 && rm -rf /root/.npm
COPY --from=browser /usr/local/bin/blood-browser /usr/local/bin/blood-browser
ENV NODE_PATH=/opt/playwright/node_modules HOME=/tmp NODE_ENV=production
WORKDIR /bca
COPY . .
RUN mv /bca/target/release/bca_fetch /bca/bca_fetch && rm -rf /bca/target && chmod +x /bca/bca_fetch
USER 65532:65532
ENTRYPOINT ["node", "/bca/entry.cjs"]
