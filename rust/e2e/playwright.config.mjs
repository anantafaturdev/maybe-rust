import { defineConfig } from "@playwright/test";

// The tests change data, so they need a freshly started app and run one after another.
export default defineConfig({
  testDir: "tests",
  outputDir: "/tmp/results",
  workers: 1,
  timeout: 240_000, // some tests wait for background jobs, see JOBS in helpers.mjs
  expect: { timeout: 10_000 },
  reporter: [["list"]],
  use: {
    baseURL: process.env.BASE_URL,
    viewport: { width: 1400, height: 1400 },
    locale: "en-US",
    timezoneId: "Asia/Jakarta",
    actionTimeout: 10_000,
  },
});
