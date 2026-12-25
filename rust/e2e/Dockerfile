# Browser tests and reference tools. The code is mounted, so only dependency changes need a rebuild.
FROM node:26-trixie-slim

WORKDIR /e2e
COPY package.json package-lock.json ./
RUN npm ci --no-fund --no-audit \
 && npx playwright install --with-deps --only-shell chromium \
 && rm -rf /var/lib/apt/lists/* ~/.npm
