import { useState, type FormEvent } from "react";

import { shown as visible } from "../account";
import { useCall, useQuery, useWrite } from "../generated/hooks";
import { Family } from "../generated/models";
import type { InvitationState, Member, ProviderError } from "../provider";

function memberName(member: Member): string {
  const name = `${member.first_name} ${member.last_name}`.trim();
  return name ? `${name} (${member.username})` : member.username;
}

function InviteForm({ familyId }: { familyId: bigint }) {
  const { call } = useWrite();
  const [email, setEmail] = useState("");
  const [role, setRole] = useState("child");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ProviderError | null>(null);
  const [sent, setSent] = useState<string | null>(null);

  async function submit(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError(null);
    setSent(null);
    try {
      await call((session) => session.invite(familyId, email, role));
      setSent(email.trim());
      setEmail("");
    } catch (thrown) {
      setError(visible(thrown));
    } finally {
      setBusy(false);
    }
  }

  return (
    <form className="card form" onSubmit={submit} aria-label="Invite">
      <label className="field">
        <span>Email address</span>
        {/* type text: the service decides what an address is, and says so in its words */}
        <input
          name="email"
          inputMode="email"
          autoCapitalize="none"
          spellCheck={false}
          required
          value={email}
          onChange={(e) => setEmail(e.target.value)}
        />
      </label>
      <label className="field">
        <span>Role</span>
        <select name="role" value={role} onChange={(e) => setRole(e.target.value)}>
          <option value="child">child</option>
          <option value="parent">parent (may invite others)</option>
        </select>
      </label>
      <div role="alert" className="alert-slot">
        {error && <p className="notice notice--error">{error.message}</p>}
      </div>
      {sent && (
        <p className="notice" role="status">
          An email with the link is on its way to {sent}. The link works once, for 7 days.
        </p>
      )}
      <button className="button button--primary" type="submit" disabled={busy}>
        {busy ? "Sending…" : "Send invitation"}
      </button>
    </form>
  );
}

function InvitationRow({ familyId, state }: { familyId: bigint; state: InvitationState }) {
  const { call } = useWrite();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ProviderError | null>(null);
  const { invitation } = state;

  async function revoke() {
    setBusy(true);
    setError(null);
    try {
      await call((session) => session.revokeInvitation(familyId, invitation.id));
    } catch (thrown) {
      setError(visible(thrown));
    } finally {
      setBusy(false);
    }
  }

  return (
    <li className="card row">
      <span className="row__title">{invitation.email}</span>
      <span className="chip">{invitation.role}</span>
      <span className={state.is_open ? "pill" : "pill pill--done"}>{state.status}</span>
      {state.is_open && (
        <button
          className="button button--quiet button--danger"
          onClick={() => void revoke()}
          disabled={busy}
          aria-label={`Revoke the invitation of ${invitation.email}`}
        >
          Revoke
        </button>
      )}
      {error && (
        <p role="alert" className="notice notice--error">
          {error.message}
        </p>
      )}
    </li>
  );
}

/** Leaving is the person's own to do, asked twice; the service refuses a family's last organiser. */
function Leave({ familyId, name }: { familyId: bigint; name: string }) {
  const { call } = useWrite();
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ProviderError | null>(null);

  async function leave() {
    setBusy(true);
    setError(null);
    try {
      await call((session) => session.leaveFamily(familyId));
      window.location.hash = "#/";
    } catch (thrown) {
      setError(visible(thrown));
      setBusy(false);
      setAsking(false);
    }
  }

  return (
    <section className="card form" aria-label="Leave family">
      {error && (
        <p role="alert" className="notice notice--error">
          {error.message}
        </p>
      )}
      {asking ? (
        <>
          <p>Leave {name}? You will no longer see its lists. To come back you need a new invitation.</p>
          <div className="offer__answers">
            <button className="button button--danger" disabled={busy} onClick={() => void leave()}>
              {busy ? "Leaving…" : "Yes, leave"}
            </button>
            <button className="button" disabled={busy} onClick={() => setAsking(false)}>
              Stay
            </button>
          </div>
        </>
      ) : (
        <button className="button button--quiet button--danger" onClick={() => setAsking(true)}>
          Leave family
        </button>
      )}
    </section>
  );
}

/** A family's members, and for an organiser its invitations: invite by email, revoke. */
export function People({ familyId }: { familyId: bigint }) {
  const people = useCall((session) => session.people(familyId), `people/${familyId}`);
  const families = useQuery(Family.objects);
  const family = families.rows?.find((f) => f.id === familyId);
  return (
    <main className="page">
      <a className="back" href="#/">
        All lists
      </a>
      <div className="heading">
        <h1 className="title">Members and invitations</h1>
      </div>
      {family && <p className="quiet">{family.name}</p>}
      <div role="alert" className="alert-slot">
        {people.error && <p className="notice notice--error">{people.error.message}</p>}
      </div>
      {people.value && (
        <>
          <h2 className="section" id="members">
            Members
          </h2>
          <ul className="stack" aria-labelledby="members">
            {people.value.members.map((member) => (
              <li key={member.id} className="card row">
                <span className="row__title">{memberName(member)}</span>
                <span className="chip">{member.role}</span>
              </li>
            ))}
          </ul>
          <h2 className="section" id="invitations">
            Invitations
          </h2>
          {people.value.can_invite ? (
            <>
              <InviteForm familyId={familyId} />
              {people.value.invitations.length === 0 ? (
                <p className="quiet card">No invitations yet.</p>
              ) : (
                <ul className="stack" aria-labelledby="invitations">
                  {people.value.invitations.map((state) => (
                    <InvitationRow key={String(state.invitation.id)} familyId={familyId} state={state} />
                  ))}
                </ul>
              )}
            </>
          ) : (
            <p className="quiet card">Only an organiser of the family invites.</p>
          )}
          <h2 className="section">You</h2>
          <Leave familyId={familyId} name={family?.name ?? "this family"} />
        </>
      )}
    </main>
  );
}
