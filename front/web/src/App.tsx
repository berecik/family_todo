import { useSession } from "./hooks";
import { useRoute } from "./route";
import { Lists } from "./screens/Lists";
import { Login } from "./screens/Login";
import { People } from "./screens/People";
import { Todos } from "./screens/Todos";
import { isTestBuild, sdks as realSdks, type Sdks } from "./signin/sdk";

/**
 * `sdks` are the providers' sign-in SDKs (the tests give fakes); `testIdp` says whether this
 * build has the test provider (decided at build time).
 */
export function App({ sdks = realSdks, testIdp = isTestBuild }: { sdks?: Sdks; testIdp?: boolean }) {
  const session = useSession();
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
