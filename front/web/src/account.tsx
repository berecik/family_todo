// Who is signed in, over the generated session (`useSession` of ./generated/hooks): the sign-in
// and its token kept for the tab, the person's name, and the invitation link's question. What
// is data is read and written through the generated hooks in the screens; nothing here keeps a
// row. (django_orm_bridge 0.7 moves sign-in and invitations into the library.)
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { providerError, useSession, useWrite } from "./generated/hooks";
import type { Data, InvitationOffer, ProviderError, Session, SessionUser, SignedIn, SignInConfig } from "./provider";
import { tokenStore } from "./token";

/** `starting`: a kept token is being checked; `out`: show the sign-in; `in`: `user` is signed in. */
export type Phase = "starting" | "out" | "in";

interface Account {
  user: SessionUser | null;
  /** A start that did not reach the service (the token is kept: try again). */
  notice: ProviderError | null;
  /** An invitation link waits for the sign-in. */
  invited: boolean;
  /** What the invitation link offers a signed-in person: asked before anybody joins. */
  offer: InvitationOffer | null;
  /** What became of the invitation link, in the provider's words. */
  invitation: { text: string; refused: boolean } | null;
}

const NOBODY: Account = { user: null, notice: null, invited: false, offer: null, invitation: null };

/**
 * An error as a screen may show it: null for `Superseded` (an answer of an earlier session,
 * which is nobody's to see). Every screen passes what it caught through this.
 */
export function shown(thrown: unknown): ProviderError | null {
  const error = providerError(thrown);
  return error.kind === "Superseded" ? null : error;
}

function useAccountState(data: Data, link: string | null) {
  const session = useSession();
  const { call } = useWrite();
  const [account, setAccount] = useState<Account>(NOBODY);
  // the link's token until the provider has it; never in state, storage or the address
  const waiting = useRef(link);
  const phase = useRef(session.phase);
  // counts the sessions begun and ended here: an answer of an earlier one is nobody's to show
  const epoch = useRef(0);

  /**
   * Gives the link's token to the provider, once: signed in, what it offers; signed out, kept.
   * It is asked like any call of the session, so the service's end of the session (a 401) ends it.
   */
  const openLink = useCallback(async (): Promise<Partial<Account>> => {
    const token = waiting.current;
    if (token === null) return { invited: data.hasPendingInvitation() };
    waiting.current = null;
    try {
      const offer = await call((s) => s.openInvitation(token));
      return { invited: offer === undefined, offer: offer ?? null };
    } catch (thrown) {
      const error = shown(thrown);
      return error ? { invitation: { text: error.message, refused: true } } : {};
    }
  }, [data, call]);

  /** The session just started: who it is, and the question of the link that waited. */
  const welcome = useCallback(async () => {
    const mine = (epoch.current += 1);
    let welcomed: Session;
    try {
      welcomed = await call((s) => s.welcome());
    } catch (thrown) {
      const error = shown(thrown);
      // not reached: the token may still be good, so it is kept and the start can be retried
      if (error && !error.sessionEnded) setAccount((was) => ({ ...was, notice: error }));
      return;
    }
    const linked = await openLink();
    // the session was ended or another began while the link was asked: not this one's to show
    if (mine !== epoch.current) return;
    const invitation = welcomed.invitation_error ? { text: welcomed.invitation_error, refused: true } : null;
    setAccount({ ...NOBODY, user: welcomed.user, offer: welcomed.offer ?? null, invitation, ...linked, invited: false });
  }, [call, openLink]);

  // At start: the session of a kept token, else nobody (and the link waits for the sign-in).
  const started = useRef(false);
  useEffect(() => {
    if (started.current) return;
    started.current = true;
    const token = tokenStore.read();
    if (token) {
      session.start(token);
      void welcome();
    } else {
      session.end();
      void openLink().then((linked) => setAccount((was) => ({ ...was, ...linked })));
    }
  }, [session, welcome, openLink]);

  // The session ended (here, or the service ended it): its token and its screens go.
  useEffect(() => {
    if (phase.current === "in" && session.phase !== "in") epoch.current += 1;
    if (phase.current === "in" && session.phase === "out") {
      tokenStore.clear();
      // the address of the list that was open is not the next user's
      if (window.location.hash !== "" && window.location.hash !== "#/") window.location.hash = "#/";
      setAccount(NOBODY);
    }
    phase.current = session.phase;
  }, [session.phase]);

  const signIn = useCallback(
    async (signed: Promise<SignedIn>) => {
      let token;
      try {
        token = (await signed).token;
      } catch (thrown) {
        throw providerError(thrown);
      }
      tokenStore.write(token);
      session.start(token);
      await welcome();
    },
    [session, welcome],
  );

  const acceptInvitation = useCallback(
    async (offerId: string) => {
      let invitation;
      try {
        const joined = await call((s) => s.acceptInvitation(offerId));
        invitation = { text: joined.message, refused: false };
      } catch (thrown) {
        const error = shown(thrown);
        if (!error) return;
        invitation = { text: error.message, refused: true };
      }
      setAccount((was) => ({ ...was, offer: null, invitation }));
    },
    [call],
  );

  const actions = useMemo(
    () => ({
      login: (username: string, password: string) => signIn(data.login(username, password)),
      signInWith: (provider: string, token: string, nonce?: string) => signIn(data.signInWith(provider, token, nonce)),
      acceptInvitation,
      /** The person said no: the token is forgotten, the service is told nothing. */
      declineInvitation: () => {
        data.declineInvitation();
        setAccount((was) => ({ ...was, offer: null }));
      },
      dismissInvitation: () => setAccount((was) => ({ ...was, invitation: null })),
      /** Signed out here at once, whatever the service answers. */
      logout: async () => {
        const ended = data.session();
        session.end();
        await ended.logout().catch(() => undefined);
      },
      retry: () => {
        setAccount((was) => ({ ...was, notice: null }));
        void welcome();
      },
    }),
    [data, session, signIn, acceptInvitation, welcome],
  );

  const shownPhase: Phase =
    session.phase === "out" ? "out" : session.phase === "in" && account.user ? "in" : "starting";
  return {
    ...account,
    phase: shownPhase,
    notice: session.phase === "out" ? session.notice : account.notice,
    ...actions,
  };
}

