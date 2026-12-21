import { useState } from "react";

import { useAccount } from "./account";
import { useRoute } from "./route";
import { Lists } from "./screens/Lists";
import { Login } from "./screens/Login";
import { People } from "./screens/People";
import { Todos } from "./screens/Todos";
import { isTestBuild, sdks as realSdks, type Sdks } from "./signin/sdk";

/** The question an invitation link asks: nobody joins before "Join" is pressed. */
function Offer() {
  const session = useAccount();
  const [busy, setBusy] = useState(false);
  const offer = session.offer;
  if (!offer) return null;
  return (
    <div className="page page--flush">
      <section className="card form" role="dialog" aria-label="Invitation">
        {/* the family's and the inviter's names are text somebody typed: shown as text, here,
            to the person who decides */}
        <p className="offer__question">{offer.question}</p>
        <div className="offer__answers">
          <button
            className="button button--primary"
            disabled={busy}
            onClick={() => {
              setBusy(true);
              // the yes is for the offer on the screen, by its id
              void session.acceptInvitation(offer.offer_id).finally(() => setBusy(false));
            }}
          >
            {busy ? "Joining…" : "Join"}
          </button>
          <button className="button" disabled={busy} onClick={session.declineInvitation}>
            Not now
          </button>
        </div>
      </section>
    </div>
  );
}

/**
 * `sdks` are the providers' sign-in SDKs (the tests give fakes); `testIdp` says whether this
 * build has the test provider (decided at build time).
 */
export function App({ sdks = realSdks, testIdp = isTestBuild }: { sdks?: Sdks; testIdp?: boolean }) {
  const session = useAccount();
  const route = useRoute();

  if (session.phase === "starting") {
    return (
      <main className="page page--narrow page--center">
        {session.notice ? (
          <>
            <p role="alert" className="notice notice--error">
              {session.notice.message}
            </p>
            <button className="button" onClick={session.retry}>
              Try again
            </button>
          </>
        ) : (
          <p className="quiet" role="status">
            Opening Family Todo…
          </p>
        )}
      </main>
    );
  }
  if (session.phase === "out" || !session.user) {
    return <Login sdks={sdks} testIdp={testIdp} />;
  }
  const { user } = session;
  return (
    <>
      <header className="bar">
        <a className="bar__brand" href="#/">
          <span className="mark" aria-hidden="true" />
          Family Todo
        </a>
        <span className="bar__user">{user.first_name || user.username}</span>
        <button className="button button--quiet" onClick={() => void session.logout()}>
          Sign out
        </button>
      </header>
      {session.offer && <Offer />}
      {session.invitation && (
        <div className="page page--flush">
          <p role={session.invitation.refused ? "alert" : "status"} className={session.invitation.refused ? "notice notice--error notice--row" : "notice notice--row"}>
            <span>{session.invitation.text}</span>
            <button className="button button--quiet" onClick={session.dismissInvitation}>
              Dismiss
            </button>
          </p>
        </div>
      )}
      {route.screen === "todos" ? (
        <Todos key={String(route.listId)} familyId={route.familyId} listId={route.listId} />
      ) : route.screen === "people" ? (
        <People key={String(route.familyId)} familyId={route.familyId} />
      ) : (
        <Lists />
      )}
    </>
  );
}
