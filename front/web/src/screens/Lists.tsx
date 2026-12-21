import { useState } from "react";

import { shown as visible } from "../account";
import { useQuery, useWrite } from "../generated/hooks";
import { Family, TodoList } from "../generated/models";
import type { FamilyView, ProviderError } from "../provider";
import { peopleHref, todosHref } from "../route";

/** `open_count` as the screens say it (the number is the provider's, from Django's member). */
export function openText(openCount: bigint): string {
  return openCount === 0n ? "All done" : `${openCount} open`;
}

function FamilyLists({ family }: { family: FamilyView }) {
  const { rows: lists, error } = useQuery(TodoList.objects.filter(TodoList.fields.FAMILY_ID.exact(family.id)));
  return (
    <section aria-labelledby={`family-${family.id}`}>
      <div className="heading heading--section">
        <h2 id={`family-${family.id}`} className="section">
          {family.name}
        </h2>
        <a className="back" href={peopleHref(family.id)} aria-label={`Members and invitations of ${family.name}`}>
          Members and invitations
        </a>
      </div>
      {error && (
        <p role="alert" className="notice notice--error">
          {error.message}
        </p>
      )}
      {lists?.length === 0 && <p className="quiet card">No lists yet. A parent can add one in the admin.</p>}
      <ul className="stack">
        {lists?.map((list) => (
          <li key={String(list.id)}>
            <a className="card row row--link" href={todosHref(family.id, list.id)}>
              <span className="row__title">{list.title}</span>{" "}
              <span className={list.open_count === 0n ? "pill pill--done" : "pill"}>{openText(list.open_count)}</span>
            </a>
          </li>
        ))}
      </ul>
    </section>
  );
}

export function Lists() {
  const families = useQuery(Family.objects);
  const { call } = useWrite();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ProviderError | null>(null);

  async function reload() {
    setBusy(true);
    setError(null);
    try {
      // a write of nothing: every read runs again (and the service is asked who is signed in)
      await call((session) => session.me());
    } catch (thrown) {
      setError(visible(thrown));
    } finally {
      setBusy(false);
    }
  }

  const shown = error ?? families.error;
  return (
    <main className="page">
      <div className="heading">
        <h1 className="title">Lists</h1>
        <button className="button button--quiet" onClick={() => void reload()} disabled={busy}>
          {busy ? "Refreshing…" : "Refresh"}
        </button>
      </div>
      <div role="alert" className="alert-slot">
        {shown && <p className="notice notice--error">{shown.message}</p>}
      </div>
      {families.rows?.length === 0 && (
        <p className="quiet card">
          You are not in a family yet. Ask an organiser of your family to invite you: the invitation's link brings
          you in.
        </p>
      )}
      {families.rows?.map((family) => (
        <FamilyLists key={String(family.id)} family={family} />
      ))}
    </main>
  );
}
