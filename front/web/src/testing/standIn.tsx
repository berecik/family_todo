// The unit tests' provider: the real one (the Rust provider in wasm-pack's nodejs build) on rows
// in memory (`Data.inMemory` of front/fixture.json), with what rows in memory cannot be given
// in front of it: the service's account side (sign-in, invitations: the app's own functions
// need a session's token, which rows in memory have not), the service's computed `open_count`
// (rows in memory keep the fixture's value), the defaults of a new todo (rows in memory apply
// none), and the faults of a network (offline, a late answer, a session ended elsewhere).
// Every read and write of the rows is the provider's own.
import { render } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import type { ReactNode } from "react";

import { AccountRoot } from "../account";
import { DataRoot } from "../generated/hooks";
import { Todo } from "../generated/models";
import type * as Bindings from "../wasm/family_todo_front";
import type {
  Data,
  DataSession,
  FamilyPeople,
  InvitationOffer,
  InvitationState,
  Joined,
  ProviderError,
  SessionUser,
  SignedIn,
  SignInConfig,
  SignInNonce,
} from "../provider";

// The nodejs build is a CommonJS module that reads its .wasm file from disk: Node loads it, not
// Vite (the tests run in front/web; under jsdom `import.meta.url` is no file address).
const here = join(process.cwd(), "src", "testing", "standIn.tsx");
const wasm = createRequire(here)("../wasm-node/family_todo_front.js") as typeof Bindings;
const FIXTURE = readFileSync(join(process.cwd(), "..", "fixture.json"), "utf8");

export const PASSWORD = "correct horse battery staple";
export const TOKEN = "token-1";
/** The link token of the stand-in's one good invitation, into "Smiths". */
export const LINK = "L".repeat(43);
/** The ID token the stand-in takes from any provider, with the nonce it gave. */
export const ID_TOKEN = "id-token-of-demo-mom";

export function failure(
  kind: ProviderError["kind"],
  message: string,
  more: Partial<ProviderError> = {},
): ProviderError {
  return { kind, message, retryAfterSecs: undefined, detail: message, code: undefined, sessionEnded: false, ...more };
}

const ENDED = () =>
  failure("Unauthorized", "Your session has ended. Please sign in again.", { sessionEnded: true });
const OFFLINE = () =>
  failure("Unavailable", "Can't reach the server. Nothing was changed; check your connection and try again.");

const user: SessionUser = { id: 1, username: "demo_mom", first_name: "Demo", last_name: "Mom" };
const stamp = "2026-12-01T10:00:00+00:00";

const none: SignInConfig = {
  google_configured: false,
  google_web_client_id: undefined,
  google_ios_client_id: undefined,
  apple_configured: false,
  apple_services_id: undefined,
  apple_bundle_id: undefined,
  facebook_configured: false,
  facebook_app_id: undefined,
  test_client_id: undefined,
  // the stand-in is a development service, as the demo: its users log in with a password
  password_login: true,
  any_configured: false,
  not_configured: ["Google", "Apple", "Facebook"],
};

export function configured(...providers: ("google" | "apple" | "facebook" | "test")[]): SignInConfig {
  const on = (p: string) => (providers as string[]).includes(p);
  return {
    ...none,
    google_configured: on("google"),
    google_web_client_id: on("google") ? "web.apps.example" : undefined,
    apple_configured: on("apple"),
    apple_services_id: on("apple") ? "org.example.todo.web" : undefined,
    facebook_configured: on("facebook"),
    facebook_app_id: on("facebook") ? "1234567890" : undefined,
    test_client_id: on("test") ? "family-todo-tests" : undefined,
    any_configured: providers.length > 0,
    not_configured: ["Google", "Apple", "Facebook"].filter((name) => !on(name.toLowerCase())),
  };
}

/** The data operations a fault reaches; any other property of a session is the provider's. */
const OPERATION = /^(list|get|count|insert|update|delete)[A-Z]/;

export class StandIn {
  /** The rows in memory: the provider's own `Data`, for a change "made elsewhere". */
  readonly memory: Data = wasm.Data.inMemory(FIXTURE);
  /** What the app is given: the provider, with the service's side in front of it. */
  readonly data: Data;
  /** The token the service takes; null: nobody is signed in, or the session ended elsewhere. */
  token: string | null = null;
  /** Set when the session ended elsewhere: the kept token is no longer taken. */
  endedElsewhere = false;
  config: SignInConfig = none;
  /** What `signInWith` was given, in order. */
  signIns: { provider: string; token: string; nonce: string | null | undefined }[] = [];
  canInvite = true;
  invitations_: InvitationState[] = [];
  /** Set to make the next call fail with it. */
  failNext: ProviderError | null = null;
  /** While set, the service is not reached: every call fails as the provider's does. */
  offline = false;
  /** Set to make leaving refused, as the service refuses a family's last organiser. */
  lastOrganiser = false;
  calls: string[] = [];
  /** What the good link offers. */
  offer: InvitationOffer = {
    offer_id: "1",
    family_name: "Smiths",
    invited_by: "Anna",
    question: "Join the family Smiths? Anna invited you.",
  };
  private pendingLink: string | null = null;
  private pendingOffer = "";
  private offers = 0;
  private linkUsed = false;
  private nonces = 0;
  private nextId = 100n;
  private held: { call: string; gate: Promise<ProviderError | undefined> } | null = null;

