import { useState, type FormEvent } from "react";

import { shown as visible, useSession } from "../hooks";
import type { ProviderError } from "../provider";

export function Login() {
  const session = useSession();
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ProviderError | null>(null);
  const shown = error ?? session.notice;

  async function submit(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await session.login(username, password);
    } catch (thrown) {
      setError(visible(thrown));
      setBusy(false);
    }
  }

  return (
    <main className="page page--narrow page--center">
      <h1 className="title">
        <span className="mark mark--large" aria-hidden="true" />
        Family Todo
      </h1>
      <p className="quiet">The lists your family shares.</p>
      <form className="card form" onSubmit={submit} aria-label="Sign in">
        <label className="field">
          <span>Username</span>
          <input
            name="username"
            autoComplete="username"
            autoCapitalize="none"
            spellCheck={false}
            required
            autoFocus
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
        <div role="alert" className="alert-slot">
          {shown && <p className="notice notice--error">{shown.message}</p>}
        </div>
        <button className="button button--primary" type="submit" disabled={busy}>
          {busy ? "Signing in…" : "Sign in"}
        </button>
      </form>
    </main>
  );
}
