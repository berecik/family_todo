import { describe, expect, it } from "vitest";

import { readFileSync } from "node:fs";

import { policyFor } from "../vite.config";

describe("the page", () => {
  it("tells no other site where it came from (an invitation link's token is in the address)", () => {
    const html = readFileSync("index.html", "utf8");
    expect(html).toContain('<meta name="referrer" content="no-referrer" />');
    // before any script or style the page loads
    expect(html.indexOf('name="referrer"')).toBeLessThan(html.indexOf("<script"));
  });
});

describe("the built app's Content-Security-Policy", () => {
  it("is closed to every other origin by default", () => {
    const policy = policyFor({});
    expect(policy).toContain("script-src 'self' 'wasm-unsafe-eval';");
    expect(policy).toContain("connect-src 'self';");
    expect(policy).not.toContain("https://");
    expect(policy).not.toContain("frame-src");
  });

  it("opens to a provider's SDK only when the build names that provider", () => {
    const google = policyFor({ VITE_SIGN_IN_PROVIDERS: "google" });
    expect(google).toContain("script-src 'self' 'wasm-unsafe-eval' https://accounts.google.com/gsi/client;");
    expect(google).not.toContain("facebook");
    expect(google).not.toContain("apple");
    const all = policyFor({ VITE_SIGN_IN_PROVIDERS: "google, Apple,facebook" });
    for (const origin of ["https://appleid.cdn-apple.com", "https://connect.facebook.net"]) {
      expect(all).toContain(origin);
    }
    expect(() => policyFor({ VITE_SIGN_IN_PROVIDERS: "github" })).toThrow(/unknown provider github/);
  });

  it("lets a test build reach the test provider, and no other build", () => {
    expect(policyFor({ VITE_TEST_IDP_URL: "http://127.0.0.1:8189" })).toContain("connect-src 'self' http://127.0.0.1:8189;");
    expect(policyFor({})).not.toContain("127.0.0.1");
  });

  it("lets a service elsewhere be asked, and its data API's WebSocket be opened", () => {
    const policy = policyFor({ VITE_API_URL: "https://api.example.org/v1" });
    expect(policy).toContain("connect-src 'self' https://api.example.org wss://api.example.org;");
  });
});
