// The one hook layer over the provider. Screens read and write through these hooks only: they
// never call the provider, never fetch, and never keep a copy of a row beyond what a hook gave.
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

import {
  providerError,
  type DataProvider,
  type Family,
  type ProviderError,
  type SessionUser,
  type Todo,
  type TodoList,
} from "./provider";
import { tokenStore } from "./token";

/** `starting`: a kept token is being checked; `out`: show the login; `in`: `user` is logged in. */
export type Phase = "starting" | "out" | "in";

interface SessionState {
  phase: Phase;
  user: SessionUser | null;
  /** Why the session is not `in`: an ended session, or a start that did not reach the service. */
  notice: ProviderError | null;
}

interface Data {
  provider: DataProvider;
  session: SessionState;
  /** Changes after every write and refresh: the reads run again. */
  version: number;
  /** Runs a call of the provider; an ended session shows the login. Throws a ProviderError. */
  run<T>(call: (provider: DataProvider) => Promise<T>): Promise<T>;
  changed(): void;
  login(username: string, password: string): Promise<void>;
  logout(): Promise<void>;
  start(): void;
}

const DataContext = createContext<Data | null>(null);

function useData(): Data {
  const data = useContext(DataContext);
  if (!data) throw new Error("no <DataRoot> above");
  return data;
}

/** Gives the provider to the hooks below it and owns the session. */
export function DataRoot({ provider, children }: { provider: DataProvider; children: ReactNode }) {
  const [session, setSession] = useState<SessionState>({ phase: "starting", user: null, notice: null });
  const [version, setVersion] = useState(0);
  const changed = useCallback(() => setVersion((v) => v + 1), []);

  const ended = useCallback((notice: ProviderError | null) => {
    tokenStore.clear();
    setSession({ phase: "out", user: null, notice });
  }, []);

  // At start: continue the session of a kept token.
  const start = useCallback(() => {
    const token = tokenStore.read();
    if (!token) {
      setSession({ phase: "out", user: null, notice: null });
      return;
    }
    setSession({ phase: "starting", user: null, notice: null });
    provider.resume(token).then(
      (user) => setSession({ phase: "in", user, notice: null }),
      (thrown) => {
        const error = providerError(thrown);
        if (error.kind === "Unauthorized") ended(null);
        // not reached: the token may still be good, so it is kept and the start can be retried
        else setSession({ phase: "starting", user: null, notice: error });
      },
    );
  }, [provider, ended]);

  const started = useRef(false);
  useEffect(() => {
    if (started.current) return;
    started.current = true;
    start();
  }, [start]);

  const run = useCallback(
    async <T,>(call: (provider: DataProvider) => Promise<T>): Promise<T> => {
      try {
        return await call(provider);
      } catch (thrown) {
        const error = providerError(thrown);
        if (error.kind === "Unauthorized") ended(error);
        throw error;
      }
    },
    [provider, ended],
  );

  const login = useCallback(
    async (username: string, password: string) => {
      let session;
      try {
        session = await provider.login(username, password);
      } catch (thrown) {
        throw providerError(thrown);
      }
      tokenStore.write(session.token);
      setSession({ phase: "in", user: session.user, notice: null });
      changed();
    },
    [provider, changed],
  );

  const logout = useCallback(async () => {
    // logged out here whatever the service answers
    ended(null);
    await provider.logout().catch(() => undefined);
  }, [provider, ended]);

  const data = useMemo(
    () => ({ provider, session, version, run, changed, login, logout, start }),
    [provider, session, version, run, changed, login, logout, start],
  );
  return <DataContext.Provider value={data}>{children}</DataContext.Provider>;
}

/** The session: who is logged in, and logging in and out. */
export function useSession() {
  const { session, login, logout, start } = useData();
  return { ...session, login, logout, retry: start };
}

export interface Read<T> {
  /** undefined until the first answer. */
  data: T | undefined;
  error: ProviderError | null;
}

/** Reads through the provider, again whenever `key` or the data changes. */
function useRead<T>(read: (provider: DataProvider) => Promise<T>, key: string): Read<T> {
  const { run, version, session } = useData();
  const loggedIn = session.phase === "in";
  const [state, setState] = useState<Read<T> & { key: string }>({ data: undefined, error: null, key });
  const latest = useRef(read);
  latest.current = read;
  useEffect(() => {
    // nothing is read before the session is there (a kept token is still being checked)
    if (!loggedIn) return;
    let current = true;
    run((provider) => latest.current(provider)).then(
      (data) => current && setState({ data, error: null, key }),
      (error: ProviderError) => current && setState({ data: undefined, error, key }),
    );
    return () => {
      current = false;
    };
  }, [run, version, key, loggedIn]);
  // rows read for another key are not this key's
  return state.key === key ? { data: state.data, error: state.error } : { data: undefined, error: null };
}

/** The user's families. */
export function useFamilies(): Read<Family[]> {
  return useRead((provider) => provider.families(), "families");
}

/** The lists of a family, with their `open_count`. */
export function useLists(familyId: bigint): Read<TodoList[]> {
  return useRead((provider) => provider.lists(familyId), `lists/${familyId}`);
}

/** The todos of a list. */
export function useTodos(listId: bigint): Read<Todo[]> {
  return useRead((provider) => provider.todos(listId), `todos/${listId}`);
}

/**
 * The writes. Each resolves when the service has answered and the reads have been told; each
 * rejects with a ProviderError, whose `message` is ready to show.
 */
export function useActions() {
  const { run, changed } = useData();
  return useMemo(() => {
    const write =
      <A extends unknown[], T>(call: (provider: DataProvider, ...args: A) => Promise<T>) =>
      async (...args: A): Promise<T> => {
        try {
          return await run((provider) => call(provider, ...args));
        } finally {
          // also after a failure: the provider may have learnt that a row is gone
          changed();
        }
      };
    return {
      addTodo: write((p, listId: bigint, title: string) => p.addTodo(listId, title)),
      setTodoDone: write((p, todoId: bigint, done: boolean) => p.setTodoDone(todoId, done)),
      renameTodo: write((p, todoId: bigint, title: string) => p.renameTodo(todoId, title)),
      deleteTodo: write((p, todoId: bigint) => p.deleteTodo(todoId)),
      /** Reads the user's data again from the service. */
      refresh: write((p) => p.refresh()),
    };
  }, [run, changed]);
}
