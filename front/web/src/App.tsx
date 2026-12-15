import { useSession } from "./hooks";
import { useRoute } from "./route";
import { Lists } from "./screens/Lists";
import { Login } from "./screens/Login";
import { Todos } from "./screens/Todos";

export function App() {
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
    return <Login />;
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
      {route.screen === "todos" ? (
        <Todos key={String(route.listId)} familyId={route.familyId} listId={route.listId} />
      ) : (
        <Lists />
      )}
    </>
  );
}