const AccountContext = createContext<ReturnType<typeof useAccountState> | null>(null);
const DataContext = createContext<Data | null>(null);

/**
 * Inside the generated `<DataRoot data={data}>`: who is signed in. `invitation` is the token of
 * the invitation link the page was opened with (`takeLinkToken`), if it was.
 */
export function AccountRoot({ data, invitation = null, children }: { data: Data; invitation?: string | null; children: ReactNode }) {
  const account = useAccountState(data, invitation);
  return (
    <DataContext.Provider value={data}>
      <AccountContext.Provider value={account}>{children}</AccountContext.Provider>
    </DataContext.Provider>
  );
}

/** Who is signed in, and signing in and out. */
export function useAccount() {
  const account = useContext(AccountContext);
  if (account === null) throw new Error("no <AccountRoot> above");
  return account;
}

/**
 * What the sign-in screen needs of the providers: which of them the service is configured for
 * (`undefined` until it has answered; `null` when it could not be asked), and a nonce for a
 * sign-in. The token a provider's SDK gives goes to `useAccount().signInWith`.
 */
export function useSignIn(): { config: SignInConfig | null | undefined; newNonce: Data["newNonce"] } {
  const data = useContext(DataContext);
  if (data === null) throw new Error("no <AccountRoot> above");
  const [config, setConfig] = useState<SignInConfig | null | undefined>(undefined);
  useEffect(() => {
    let current = true;
    data.signInConfig().then(
      (answered) => current && setConfig(answered),
      () => current && setConfig(null),
    );
    return () => {
      current = false;
    };
  }, [data]);
  const newNonce = useCallback(() => data.newNonce(), [data]);
  return { config, newNonce };
}
