/// <reference types="vitest/config" />
import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin, type ProxyOptions } from "vite";

// The app asks the service at /api on its own origin (see src/provider.ts); the dev and preview
// servers pass that on to the Rust service (API_TARGET, default the one of `make run-api`).
// A service that is down answers 502, which the provider reads as "unavailable". The data (the
// models, through the service's data API) travels on a WebSocket, /api/ws: `ws` passes its
// upgrade on too. A web server in front of a deployment must do the same.
const api: Record<string, ProxyOptions> = {
  "/api": {
    target: process.env.API_TARGET ?? "http://127.0.0.1:8088",
    ws: true,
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
//
// Sign-in with a provider loads that provider's SDK from the provider. A build allows it only
// for the providers named in VITE_SIGN_IN_PROVIDERS (comma separated: google, apple, facebook),
// which the owner sets to the providers the service is configured for; for any other provider
// the policy stays closed and its button says that sign-in could not be opened. The addresses
// are the ones each provider documents for its SDK.
export const PROVIDER_SOURCES: Record<string, { script: string[]; connect: string[]; frame: string[]; style: string[] }> = {
  google: {
    script: ["https://accounts.google.com/gsi/client"],
    connect: ["https://accounts.google.com/gsi/"],
    frame: ["https://accounts.google.com/gsi/"],
    style: ["https://accounts.google.com/gsi/style"],
  },
  apple: {
    script: ["https://appleid.cdn-apple.com"],
    connect: ["https://appleid.apple.com"],
    frame: ["https://appleid.apple.com"],
    style: [],
  },
  facebook: {
    script: ["https://connect.facebook.net"],
    connect: ["https://www.facebook.com", "https://graph.facebook.com"],
    frame: ["https://www.facebook.com", "https://web.facebook.com", "https://staticxx.facebook.com"],
    style: [],
  },
};

export function policyFor(env: Record<string, string | undefined>): string {
  // a service elsewhere: its origin for the requests, and the same host for the data API's
  // WebSocket (on the page's own origin, 'self' covers both)
  const elsewhere = env.VITE_API_URL ? new URL(env.VITE_API_URL) : undefined;
  const api = elsewhere ? [elsewhere.origin, elsewhere.origin.replace(/^http/, "ws")] : [];
  // TEST BUILDS ONLY: the test identity provider of front/scripts/with-stack.sh, on this machine
  const testIdp = env.VITE_TEST_IDP_URL ? [new URL(env.VITE_TEST_IDP_URL).origin] : [];
  const names = (env.VITE_SIGN_IN_PROVIDERS ?? "")
    .split(",")
    .map((name) => name.trim().toLowerCase())
    .filter(Boolean);
  const unknown = names.filter((name) => !(name in PROVIDER_SOURCES));
  if (unknown.length > 0) {
    throw new Error(`VITE_SIGN_IN_PROVIDERS: unknown provider ${unknown.join(", ")} (google, apple, facebook)`);
  }
  const of = (kind: "script" | "connect" | "frame" | "style") => names.flatMap((name) => PROVIDER_SOURCES[name][kind]);
  const list = (sources: string[]) => sources.map((source) => ` ${source}`).join("");
  const frames = of("frame");
  return [
    "default-src 'self'",
    `script-src 'self' 'wasm-unsafe-eval'${list(of("script"))}`,
    `style-src 'self'${list(of("style"))}`,
    "img-src 'self' data:",
    `connect-src 'self'${list([...api, ...testIdp, ...of("connect")])}`,
    ...(frames.length > 0 ? [`frame-src${list(frames)}`] : []),
    "base-uri 'none'",
    "form-action 'none'",
    "object-src 'none'",
  ].join("; ");
}

function contentSecurityPolicy(): Plugin {
  const policy = policyFor(process.env);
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
