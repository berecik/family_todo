/// <reference types="vitest/config" />
import react from "@vitejs/plugin-react";
import { defineConfig, type ProxyOptions } from "vite";

// The app asks the service at /api on its own origin (see src/provider.ts); the dev and preview
// servers pass that on to the Rust service (API_TARGET, default the one of `make run-api`).
// A service that is down answers 502, which the provider reads as "unavailable".
const api: Record<string, ProxyOptions> = {
  "/api": {
    target: process.env.API_TARGET ?? "http://127.0.0.1:8088",
    rewrite: (path) => path.replace(/^\/api/, ""),
    configure: (proxy) => {
      proxy.on("error", (_error, _request, response) => {
        if ("writeHead" in response && !response.headersSent) {
          response.writeHead(502).end();
        }
      });
    },
  },
};

export default defineConfig({
  plugins: [react()],
  server: { proxy: api },
  preview: { proxy: api },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["src/test-setup.ts"],
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
