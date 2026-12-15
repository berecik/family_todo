import { describe, expect, it } from "vitest";

import { policyFor } from "../vite.config";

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
});
