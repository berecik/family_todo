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
  type FamilyPeople,
  type InvitationOffer,
  type ProviderError,
  type Session,
  type SessionUser,
  type SignInConfig,
  type SignInNonce,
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
  /** An invitation link waits for the sign-in. */
  invited: boolean;
  /**
   * What the invitation link offers a signed-in person: the question to ask before anybody
   * joins. Answered with `acceptInvitation` or `declineInvitation`.
   */
  offer: InvitationOffer | null;
  /** What became of the invitation link, in the provider's words. */
  invitation: { text: string; refused: boolean } | null;
}

const OUT: SessionState = {
  phase: "out",
  user: null,
  notice: null,
  invited: false,
  offer: null,
  invitation: null,
};

interface Data {
  provider: DataProvider;
  session: SessionState;
  /** Changes after every write and refresh: the reads run again. */
  version: number;
  /** Runs a call of the provider; an ended session shows the login. Throws a ProviderError. */
  run<T>(call: (provider: DataProvider) => Promise<T>): Promise<T>;
  changed(): void;
  login(username: string, password: string): Promise<void>;
  signInWith(provider: string, token: string, nonce?: string): Promise<void>;
  acceptInvitation(offerId: string): Promise<void>;
  declineInvitation(): void;
  dismissInvitation(): void;
  logout(): Promise<void>;
  start(): void;
}

const DataContext = createContext<Data | null>(null);

function useData(): Data {
  const data = useContext(DataContext);
  if (!data) throw new Error("no <DataRoot> above");
  return data;
}

/**
 * Gives the provider to the hooks below it and owns the session. `invitation` is the token of
 * the invitation link the page was opened with (`takeLinkToken`), if it was.
 */
export function DataRoot({
  provider,
  invitation = null,
  children,
}: {
  provider: DataProvider;
  invitation?: string | null;
  children: ReactNode;
}) {
  const [session, setSession] = useState<SessionState>({ ...OUT, phase: "starting" });
  // The link's token until the provider has it: accepted at once by a signed-in user, kept by
  // the provider through the sign-in otherwise. Never put in state, storage or the address.
  const link = useRef(invitation);
  const [version, setVersion] = useState(0);
  const changed = useCallback(() => setVersion((v) => v + 1), []);

  // Counts the sessions of this page: it changes at every login and logout. An answer is acted
  // on only in the session it was asked in.
  const epoch = useRef(0);

  const ended = useCallback((notice: ProviderError | null) => {
    epoch.current += 1;
    tokenStore.clear();
    // the address of the list that was open is not the next user's
    if (window.location.hash !== "" && window.location.hash !== "#/") window.location.hash = "#/";
    // the provider forgot the link that waited in the session that ended: so does the page
    setSession({ ...OUT, notice });
  }, []);

  /**
   * Gives the link's token to the provider, once. Nobody joins by this: signed in, the provider
   * answers what the link offers (to ask the person); signed out, it keeps the token through
   * the sign-in.
   */
  const openLink = useCallback(async (): Promise<Pick<SessionState, "invited" | "offer" | "invitation">> => {
    const token = link.current;
    if (token === null) return { invited: provider.hasPendingInvitation(), offer: null, invitation: null };
    link.current = null;
    // what the page shows of a link opened before is not this link's: it goes first
    setSession((was) => ({ ...was, offer: null }));
    try {
      const offer = await provider.openInvitation(token);
      return { invited: offer === undefined, offer: offer ?? null, invitation: null };
    } catch (thrown) {
      const error = providerError(thrown);
      return { invited: false, offer: null, invitation: { text: error.message, refused: true } };
    }
  }, [provider]);

  // At start: continue the session of a kept token.
  const start = useCallback(() => {
    const token = tokenStore.read();
    const asked = (epoch.current += 1);
    // nobody is signed in: an invitation link waits (in the provider) for the sign-in
    const signedOut = () =>
      void openLink().then((link) => asked === epoch.current && setSession((was) => ({ ...was, ...link })));
    if (!token) {
      setSession(OUT);
      signedOut();
      return;
    }
    setSession({ ...OUT, phase: "starting" });
    provider.resume(token).then(
      async (user) => {
        // signed in: the person is asked what the link offers; nothing is accepted here
        const link = await openLink();
        if (asked !== epoch.current) return;
        setSession({ phase: "in", user, notice: null, ...link, invited: false });
      },
      (thrown) => {
        const error = providerError(thrown);
        if (asked !== epoch.current || error.kind === "Superseded") return;
        if (error.kind === "Unauthorized") {
          ended(null);
          signedOut();
        }
        // not reached: the token may still be good, so it is kept and the start can be retried
        else setSession({ ...OUT, phase: "starting", notice: error });
      },
    );
  }, [provider, ended, openLink]);

  const started = useRef(false);
  useEffect(() => {
    if (started.current) return;
    started.current = true;
    start();
  }, [start]);

  const run = useCallback(
    async <T,>(call: (provider: DataProvider) => Promise<T>): Promise<T> => {
      const asked = epoch.current;
      try {
        return await call(provider);
      } catch (thrown) {
        const error = providerError(thrown);
        // An answer of an earlier session (the provider says `Superseded`; or the session of
        // this page changed while it was on its way) says nothing about the session there is
        // now: no logout, no notice. It is passed on as `Superseded`, which nobody shows.
        if (error.kind === "Superseded" || asked !== epoch.current) {
          throw { ...error, kind: "Superseded" } satisfies ProviderError;
        }
        // only a refusal in the session it was asked in ends that session
        if (error.kind === "Unauthorized") ended(error);
        throw error;
      }
    },
    [provider, ended],
  );

  /** A login or a sign-in: the session it gives, with the fate of the link that waited. */
  const begin = useCallback(
    async (signIn: () => Promise<Session>) => {
      // a new session: what is still on its way was asked in the one before
      epoch.current += 1;
      let session;
      try {
        session = await signIn();
      } catch (thrown) {
        throw providerError(thrown);
      }
      tokenStore.write(session.token);
      // the link that waited: an offer to answer, or why it cannot be used. Nobody joined.
      const invitation = session.invitation_error ? { text: session.invitation_error, refused: true } : null;
      const offer = session.offer ?? null;
      setSession({ phase: "in", user: session.user, notice: null, invited: false, offer, invitation });
      changed();
    },
    [provider, changed],
  );

  const login = useCallback(
    (username: string, password: string) => begin(() => provider.login(username, password)),
    [provider, begin],
  );

  const signInWith = useCallback(
    (name: string, token: string, nonce?: string) => begin(() => provider.signInWith(name, token, nonce)),
    [provider, begin],
  );

  const dismissInvitation = useCallback(() => setSession((was) => ({ ...was, invitation: null })), []);

  /**
   * The person said yes to the offer shown (its id): now, and only now, they join, and only
   * the family that was on the screen. The provider refuses an id that is no longer the link
   * that waits.
   */
  const acceptInvitation = useCallback(async (offerId: string) => {
    const asked = epoch.current;
    let invitation;
    try {
      const joined = await provider.acceptInvitation(offerId);
      invitation = { text: joined.message, refused: false };
    } catch (thrown) {
      const error = providerError(thrown);
      if (error.kind === "Superseded") return;
      invitation = { text: error.message, refused: true };
    }
    if (asked !== epoch.current) return;
    setSession((was) => ({ ...was, offer: null, invitation }));
    changed();
  }, [provider, changed]);

  /** The person said no: the token is forgotten, the service is told nothing. */
  const declineInvitation = useCallback(() => {
    provider.declineInvitation();
    setSession((was) => ({ ...was, offer: null }));
  }, [provider]);

  const logout = useCallback(async () => {
    // logged out here whatever the service answers
    ended(null);
    await provider.logout().catch(() => undefined);
  }, [provider, ended]);

  const data = useMemo(
    () => ({
      provider,
      session,
      version,
      run,
      changed,
      login,
      signInWith,
      acceptInvitation,
      declineInvitation,
      dismissInvitation,
      logout,
      start,
    }),
    [
      provider,
      session,
      version,
      run,
      changed,
      login,
      signInWith,
      acceptInvitation,
      declineInvitation,
      dismissInvitation,
      logout,
      start,
    ],
  );
  return <DataContext.Provider value={data}>{children}</DataContext.Provider>;
}