  constructor() {
    const memory = this.memory;
    const own: Partial<Record<keyof Data, unknown>> = {
      // the service takes its own token, and no other
      start: (token: string | undefined) => {
        if (token === TOKEN && !this.endedElsewhere) this.token = TOKEN;
        memory.start(token);
      },
      end: () => memory.end(),
      session: () => this.session(memory.session()),
      isCurrent: () => true,
      login: (username: string, password: string) => this.login(username, password),
      signInWith: (provider: string, token: string, nonce?: string) => this.signInWith(provider, token, nonce),
      signInConfig: () => this.answer("signInConfig", false, () => this.config),
      newNonce: (): SignInNonce => {
        this.nonces += 1;
        return { nonce: `nonce-${this.nonces}`, hashed: `hashed-nonce-${this.nonces}` };
      },
      declineInvitation: () => {
        this.calls.push("declineInvitation");
        this.wait(null);
      },
      hasPendingInvitation: () => this.hasPendingInvitation(),
    };
    this.data = new Proxy(memory, {
      get: (target, name, receiver) => (name in own ? own[name as keyof Data] : Reflect.get(target, name, receiver)),
    });
  }

  /**
   * Makes the next call whose name starts with `call` wait: it answers only on `release()`, or
   * fails with the error given to `release` (what a provider answers late).
   */
  hold(call: string): { release(error?: ProviderError): void } {
    let release!: (error?: ProviderError) => void;
    const gate = new Promise<ProviderError | undefined>((resolve) => (release = resolve));
    this.held = { call, gate };
    return { release };
  }

  private async answer<T>(call: string, needsSession: boolean, work: () => T | Promise<T>): Promise<T> {
    this.calls.push(call);
    await Promise.resolve();
    if (this.held && call.startsWith(this.held.call)) {
      const { gate } = this.held;
      this.held = null;
      const error = await gate;
      if (error) throw error;
    }
    if (this.offline) throw OFFLINE();
    if (this.failNext) {
      const error = this.failNext;
      this.failNext = null;
      throw error;
    }
    if (needsSession && this.token === null) throw ENDED();
    return work();
  }

  /** A session of the provider, with the service's side and the network in front of it. */
  private session(real: DataSession): DataSession {
    const own: Record<string, unknown> = {
      welcome: () => this.answer("welcome", true, () => this.welcome()),
      me: () => this.answer("me", true, () => user),
      logout: () =>
        this.answer("logout", false, () => {
          this.wait(null);
          this.token = null;
        }),
      openInvitation: (link: string) => this.openInvitation(link),
      acceptInvitation: (offerId: string) => this.answer(`acceptInvitation ${offerId}`, true, () => this.accept(offerId)),
      leaveFamily: (familyId: bigint) =>
        this.answer(`leaveFamily ${familyId}`, true, async () => {
          if (this.lastOrganiser) {
            throw failure(
              "Refused",
              "you are the last organiser of this family and cannot leave it: invite another parent first",
            );
          }
          await real.deleteFamily(familyId);
        }),
      people: (familyId: bigint) => this.answer(`people ${familyId}`, true, () => this.people()),
      invite: (familyId: bigint, email: string, role?: string) =>
        this.answer(`invite ${familyId} ${email} ${role ?? "-"}`, true, () => this.invite(familyId, email, role)),
      revokeInvitation: (familyId: bigint, id: bigint) =>
        this.answer(`revokeInvitation ${familyId} ${id}`, true, () => this.revoke(id)),
      // rows in memory apply no default: a new todo gets the service's (the title rule is the
      // provider's own, asked of the row to insert)
      addTodo: (listId: bigint, typed: string) =>
        this.answer(`addTodo ${listId} ${typed}`, true, async () => {
          const row = { list_id: listId, title: typed };
          const title = wasm.Data.newTodoCleanedTitle(row);
          const problem = wasm.Data.newTodoTitleProblem({ ...row, title });
          if (problem) throw failure("Refused", problem);
          return real.insertTodo({
            ...row,
            id: (this.nextId += 1n),
            title,
            done: false,
            created_by_id: user.id,
            created: stamp,
            updated: stamp,
          });
        }),
      // rows in memory keep the fixture's `open_count`: the service counts the open todos
      listTodoList: (query: string) =>
        this.answer(`listTodoList`, true, async () => {
          const lists = await real.listTodoList(query);
          for (const list of lists) {
            const open = Todo.objects.filter(Todo.fields.LIST_ID.exact(list.id), Todo.fields.DONE.exact(false));
            list.open_count = await real.countTodo(open.json());
          }
          return lists;
        }),
    };
    return new Proxy(real, {
      get: (target, name, receiver) => {
        if (typeof name === "string" && name in own) return own[name];
        const value = Reflect.get(target, name, receiver);
        if (typeof name !== "string" || !OPERATION.test(name) || typeof value !== "function") return value;
        return (...args: unknown[]) => {
          const change = name.startsWith("update") ? ` ${Object.entries(args[1] as object).map(([k, v]) => `${k}=${String(v)}`).join(",")}` : "";
          // the key, or the query
          const key = ` ${String(args[0])}`;
          return this.answer(`${name}${key}${change}`, true, () =>
            (value as (...a: unknown[]) => Promise<unknown>).apply(target, args),
          );
        };
      },
    });
  }

