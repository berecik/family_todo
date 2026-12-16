// A stand-in for the WebAssembly provider in the unit tests, typed by the generated types: when
// the Rust provider changes, this stops compiling.
import type {
  DataProvider,
  Family,
  FamilyPeople,
  InvitationOffer,
  InvitationState,
  Joined,
  ProviderError,
  Session,
  SessionUser,
  SignInConfig,
  SignInNonce,
  Todo,
  TodoList,
} from "../provider";

export const PASSWORD = "correct horse battery staple";
export const TOKEN = "token-1";

export function failure(kind: ProviderError["kind"], message: string): ProviderError {
  return { kind, message, retry_after_secs: undefined, detail: message };
}

const user: SessionUser = { id: 1, username: "demo_mom", first_name: "Demo", last_name: "Mom" };
const stamp = "2026-12-01T10:00:00+00:00";

function todo(id: bigint, list_id: bigint, title: string, done = false, extra: Partial<Todo> = {}): Todo {
  return {
    id,
    list_id,
    title,
    done,
    due: undefined,
    assigned_to_id: undefined,
    created_by_id: 1,
    created: stamp,
    updated: stamp,
    label: done ? `✓ ${title}` : title,
    is_assigned: false,
    ...extra,
  };
}

/** The link token of the stand-in's one good invitation, into "Smiths". */
export const LINK = "L".repeat(43);
/** The ID token the stand-in takes from any provider, with the nonce it gave. */
export const ID_TOKEN = "id-token-of-demo-mom";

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

export class FakeProvider implements DataProvider {
  token: string | null = null;
  config: SignInConfig = none;
  /** What `signInWith` was given, in order. */
  signIns: { provider: string; token: string; nonce: string | null | undefined }[] = [];
  private pendingLink: string | null = null;
  private nonces = 0;
  private linkUsed = false;
  canInvite = true;
  invitations_: InvitationState[] = [];
  /** Set to make the next call fail with it. */
  failNext: ProviderError | null = null;
  /** While set, the service is not reached: every call fails as the provider's does. */
  offline = false;
  calls: string[] = [];
  families_: Family[] = [{ id: 1n, name: "Demo family" }];
  lists_: Omit<TodoList, "open_count">[] = [
    { id: 11n, family_id: 1n, title: "Chores", created_by_id: 1, created: stamp },
    { id: 10n, family_id: 1n, title: "Groceries", created_by_id: 1, created: stamp },
  ];
  todos_: Todo[] = [
    todo(20n, 10n, "Milk"),
    todo(21n, 10n, "Bread", false, { due: "2026-12-24" }),
    todo(22n, 10n, "Apples", false, { assigned_to_id: 2, is_assigned: true }),
    todo(23n, 11n, "Take out the trash"),
  ];
  private nextId = 100n;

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

  private held: { call: string; gate: Promise<ProviderError | undefined> } | null = null;

  private async answer<T>(call: string, needsSession: boolean, work: () => T): Promise<T> {
    this.calls.push(call);
    await Promise.resolve();
    if (this.held && call.startsWith(this.held.call)) {
      const { gate } = this.held;
      this.held = null;
      const error = await gate;
      if (error) throw error;
    }
    if (this.offline) {
      throw failure("Unavailable", "Can't reach the server. Nothing was changed; check your connection and try again.");
    }
    if (this.failNext) {
      const error = this.failNext;
      this.failNext = null;
      throw error;
    }
    if (needsSession && !this.token) throw failure("Unauthorized", "Your session has ended. Please sign in again.");
    return work();
  }

  private find(todoId: bigint): Todo {
    const found = this.todos_.find((t) => t.id === todoId);
    if (!found) throw failure("NotFound", "This is no longer here. It may have been deleted on another device.");
    return found;
  }

  login(username: string, password: string): Promise<Session> {
    return this.answer("login", false, () => {
      if (username !== user.username || password !== PASSWORD) {
        throw failure("InvalidCredentials", "That username and password don't match.");
      }
      return this.session();
    });
  }

  /** The session of a login or sign-in: the link that waited is looked at, never accepted. */
  private session(): Session {
    // a session there was ends with this sign-in, and the link that waited in it too
    if (this.token) this.wait(null);
    this.token = TOKEN;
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
    return { token: TOKEN, expires: "2027-01-14T10:00:00+00:00", user, offer, invitation_error };
  }

  private refusal(): ProviderError {
    return failure("Refused", "this invitation link cannot be used: it was used already, was withdrawn, or has expired");
  }

  /** What the good link offers. */
  offer: InvitationOffer = {
    offer_id: "1",
    family_name: "Smiths",
    invited_by: "Anna",
    question: "Join the family Smiths? Anna invited you.",
  };

  private offers = 0;
  private pendingOffer = "";

  private preview(link: string): InvitationOffer {
    if (link !== LINK || this.linkUsed) throw this.refusal();
    return { ...this.offer, offer_id: this.pendingOffer };
  }

  /** As the provider: another link takes the place of the one that waits (with a new offer id). */
  private wait(link: string | null): void {
    this.pendingLink = link;
    this.pendingOffer = link === null ? "" : String((this.offers += 1));
  }

  private accept(link: string): Joined {
    if (link !== LINK || this.linkUsed) throw this.refusal();
    this.linkUsed = true;
    this.families_ = [...this.families_, { id: 2n, name: "Smiths" }];
    return {
      family_id: 2n,
      family_name: "Smiths",
      role: "child",
      already_member: false,
      message: "You are now a member of Smiths.",
    };
  }

  signInConfig(): Promise<SignInConfig> {
    return this.answer("signInConfig", false, () => this.config);
  }

