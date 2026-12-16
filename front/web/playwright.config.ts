import { defineConfig, devices } from "@playwright/test";

// The end-to-end run: a headless browser on the TEST build of the app (dist-test/, built with
// the test identity provider's address; `npm run build:test`), against the real stack that
// front/scripts/with-stack.sh starts (`make front-e2e`). It gives FRONT_API_URL, DEMO_USER,
// DEMO_PASSWORD, TEST_IDP_URL and STACK_MAIL_DIR; the preview server passes /api on to that
// service. The port is the one the stack's invitation links name (FRONT_WEB_PORT).
const port = Number(process.env.FRONT_WEB_PORT ?? 5188);

export default defineConfig({
  testDir: "e2e",
  fullyParallel: false,
  workers: 1,
  forbidOnly: !!process.env.CI,
  reporter: [["list"]],
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    trace: "retain-on-failure",
  },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
  webServer: {
    command: `npm run preview -- --outDir dist-test --host 127.0.0.1 --port ${port} --strictPort`,
    url: `http://127.0.0.1:${port}`,
    reuseExistingServer: false,
    env: { API_TARGET: process.env.FRONT_API_URL ?? "" },
  },
});
