# Reads a BCA statement once and ends. See README.md.
#
# The image of the browser tests in ../e2e has Playwright and only the small Chromium without a window. As this machine
# has it already, this one adds a few KiB to it. The official image is about twice as large, because it has three
# browsers. To use that one, with Playwright added to it:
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
USER 65532:65532
ENTRYPOINT ["node", "/bca/scrape.js"]
