/// <reference types="vitest/config" />
import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin, type ProxyOptions } from "vite";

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

// The built app's Content-Security-Policy: scripts, styles and requests from its own origin only
// (and the service of VITE_API_URL when it is elsewhere); 'wasm-unsafe-eval' is what compiling
// the provider's WebAssembly needs. The token is readable by script (sessionStorage), so a
// script from anywhere else must not run. Not in the dev server, whose reload needs inline script.
function contentSecurityPolicy(): Plugin {
  const api = process.env.VITE_API_URL ? ` ${new URL(process.env.VITE_API_URL).origin}` : "";
  const policy = [
    "default-src 'self'",
    "script-src 'self' 'wasm-unsafe-eval'",
    "style-src 'self'",
    "img-src 'self' data:",
    `connect-src 'self'${api}`,
    "base-uri 'none'",
    "form-action 'none'",
    "object-src 'none'",
  ].join("; ");
  return {
    name: "family-todo-csp",
    apply: "build",
    transformIndexHtml: () => [
      { tag: "meta", attrs: { "http-equiv": "Content-Security-Policy", content: policy }, injectTo: "head-prepend" },
    ],
  };
}

export default defineConfig({
  plugins: [react(), contentSecurityPolicy()],
  server: { proxy: api },
  preview: { proxy: api },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["src/test-setup.ts"],
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
