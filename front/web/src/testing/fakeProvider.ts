// A stand-in for the WebAssembly provider in the unit tests, typed by the generated types: when
// the Rust provider changes, this stops compiling.
import type { DataProvider, Family, ProviderError, Session, SessionUser, Todo, TodoList } from "../provider";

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

export class FakeProvider implements DataProvider {
  token: string | null = null;
  /** Set to make the next call fail with it. */
  failNext: ProviderError | null = null;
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
      this.token = TOKEN;
      return { token: TOKEN, expires: "2027-01-14T10:00:00+00:00", user };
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