  newNonce(): SignInNonce {
    this.nonces += 1;
    return { nonce: `nonce-${this.nonces}`, hashed: `hashed-nonce-${this.nonces}` };
  }

  signInWith(provider: string, token: string, nonce?: string | null): Promise<Session> {
    return this.answer(`signInWith ${provider}`, false, () => {
      this.signIns.push({ provider, token, nonce });
      // an ID token goes with the nonce of this sign-in; Facebook's access token goes alone
      const good = provider === "facebook" ? nonce == null : nonce === `nonce-${this.nonces}`;
      if (token !== ID_TOKEN || !good) throw failure("SignInRefused", "The sign-in was refused. Please try again.");
      return this.session();
    });
  }

  openInvitation(token: string): Promise<InvitationOffer | undefined> {
    return this.answer("openInvitation", false, () => {
      this.wait(token);
      if (!this.token) return undefined;
      try {
        return this.preview(token);
      } catch (error) {
        this.wait(null);
        throw error;
      }
    });
  }

  acceptInvitation(offer_id: string): Promise<Joined> {
    return this.answer(`acceptInvitation ${offer_id}`, true, () => {
      const link = this.pendingLink;
      if (link === null || offer_id !== this.pendingOffer) {
        throw failure("Refused", "This invitation is no longer the one shown. Open its link again.");
      }
      this.wait(null);
      return this.accept(link);
    });
  }

  declineInvitation(): void {
    this.calls.push("declineInvitation");
    this.wait(null);
  }

  /** Set to make leaving refused, as the service refuses a family's last organiser. */
  lastOrganiser = false;

  leaveFamily(family_id: bigint): Promise<void> {
    return this.answer(`leaveFamily ${family_id}`, true, () => {
      if (this.lastOrganiser) {
        throw failure("Refused", "you are the last organiser of this family and cannot leave it: invite another parent first");
      }
      this.families_ = this.families_.filter((f) => f.id !== family_id);
    });
  }

  hasPendingInvitation(): boolean {
    return this.pendingLink !== null;
  }

  private people_(): FamilyPeople {
    return {
      members: [
        { id: 3, username: "demo_kid", first_name: "Kid", last_name: "", role: "child" },
        { ...user, role: "parent" },
      ],
      can_invite: this.canInvite,
      invitations: this.canInvite ? this.invitations_ : [],
    };
  }

  people(family_id: bigint): Promise<FamilyPeople> {
    return this.answer(`people ${family_id}`, true, () => this.people_());
  }

  invite(family_id: bigint, email: string, role?: string | null): Promise<FamilyPeople> {
    return this.answer(`invite ${family_id} ${email} ${role ?? "-"}`, true, () => {
      if (!email.includes("@")) throw failure("Refused", "email: an email address, such as anna@example.org");
      const invitation = {
        id: this.nextId++,
        family_id,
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
      return this.people_();
    });
  }

  revokeInvitation(family_id: bigint, invitation_id: bigint): Promise<FamilyPeople> {
    return this.answer(`revokeInvitation ${family_id} ${invitation_id}`, true, () => {
      this.invitations_ = this.invitations_.map((state) =>
        state.invitation.id === invitation_id
          ? {
              ...state,
              is_open: false,
              status: "Revoked",
              invitation: { ...state.invitation, is_pending: false, revoked_at: stamp },
            }
          : state,
      );
      return this.people_();
    });
  }

  resume(token: string): Promise<SessionUser> {
    return this.answer("resume", false, () => {
      if (token !== TOKEN) throw failure("Unauthorized", "Your session has ended. Please sign in again.");
      this.token = token;
      return user;
    });
  }

  refresh(): Promise<SessionUser> {
    return this.answer("refresh", true, () => user);
  }

  logout(): Promise<void> {
    return this.answer("logout", false, () => {
      this.wait(null);
      this.token = null;
    });
  }

  families(): Promise<Family[]> {
    return this.answer("families", true, () => this.families_);
  }

  lists(family_id: bigint): Promise<TodoList[]> {
    return this.answer(`lists ${family_id}`, true, () =>
      this.lists_
        .filter((l) => l.family_id === family_id)
        .map((l) => ({
          ...l,
          open_count: BigInt(this.todos_.filter((t) => t.list_id === l.id && !t.done).length),
        })),
    );
  }

  todos(list_id: bigint): Promise<Todo[]> {
    return this.answer(`todos ${list_id}`, true, () =>
      this.todos_.filter((t) => t.list_id === list_id).sort((a, b) => Number(a.done) - Number(b.done)),
    );
  }

  addTodo(list_id: bigint, title: string): Promise<Todo> {
    return this.answer(`addTodo ${list_id} ${title}`, true, () => {
      const made = todo(this.nextId++, list_id, title.trim());
      this.todos_ = [...this.todos_, made];
      return made;
    });
  }

  setTodoDone(todo_id: bigint, done: boolean): Promise<Todo> {
    return this.answer(`setTodoDone ${todo_id} ${done}`, true, () => this.change(todo_id, { done }));
  }

  renameTodo(todo_id: bigint, title: string): Promise<Todo> {
    return this.answer(`renameTodo ${todo_id} ${title}`, true, () => this.change(todo_id, { title }));
  }

  deleteTodo(todo_id: bigint): Promise<void> {
    return this.answer(`deleteTodo ${todo_id}`, true, () => {
      this.find(todo_id);
      this.todos_ = this.todos_.filter((t) => t.id !== todo_id);
    });
  }

  private change(todoId: bigint, changes: Partial<Todo>): Todo {
    const next = { ...this.find(todoId), ...changes };
    next.label = next.done ? `✓ ${next.title}` : next.title;
    this.todos_ = this.todos_.map((t) => (t.id === todoId ? next : t));
    return next;
  }
}
