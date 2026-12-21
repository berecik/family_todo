import { useState, type FormEvent } from "react";

import { shown as visible, useAccount, useSignIn } from "../account";
import type { ProviderError, SignInConfig } from "../provider";
import type { Sdks } from "../signin/sdk";

type Name = "google" | "apple" | "facebook" | "test";

/** The providers this server is configured for, each with our public id at it. */
function offered(config: SignInConfig, testIdp: boolean): { name: Name; label: string; clientId: string }[] {
  const all: { name: Name; label: string; clientId: string | undefined }[] = [
    { name: "google", label: "Google", clientId: config.google_configured ? config.google_web_client_id : undefined },
    { name: "apple", label: "Apple", clientId: config.apple_configured ? config.apple_services_id : undefined },
    { name: "facebook", label: "Facebook", clientId: config.facebook_configured ? config.facebook_app_id : undefined },
    // only a test build shows it, and only a test build of the service is configured for it
    { name: "test", label: "the test provider", clientId: testIdp ? config.test_client_id : undefined },
  ];
  return all.flatMap((p) => (p.clientId ? [{ ...p, clientId: p.clientId }] : []));
}

function PasswordForm({ onError, focus }: { onError(error: ProviderError | null): void; focus: boolean }) {
  const session = useAccount();
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);

  async function submit(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    onError(null);
    try {
      await session.login(username, password);
    } catch (thrown) {
      onError(visible(thrown));
      setBusy(false);
    }
  }

  return (
    <form className="form" onSubmit={submit} aria-label="Sign in">
      <label className="field">
        <span>Username</span>
        <input
          name="username"
          autoComplete="username"
          autoCapitalize="none"
          spellCheck={false}
          required
          autoFocus={focus}
          value={username}
          onChange={(e) => setUsername(e.target.value)}
        />
      </label>
      <label className="field">
        <span>Password</span>
        <input
          name="password"
          type="password"
          autoComplete="current-password"
          required
          value={password}
          onChange={(e) => setPassword(e.target.value)}
        />
      </label>
      <button className="button button--primary" type="submit" disabled={busy}>
        {busy ? "Signing in…" : "Sign in"}
      </button>
    </form>
  );
}

export function Login({ sdks, testIdp }: { sdks: Sdks; testIdp: boolean }) {
  const session = useAccount();
  const signIn = useSignIn();
  const [busy, setBusy] = useState<Name | null>(null);
  const [subject, setSubject] = useState("");
  const [error, setError] = useState<{ message: string } | null>(null);
  const shown = error ?? session.notice;
  const providers = signIn.config ? offered(signIn.config, testIdp) : [];

  async function continueWith(provider: (typeof providers)[number]) {
    setBusy(provider.name);
    setError(null);
    try {
      let nonce, token;
      try {
        nonce = signIn.newNonce();
        const who = provider.name === "test" ? { subject: subject.trim() } : {};
        token = await sdks[provider.name]({ clientId: provider.clientId, nonce: nonce.hashed, ...who });
      } catch {
        // the provider's script did not load or start (blocked, offline, not allowed by this build)
        setError({ message: `Sign-in with ${provider.label} could not be opened.` });
        return;
      }
      if (token === null) return; // the person closed the provider's window
      // Facebook on the web gives an access token, which has no nonce; the others an ID token
      await session.signInWith(provider.name, token, provider.name === "facebook" ? undefined : nonce.nonce);
    } catch (thrown) {
      setError(visible(thrown));
    } finally {
      setBusy(null);
    }
  }

  return (
    <main className="page page--narrow page--center">
      <h1 className="title">
        <span className="mark mark--large" aria-hidden="true" />
        Family Todo
      </h1>
      <p className="quiet">The lists your family shares.</p>
      {session.invited && (
        <p className="notice" role="status">
          Sign in to accept your invitation.
        </p>
      )}
      <div className="card form">
        {providers.map((provider) => (
          <button
            key={provider.name}
            className="button button--provider"
            type="button"
            disabled={busy !== null || (provider.name === "test" && subject.trim() === "")}
            onClick={() => void continueWith(provider)}
          >
            Continue with {provider.label}
          </button>
        ))}
        {providers.some((p) => p.name === "test") && (
          <label className="field">
            <span>Test identity</span>
            <input value={subject} autoCapitalize="none" spellCheck={false} onChange={(e) => setSubject(e.target.value)} />
          </label>
        )}
        <div role="alert" className="alert-slot">
          {shown && <p className="notice notice--error">{shown.message}</p>}
        </div>
        {signIn.config && signIn.config.not_configured.length > 0 && (
          <p className="quiet small">Not configured on this server: {signIn.config.not_configured.join(", ")}.</p>
        )}
        {signIn.config === null && (
          <p className="notice notice--error" role="alert">
            Can't reach the server to ask how to sign in. Check your connection and reload.
          </p>
        )}
        {signIn.config?.password_login &&
          (providers.every((p) => p.name === "test") ? (
            // a development service (the demo) with no provider: the demo users' login
            <>
              <p className="quiet small">Demo users sign in with a password.</p>
              <PasswordForm onError={setError} focus />
            </>
          ) : (
            <details className="more">
              <summary>Sign in with a password</summary>
              <p className="quiet small">For the demo's users. Members sign in with a provider above.</p>
              <PasswordForm onError={setError} focus={false} />
            </details>
          ))}
        {signIn.config && !signIn.config.password_login && providers.length === 0 && (
          <p className="quiet small">No way to sign in is configured on this server yet.</p>
        )}
      </div>
    </main>
  );
}
