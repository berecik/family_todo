// The providers' own SDKs, each loaded from its provider only when somebody chooses that
// provider (and only a provider the service says is configured is offered). Each gives what the
// service verifies: an ID token asked with the hashed nonce (Google, Apple), or Facebook's access
// token. Nothing here keeps or logs a token.
//
// None of the three can be exercised without the owner's accounts at the providers: they are
// written to the providers' documentation and covered by tests only up to their boundary (what
// they are asked with, what is done with their answer). The end-to-end run signs in through the
// test provider below instead.

export interface SdkOptions {
  /** Our public id at the provider (from the service's /auth/config). */
  clientId: string;
  /** The SHA-256 of this sign-in's nonce: what the provider puts in its ID token. */
  nonce: string;
  /** The test provider only: who to be. */
  subject?: string;
}

/** Opens the provider's sign-in; its token, or null when the person closed it. */
export type Sdk = (options: SdkOptions) => Promise<string | null>;

export interface Sdks {
  google: Sdk;
  apple: Sdk;
  facebook: Sdk;
  test: Sdk;
}

export const sdkScripts = {
  google: "https://accounts.google.com/gsi/client",
  apple: "https://appleid.cdn-apple.com/appleauth/static/jsapi/appleid/1/en_US/appleid.auth.js",
  facebook: "https://connect.facebook.net/en_US/sdk.js",
} as const;

const loading = new Map<string, Promise<void>>();

/** Adds the script once; rejects when it does not load (blocked, offline, not allowed by the CSP). */
function load(src: string): Promise<void> {
  let script = loading.get(src);
  if (!script) {
    script = new Promise<void>((resolve, reject) => {
      const element = document.createElement("script");
      element.src = src;
      element.async = true;
      element.onload = () => resolve();
      element.onerror = () => {
        loading.delete(src);
        element.remove();
        reject(new Error(`could not load ${src}`));
      };
      document.head.append(element);
    });
    loading.set(src, script);
  }
  return script;
}

interface GoogleIdentity {
  accounts: {
    id: {
      initialize(options: {
        client_id: string;
        nonce: string;
        callback(response: { credential?: string }): void;
        auto_select: boolean;
        use_fedcm_for_prompt: boolean;
      }): void;
      prompt(moment?: (notification: { isNotDisplayed?(): boolean; isSkippedMoment?(): boolean }) => void): void;
    };
  };
}

interface AppleIdentity {
  auth: {
    init(options: { clientId: string; scope: string; redirectURI: string; nonce: string; usePopup: boolean }): void;
    signIn(): Promise<{ authorization?: { id_token?: string } }>;
  };
}

interface FacebookSdk {
  init(options: { appId: string; version: string; cookie: boolean; xfbml: boolean }): void;
  login(done: (response: { authResponse?: { accessToken?: string } | null }) => void, options: { scope: string }): void;
}

declare global {
  interface Window {
    google?: GoogleIdentity;
    AppleID?: AppleIdentity;
    FB?: FacebookSdk;
  }
}

/** Google Identity Services: the account chooser, opened by our button; an ID token. */
const google: Sdk = async ({ clientId, nonce }) => {
  await load(sdkScripts.google);
  const identity = window.google;
  if (!identity) throw new Error("Google Identity Services did not start");
  return new Promise<string | null>((resolve) => {
    identity.accounts.id.initialize({
      client_id: clientId,
      nonce,
      callback: (response) => resolve(response.credential ?? null),
      auto_select: false,
      use_fedcm_for_prompt: true,
    });
    identity.accounts.id.prompt((notification) => {
      if (notification.isNotDisplayed?.() || notification.isSkippedMoment?.()) resolve(null);
    });
  });
};

/** Sign in with Apple JS, in a popup; an ID token. */
const apple: Sdk = async ({ clientId, nonce }) => {
  await load(sdkScripts.apple);
  const identity = window.AppleID;
  if (!identity) throw new Error("Sign in with Apple JS did not start");
  identity.auth.init({
    clientId,
    scope: "name email",
    redirectURI: window.location.origin,
    nonce,
    usePopup: true,
  });
  try {
    const answer = await identity.auth.signIn();
    return answer.authorization?.id_token ?? null;
  } catch {
    // the person closed the popup (Apple rejects with `popup_closed_by_user`), or it failed
    return null;
  }
};

/** Facebook's JS SDK; an access token, which the service checks with Facebook's Graph. */
const facebook: Sdk = async ({ clientId }) => {
  await load(sdkScripts.facebook);
  const sdk = window.FB;
  if (!sdk) throw new Error("the Facebook SDK did not start");
  sdk.init({
    appId: clientId,
    version: import.meta.env.VITE_FACEBOOK_SDK_VERSION ?? "v21.0",
    cookie: false,
    xfbml: false,
  });
  return new Promise<string | null>((resolve) =>
    sdk.login((response) => resolve(response.authResponse?.accessToken ?? null), { scope: "public_profile,email" }),
  );
};

/**
 * The TEST identity provider (front/scripts/test-idp.mjs): only a test build has its address
 * (VITE_TEST_IDP_URL, which Vite writes in at build time), and only a test build of the service
 * takes its tokens.
 */
const test: Sdk = async ({ nonce, subject }) => {
  const url = import.meta.env.VITE_TEST_IDP_URL;
  if (!url) throw new Error("not a test build");
  const answer = await fetch(`${url}/token`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ sub: subject, nonce }),
  });
  if (!answer.ok) throw new Error("the test provider refused");
  return ((await answer.json()) as { id_token: string }).id_token;
};

export const sdks: Sdks = { google, apple, facebook, test };

/** Whether this build has the test provider: decided when it is built, never at run time. */
export const isTestBuild = Boolean(import.meta.env.VITE_TEST_IDP_URL);