  private signed(): SignedIn {
    this.token = TOKEN;
    return { token: TOKEN, expires: "2027-01-14T10:00:00+00:00" };
  }

  login(username: string, password: string): Promise<SignedIn> {
    return this.answer("login", false, () => {
      if (username !== user.username || password !== PASSWORD) {
        throw failure("App", "That username and password don't match.", { code: "invalid_credentials" });
      }
      return this.signed();
    });
  }

  signInWith(provider: string, token: string, nonce?: string | null): Promise<SignedIn> {
    return this.answer(`signInWith ${provider}`, false, () => {
      this.signIns.push({ provider, token, nonce });
      // an ID token goes with the nonce of this sign-in; Facebook's access token goes alone
      const good = provider === "facebook" ? nonce == null : nonce === `nonce-${this.nonces}`;
      if (token !== ID_TOKEN || !good) {
        throw failure("App", "The sign-in was refused. Please try again.", { code: "sign_in_refused" });
      }
      return this.signed();
    });
  }

  /** The session just started: who it is, and the link that waited looked at, never accepted. */
  private welcome() {
    let offer: InvitationOffer | undefined;
    let invitation_error: string | undefined;
    if (this.pendingLink !== null) {
      try {
        offer = this.preview(this.pendingLink);
      } catch (error) {
        this.wait(null);
        invitation_error = (error as ProviderError).message;
      }
    }
    return { user, offer, invitation_error };
  }

  private refusal(): ProviderError {
    return failure("Refused", "this invitation link cannot be used: it was used already, was withdrawn, or has expired");
  }

  private preview(link: string): InvitationOffer {
    if (link !== LINK || this.linkUsed) throw this.refusal();
    return { ...this.offer, offer_id: this.pendingOffer };
  }

  /** As the provider: another link takes the place of the one that waits (with a new offer id). */
  private wait(link: string | null): void {
    this.pendingLink = link;
    this.pendingOffer = link === null ? "" : String((this.offers += 1));
  }

  openInvitation(link: string): Promise<InvitationOffer | undefined> {
    return this.answer("openInvitation", false, () => {
      this.wait(link);
      if (!this.token) return undefined;
      try {
        return this.preview(link);
      } catch (error) {
        this.wait(null);
        throw error;
      }
    });
  }

  private async accept(offerId: string): Promise<Joined> {
    const link = this.pendingLink;
    if (link === null || offerId !== this.pendingOffer) {
      throw failure("App", "This invitation is no longer the one shown. Open its link again.", {
        code: "not_the_offer_shown",
      });
    }
    this.wait(null);
    if (link !== LINK || this.linkUsed) throw this.refusal();
    this.linkUsed = true;
    await this.memory.session().insertFamily({ id: 2n, name: "Smiths" });
    return { family_id: 2n, family_name: "Smiths", role: "child", already_member: false, message: "You are now a member of Smiths." };
  }

  hasPendingInvitation(): boolean {
    return this.pendingLink !== null;
  }

  private people(): FamilyPeople {
    return {
      members: [
        { id: 3, username: "demo_kid", first_name: "Kid", last_name: "", role: "child" },
        { ...user, role: "parent" },
      ],
      can_invite: this.canInvite,
      invitations: this.canInvite ? this.invitations_ : [],
    };
  }

  invite(familyId: bigint, email: string, role?: string | null): FamilyPeople {
    if (!email.includes("@")) throw failure("Refused", "email: an email address, such as anna@example.org");
    const invitation = {
      id: (this.nextId += 1n),
      family_id: familyId,
      email: email.trim(),
      role: role ?? "child",
      invited_by_id: 1,
      created: stamp,
      expires: "2026-12-08T10:00:00+00:00",
      accepted_by_id: undefined,
      accepted_at: undefined,
      revoked_at: undefined,
      is_pending: true,
    };
    this.invitations_ = [{ invitation, is_open: true, accepted_by: undefined, status: "Open" }, ...this.invitations_];
    return this.people();
  }

  private revoke(id: bigint): FamilyPeople {
    this.invitations_ = this.invitations_.map((state) =>
      state.invitation.id === id
        ? { ...state, is_open: false, status: "Revoked", invitation: { ...state.invitation, is_pending: false, revoked_at: stamp } }
        : state,
    );
    return this.people();
  }
}

/** The app on `stand` (the page opened with `invitation`'s link, if given). */
export function renderApp(stand: StandIn, app: ReactNode, invitation: string | null = null) {
  render(
    <DataRoot data={stand.data}>
      <AccountRoot data={stand.data} invitation={invitation}>
        {app}
      </AccountRoot>
    </DataRoot>,
  );
  return { provider: stand, user: userEvent.setup() };
}
