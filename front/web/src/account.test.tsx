import { act, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { describe, expect, it } from "vitest";

import { AccountRoot, useAccount } from "./account";
import { DataRoot, useQuery, useWrite } from "./generated/hooks";
import { Todo, TodoList } from "./generated/models";
import { LINK, PASSWORD, StandIn, TOKEN, failure } from "./testing/standIn";
import { tokenStore } from "./token";

// The session as the app holds it (`useAccount`, over the generated `useSession`), and the
// generated reads and writes the screens use, on the stand-in.
const LISTS = TodoList.objects.filter(TodoList.fields.FAMILY_ID.exact(1n));
const TODOS = Todo.objects.filter(Todo.fields.LIST_ID.exact(10n));

function useScreen() {
  const write = useWrite();
  return {
    session: useAccount(),
    lists: useQuery(LISTS),
    todos: useQuery(TODOS),
    actions: {
      setTodoDone: (id: bigint, done: boolean) => write.update(Todo, id, { done }),
      addTodo: (listId: bigint, title: string) => write.call((session) => session.addTodo(listId, title)),
      refresh: () => write.call((session) => session.me()),
    },
  };
}

function setup(provider = new StandIn(), invitation: string | null = null) {
  const wrapper = ({ children }: { children: ReactNode }) => (
    <DataRoot data={provider.data}>
      <AccountRoot data={provider.data} invitation={invitation}>{children}</AccountRoot>
    </DataRoot>
  );
  const hooks = renderHook(useScreen, { wrapper });
  return { provider, hooks, now: () => hooks.result.current };
}

async function loggedIn() {
  const made = setup();
  await waitFor(() => expect(made.now().session.phase).toBe("out"));
  await act(() => made.now().session.login("demo_mom", PASSWORD));
  await waitFor(() => expect(made.now().todos.rows).toHaveLength(3));
  return made;
}

describe("the session", () => {
  it("starts logged out without a kept token, asking the provider nothing", async () => {
    const { provider, now } = setup();
    await waitFor(() => expect(now().session.phase).toBe("out"));
    expect(provider.calls.filter((c) => c === "welcome")).toEqual([]);
  });

  it("continues with a kept token", async () => {
    tokenStore.write(TOKEN);
    const { now } = setup();
    expect(now().session.phase).toBe("starting");
    await waitFor(() => expect(now().session.phase).toBe("in"));
    expect(now().session.user?.username).toBe("demo_mom");
  });

  it("forgets a token the service no longer takes", async () => {
    tokenStore.write("stale");
    const { now } = setup();
    await waitFor(() => expect(now().session.phase).toBe("out"));
    expect(tokenStore.read()).toBeNull();
  });

  it("keeps the token when the service is not reached at start, and can try again", async () => {
    tokenStore.write(TOKEN);
    const provider = new StandIn();
    provider.failNext = failure("Unavailable", "Can't reach the server.");
    const { now } = setup(provider);
    await waitFor(() => expect(now().session.notice?.kind).toBe("Unavailable"));
    expect(now().session.phase).toBe("starting");
    expect(tokenStore.read()).toBe(TOKEN);
    act(() => now().session.retry());
    await waitFor(() => expect(now().session.phase).toBe("in"));
  });

  it("keeps the token of a login and drops it at logout", async () => {
    const { provider, now } = await loggedIn();
    expect(tokenStore.read()).toBe(TOKEN);
    await act(() => now().session.logout());
    expect(now().session.phase).toBe("out");
    expect(tokenStore.read()).toBeNull();
    expect(provider.calls).toContain("logout");
  });

  it("rejects a refused login with the provider's error and stays out", async () => {
    const { now } = setup();
    await waitFor(() => expect(now().session.phase).toBe("out"));
    await expect(now().session.login("demo_mom", "wrong")).rejects.toMatchObject({
      kind: "App",
      code: "invalid_credentials",
    });
    expect(now().session.phase).toBe("out");
    expect(tokenStore.read()).toBeNull();
  });
});

describe("the data", () => {
  it("reads lists with the provider's open_count and todos with its label", async () => {
    const { now } = await loggedIn();
    expect(now().lists.rows?.map((l) => [l.title, l.open_count])).toEqual([
      ["Chores", 1n],
      ["Groceries", 3n],
    ]);
    expect(now().todos.rows?.map((t) => t.label)).toEqual(["Milk", "Bread", "Apples"]);
  });

  it("reads again after a write", async () => {
    const { now } = await loggedIn();
    await act(() => now().actions.setTodoDone(20n, true));
    await waitFor(() => expect(now().todos.rows?.map((t) => t.label)).toEqual(["Bread", "Apples", "✓ Milk"]));
    expect(now().lists.rows?.[1].open_count).toBe(2n);
    await act(() => now().actions.addTodo(10n, "Eggs"));
    await waitFor(() => expect(now().todos.rows).toHaveLength(4));
  });

  it("rejects a failed write with the provider's error and keeps what was read", async () => {
    const { provider, now } = await loggedIn();
    provider.failNext = failure("Unavailable", "Can't reach the server.");
    let thrown: unknown;
    await act(async () => {
      thrown = await now().actions.setTodoDone(20n, true).catch((e) => e);
    });
    expect(thrown).toMatchObject({ kind: "Unavailable", message: "Can't reach the server." });
    await waitFor(() => expect(now().todos.rows?.[0].label).toBe("Milk"));
    expect(now().session.phase).toBe("in");
  });

  it("ends the session when any call says it is over", async () => {
    const { provider, now } = await loggedIn();
    provider.token = null; // logged out elsewhere
    await act(async () => {
      await now().actions.addTodo(10n, "Eggs").catch(() => undefined);
    });
    expect(now().session.phase).toBe("out");
    expect(now().session.notice?.message).toMatch(/session has ended/);
    expect(tokenStore.read()).toBeNull();
  });
});

// An answer that comes when its session is over says nothing about the session there is now.
describe("a late answer of an earlier session", () => {
  const superseded = failure("Superseded", "This was asked in an earlier session.");
  const unauthorized = failure("Unauthorized", "Your session has ended. Please sign in again.", {
    sessionEnded: true,
  });

  it.each([
    ["superseded, as the provider answers", superseded],
    ["unauthorized, whatever answered it", unauthorized],
  ])("leaves the next session in: %s", async (_name, late) => {
    const { provider, now } = await loggedIn();
    const held = provider.hold("me");
    let refreshed: unknown;
    act(() => {
      refreshed = now().actions.refresh().catch((e) => e);
    });
    await act(() => now().session.logout());
    await act(() => now().session.login("demo_mom", PASSWORD));
    await act(async () => {
      held.release(late);
      await refreshed;
    });
    expect(now().session.phase).toBe("in");
    expect(now().session.notice).toBeNull();
    expect(tokenStore.read()).toBe(TOKEN);
    // whoever asked learns that it is not to be shown
    expect(await refreshed).toMatchObject({ kind: "Superseded" });
    await waitFor(() => expect(now().todos.rows).toHaveLength(3));
  });

  it("shows no notice after a deliberate sign-out with a write pending", async () => {
    const { provider, now } = await loggedIn();
    const held = provider.hold("updateTodo");
    let written: unknown;
    act(() => {
      written = now().actions.setTodoDone(20n, true).catch((e) => e);
    });
    await act(() => now().session.logout());
    await act(async () => {
      held.release(unauthorized);
      await written;
    });
    expect(now().session.phase).toBe("out");
    expect(now().session.notice).toBeNull();
  });

  it("keeps what a read showed when its late answer is dropped", async () => {
    const { provider, now } = await loggedIn();
    const held = provider.hold("listTodo ");
    await act(() => now().actions.addTodo(10n, "Eggs")); // the reads run again; todos is held
    // (the generated hooks show a `Superseded` of the read there is now, of a session the
    // provider is still in, as its error: here the held read is replaced by the next one first)
    await act(() => now().actions.refresh());
    await waitFor(() => expect(now().todos.rows).toHaveLength(4));
    await act(async () => {
      held.release(superseded);
      await Promise.resolve();
    });
    expect(now().todos.error).toBeNull();
    expect(now().todos.rows).toHaveLength(4);
  });
});

// Review of Task 20 (Minor 2): the question of an invitation link is asked in the session of the
// welcome, and a 401 of it is the end of that session like any other 401.
describe("the preview of an invitation link", () => {
  const ended = failure("Unauthorized", "Your session has ended. Please sign in again.", { sessionEnded: true });

  it("ends the session when the service says it is over", async () => {
    tokenStore.write(TOKEN);
    const provider = new StandIn();
    const held = provider.hold("openInvitation");
    const { now } = setup(provider, LINK);
    await waitFor(() => expect(provider.calls).toContain("openInvitation"));
    await act(async () => {
      held.release(ended);
    });
    await waitFor(() => expect(now().session.phase).toBe("out"));
    expect(now().session.notice?.message).toMatch(/session has ended/);
    expect(tokenStore.read()).toBeNull();
  });

  it("of an earlier session shows nothing of its welcome in the next one", async () => {
    tokenStore.write(TOKEN);
    const provider = new StandIn();
    const held = provider.hold("openInvitation");
    const { now } = setup(provider, LINK);
    await waitFor(() => expect(provider.calls).toContain("openInvitation"));
    // the first session ends and another signs in while its preview is on the way
    await act(() => now().session.logout());
    await act(() => now().session.login("demo_mom", PASSWORD));
    await waitFor(() => expect(now().session.phase).toBe("in"));
    await act(async () => {
      held.release();
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    expect(now().session.phase).toBe("in");
    expect(now().session.offer).toBeNull();
    expect(now().session.user?.username).toBe("demo_mom");
  });
});