/**
 * An error as a screen may show it: null for `Superseded` (an answer of an earlier session,
 * which is nobody's to see). Every screen passes what it caught through this.
 */
export function shown(thrown: unknown): ProviderError | null {
  const error = thrown as ProviderError;
  return error.kind === "Superseded" ? null : error;
}

/** The session: who is logged in, and logging in and out. */
export function useSession() {
  const { session, login, signInWith, acceptInvitation, declineInvitation, dismissInvitation, logout, start } =
    useData();
  return {
    ...session,
    login,
    signInWith,
    acceptInvitation,
    declineInvitation,
    dismissInvitation,
    logout,
    retry: start,
  };
}

/**
 * What the sign-in screen needs of the providers: which of them the service is configured for
 * (`undefined` until it has answered; `null` when it could not be asked), and a nonce for a
 * sign-in. The token a provider's SDK gives goes to `useSession().signInWith`.
 */
export function useSignIn(): { config: SignInConfig | null | undefined; newNonce(): SignInNonce } {
  const { provider } = useData();
  const [config, setConfig] = useState<SignInConfig | null | undefined>(undefined);
  useEffect(() => {
    let current = true;
    provider.signInConfig().then(
      (answered) => current && setConfig(answered),
      () => current && setConfig(null),
    );
    return () => {
      current = false;
    };
  }, [provider]);
  const newNonce = useCallback(() => provider.newNonce(), [provider]);
  return { config, newNonce };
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
      // a dropped answer of an earlier session changes nothing of what is shown; and when the
      // service was not reached, what was read before stays on the screen beside the error (the
      // provider keeps no rows: they are the service's)
      (error: ProviderError) =>
        current &&
        error.kind !== "Superseded" &&
        setState((before) => ({
          data: error.kind === "Unavailable" && before.key === key ? before.data : undefined,
          error,
          key,
        })),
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

/** A family's members, whether the user may invite, and (an organiser's) its invitations. */
export function usePeople(familyId: bigint): Read<FamilyPeople> {
  return useRead((provider) => provider.people(familyId), `people/${familyId}`);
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
      invite: write((p, familyId: bigint, email: string, role: string) => p.invite(familyId, email, role)),
      revokeInvitation: write((p, familyId: bigint, id: bigint) => p.revokeInvitation(familyId, id)),
      leaveFamily: write((p, familyId: bigint) => p.leaveFamily(familyId)),
      /** Reads the user's data again from the service. */
      refresh: write((p) => p.refresh()),
    };
  }, [run, changed]);
}
