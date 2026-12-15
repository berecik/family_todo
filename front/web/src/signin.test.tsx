import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { DataRoot } from "./hooks";
import { type Sdks, sdkScripts } from "./signin/sdk";
import { FakeProvider, ID_TOKEN, configured } from "./testing/fakeProvider";

/** The providers' SDKs, faked: each records what it was asked with and gives the test's token. */
function fakeSdks(token = ID_TOKEN) {
  const asked: Record<string, unknown>[] = [];
  const sdks: Sdks = {
    google: async (options) => (asked.push({ sdk: "google", ...options }), token),
    apple: async (options) => (asked.push({ sdk: "apple", ...options }), token),
    facebook: async (options) => (asked.push({ sdk: "facebook", ...options }), token),
    test: async (options) => (asked.push({ sdk: "test", ...options }), token),
  };
  return { sdks, asked };
}

function start(provider: FakeProvider, sdks: Sdks, testIdp = false) {
  render(
    <DataRoot provider={provider}>
      <App sdks={sdks} testIdp={testIdp} />
    </DataRoot>,
  );
  return userEvent.setup();
}

describe("the sign-in screen", () => {
  afterEach(() => vi.restoreAllMocks());

  it("with no provider configured shows the demo login and says what is not configured", async () => {
    const provider = new FakeProvider();
    start(provider, fakeSdks().sdks);
    expect(await screen.findByText("Not configured on this server: Google, Apple, Facebook.")).toBeInTheDocument();
    expect(screen.getByLabelText("Username")).toBeVisible();
    expect(screen.queryByRole("button", { name: /Continue with/ })).not.toBeInTheDocument();
    // and no SDK was loaded
    expect(document.querySelectorAll("script[src]")).toHaveLength(0);
  });

  it("shows no password form where the service keeps password login to staff", async () => {
    const provider = new FakeProvider();
    provider.config = { ...configured("google"), password_login: false };
    start(provider, fakeSdks().sdks);
    expect(await screen.findByRole("button", { name: "Continue with Google" })).toBeInTheDocument();
    expect(screen.queryByLabelText("Username")).not.toBeInTheDocument();
    expect(screen.queryByText("Sign in with a password")).not.toBeInTheDocument();
    document.body.innerHTML = "";

    // nothing at all configured: said, and still no form
    const none = new FakeProvider();
    none.config = { ...configured(), password_login: false };
    start(none, fakeSdks().sdks);
    expect(await screen.findByText("No way to sign in is configured on this server yet.")).toBeInTheDocument();
    expect(screen.queryByLabelText("Username")).not.toBeInTheDocument();
  });

  it("shows no password form when the service cannot be asked", async () => {
    const provider = new FakeProvider();
    provider.failNext = { kind: "Unavailable", message: "x", retry_after_secs: undefined, detail: "x" };
    start(provider, fakeSdks().sdks);
    expect(await screen.findByText(/Can't reach the server/)).toBeInTheDocument();
    expect(screen.queryByLabelText("Username")).not.toBeInTheDocument();
  });

  it("shows a button per configured provider and names the others", async () => {
    const provider = new FakeProvider();
    provider.config = configured("google", "facebook");
    start(provider, fakeSdks().sdks);
    expect(await screen.findByRole("button", { name: "Continue with Google" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Continue with Facebook" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Continue with Apple" })).not.toBeInTheDocument();
    expect(screen.getByText("Not configured on this server: Apple.")).toBeInTheDocument();
    // the password login stays for staff and demo users, out of the way
    expect(screen.getByText("Sign in with a password")).toBeInTheDocument();
  });

  it("gives the SDK the hashed nonce and the provider the token with the nonce itself", async () => {
    const provider = new FakeProvider();
    provider.config = configured("google", "apple", "facebook");
    const { sdks, asked } = fakeSdks();
    const user = start(provider, sdks);
    await user.click(await screen.findByRole("button", { name: "Continue with Apple" }));
    expect(await screen.findByRole("heading", { name: "Lists" })).toBeInTheDocument();
    expect(asked).toEqual([{ sdk: "apple", clientId: "org.example.todo.web", nonce: "hashed-nonce-1" }]);
    expect(provider.signIns).toEqual([{ provider: "apple", token: ID_TOKEN, nonce: "nonce-1" }]);

    await user.click(screen.getByRole("button", { name: "Sign out" }));
    await user.click(await screen.findByRole("button", { name: "Continue with Google" }));
    expect(await screen.findByRole("heading", { name: "Lists" })).toBeInTheDocument();
    expect(asked[1]).toEqual({ sdk: "google", clientId: "web.apps.example", nonce: "hashed-nonce-2" });
    expect(provider.signIns[1]).toEqual({ provider: "google", token: ID_TOKEN, nonce: "nonce-2" });

    // Facebook on the web gives an access token: it goes without a nonce
    await user.click(screen.getByRole("button", { name: "Sign out" }));
    await user.click(await screen.findByRole("button", { name: "Continue with Facebook" }));
    expect(await screen.findByRole("heading", { name: "Lists" })).toBeInTheDocument();
    expect(asked[2]).toEqual({ sdk: "facebook", clientId: "1234567890", nonce: "hashed-nonce-3" });
    expect(provider.signIns[2]).toEqual({ provider: "facebook", token: ID_TOKEN, nonce: undefined });
  });

  it("shows the provider's words when the service refuses, and nothing when the person closed the window", async () => {
    const provider = new FakeProvider();
    provider.config = configured("google");
    const refused = fakeSdks("a token the service does not take");
    const user = start(provider, {
      ...refused.sdks,
      google: async (options) => (options.nonce.endsWith("2") ? null : "a token the service does not take"),
    });
    await user.click(await screen.findByRole("button", { name: "Continue with Google" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The sign-in was refused. Please try again.");
    await user.click(screen.getByRole("button", { name: "Continue with Google" }));
    expect(screen.getByRole("button", { name: "Continue with Google" })).toBeEnabled();
    expect(provider.signIns).toHaveLength(1);
  });

  it("says so when a provider's SDK cannot be loaded", async () => {
    const provider = new FakeProvider();
    provider.config = configured("google");
    const user = start(provider, {
      ...fakeSdks().sdks,
      google: async () => {
        throw new Error("blocked");
      },
    });
    await user.click(await screen.findByRole("button", { name: "Continue with Google" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Sign-in with Google could not be opened.");
    expect(provider.signIns).toHaveLength(0);
  });

  it("has the test provider only in a test build that the service also runs as one", async () => {
    const provider = new FakeProvider();
    provider.config = configured("test");
    const { sdks, asked } = fakeSdks();
    // not a test build of the web app: no button, whatever the service says
    start(provider, sdks, false);
    await screen.findByLabelText("Username");
    expect(screen.queryByRole("button", { name: /test provider/ })).not.toBeInTheDocument();
    document.body.innerHTML = "";

    const user = start(provider, sdks, true);
    await user.type(await screen.findByLabelText("Test identity"), "guest-1");
    await user.click(screen.getByRole("button", { name: "Continue with the test provider" }));
    expect(await screen.findByRole("heading", { name: "Lists" })).toBeInTheDocument();
    expect(asked).toEqual([{ sdk: "test", clientId: "family-todo-tests", nonce: "hashed-nonce-1", subject: "guest-1" }]);
    expect(provider.signIns).toEqual([{ provider: "test", token: ID_TOKEN, nonce: "nonce-1" }]);
  });

  it("loads each SDK from its provider's own address, and only those", () => {
    expect(sdkScripts).toEqual({
      google: "https://accounts.google.com/gsi/client",
      apple: "https://appleid.cdn-apple.com/appleauth/static/jsapi/appleid/1/en_US/appleid.auth.js",
      facebook: "https://connect.facebook.net/en_US/sdk.js",
    });
  });
});
