# Reads a BCA statement once and ends. See README.md.
#
# Build the Rust reader first, so the image can copy it without a Rust toolchain:
#   cargo build --release
#   docker build -t maybe-bca .
# The base is the image of the browser tests, because it has Playwright and only the small Chromium. The `Dockerfile`
# says how to use the official image instead. As this machine has it already, this one adds a few KiB to it. The
# official image is about twice as large, because it has three browsers. To use that one, with Playwright added to it:
#   printf 'FROM mcr.microsoft.com/playwright:vX.Y.Z-noble\nWORKDIR /e2e\nRUN npm i @playwright/test@X.Y.Z' | docker build -t playwright-base -
#   docker build --build-arg BASE=playwright-base --build-arg BROWSERS=/ms-playwright -t maybe-bca .
ARG BASE=maybe-e2e
FROM ${BASE}
ARG BROWSERS=/root/.cache/ms-playwright
ENV PLAYWRIGHT_BROWSERS_PATH=${BROWSERS} NODE_PATH=/e2e/node_modules HOME=/tmp NODE_ENV=production
# The browser is in the home of root, and this runs as the user of the app.
RUN chmod a+x /root /root/.cache 2>/dev/null || true
WORKDIR /bca
COPY . .
RUN mv /bca/target/release/bca_fetch /bca/bca_fetch && rm -rf /bca/target && chmod +x /bca/bca_fetch
USER 65532:65532
ENTRYPOINT ["node", "/bca/entry.cjs"]
