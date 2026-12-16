import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { App } from "./App";
import { DataRoot } from "./hooks";
import { SETTLE_MS, dueText } from "./screens/Todos";
import { FakeProvider, PASSWORD, TOKEN, failure } from "./testing/fakeProvider";
import { tokenStore } from "./token";

function start(provider = new FakeProvider()) {
  render(
    <DataRoot provider={provider}>
      <App />
    </DataRoot>,
  );
  return { provider, user: userEvent.setup() };
}

async function openGroceries() {
  tokenStore.write(TOKEN);
  const app = start();
  await app.user.click(await screen.findByRole("link", { name: /Groceries/ }));
  await screen.findByRole("heading", { name: "Groceries" });
  return app;
}

const todos = () => within(screen.getByRole("list", { name: "Todos" })).getAllByRole("checkbox");
/** What the rows show: Django's `label` of each todo. */
const labels = () =>
  within(screen.getByRole("list", { name: "Todos" }))
    .getAllByRole("listitem")
    .map((row) => row.querySelector(".row__title")?.textContent);
/** Waits until the rows take a tap again after a change (see SETTLE_MS). */
const settled = () => new Promise((done) => setTimeout(done, SETTLE_MS + 50));

describe("login", () => {
  it("shows the provider's words for a wrong password, then the lists after a right one", async () => {
    const { user } = start();
    await user.type(await screen.findByLabelText("Username"), "demo_mom");
    await user.type(screen.getByLabelText("Password"), "wrong");
    await user.click(screen.getByRole("button", { name: "Sign in" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("That username and password don't match.");

    await user.clear(screen.getByLabelText("Password"));
    await user.type(screen.getByLabelText("Password"), PASSWORD);
    await user.click(screen.getByRole("button", { name: "Sign in" }));
    expect(await screen.findByRole("heading", { name: "Lists" })).toBeInTheDocument();
    expect(screen.getByText("Demo")).toBeInTheDocument();
  });

  it("signs out to the login", async () => {
    tokenStore.write(TOKEN);
    const { user, provider } = start();
    await user.click(await screen.findByRole("button", { name: "Sign out" }));
    expect(await screen.findByRole("form", { name: "Sign in" })).toBeInTheDocument();
    expect(provider.token).toBeNull();
  });
});

describe("lists", () => {
  it("shows each family's lists with their open count", async () => {
    tokenStore.write(TOKEN);
    start();
    expect(await screen.findByRole("heading", { name: "Demo family" })).toBeInTheDocument();
    expect(await screen.findByRole("link", { name: "Groceries 3 open" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Chores 1 open" })).toBeInTheDocument();
  });

  it("says all done for a list without open todos, and refreshes on demand", async () => {
    tokenStore.write(TOKEN);
    const { provider, user } = start();
    await screen.findByRole("link", { name: "Chores 1 open" });
    provider.todos_ = provider.todos_.filter((t) => t.list_id !== 11n); // changed elsewhere
    await user.click(screen.getByRole("button", { name: "Refresh" }));
    expect(await screen.findByRole("link", { name: "Chores All done" })).toBeInTheDocument();
    expect(provider.calls).toContain("refresh");
  });
});

describe("todos of a list", () => {
  it("shows the provider's labels, a due date and who has an assignee", async () => {
    await openGroceries();
    await waitFor(() => expect(todos()).toHaveLength(3));
    expect(screen.getByRole("checkbox", { name: "Milk" })).not.toBeChecked();
    expect(screen.getByText(`Due ${dueText("2026-12-24")}`)).toBeInTheDocument();
    expect(screen.getAllByText("Assigned")).toHaveLength(1);
    expect(screen.getByText("3 open")).toBeInTheDocument();
  });

  it("completes a todo: the label and the count are the provider's new ones", async () => {
    const { user, provider } = await openGroceries();
    await user.click(await screen.findByRole("checkbox", { name: "Milk" }));
    // the row shows Django's label; the checkbox is named by the title and says "checked"
    expect(await screen.findByText("✓ Milk")).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: "Milk" })).toBeChecked();
    expect(labels()).toEqual(["Bread", "Apples", "✓ Milk"]);
    expect(screen.getByText("2 open")).toBeInTheDocument();
    expect(provider.calls).toContain("setTodoDone 20 true");
  });

  it("adds a todo, and cannot add a blank one", async () => {
    const { user } = await openGroceries();
    const add = screen.getByRole("button", { name: "Add" });
    expect(add).toBeDisabled();
    await user.type(screen.getByLabelText("New todo"), "   ");
    expect(add).toBeDisabled();
    await user.type(screen.getByLabelText("New todo"), "Eggs{Enter}");
    expect(await screen.findByRole("checkbox", { name: "Eggs" })).toBeInTheDocument();
    expect(screen.getByLabelText("New todo")).toHaveValue("");
    expect(screen.getByText("4 open")).toBeInTheDocument();
  });

  it("renames and deletes a todo", async () => {
    const { user } = await openGroceries();
    await user.click(await screen.findByRole("button", { name: "Rename Bread" }));
    const title = screen.getByLabelText("Title");
    await user.clear(title);
    await user.type(title, "Rye bread{Enter}");
    expect(await screen.findByRole("checkbox", { name: "Rye bread" })).toBeInTheDocument();
    // the keyboard is back on the button that opened the form
    expect(screen.getByRole("button", { name: "Rename Rye bread" })).toHaveFocus();

    await settled();
    await user.click(screen.getByRole("button", { name: "Delete Rye bread" }));
    await waitFor(() => expect(screen.queryByRole("checkbox", { name: "Rye bread" })).not.toBeInTheDocument());
    expect(screen.getByText("2 open")).toBeInTheDocument();
  });

  it("says why a write failed, in the provider's words, and changes nothing", async () => {
    const { user, provider } = await openGroceries();
    provider.failNext = failure("Unavailable", "Can't reach the server. Nothing was changed.");
    await user.click(await screen.findByRole("checkbox", { name: "Milk" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Can't reach the server. Nothing was changed.");
    expect(screen.getByRole("checkbox", { name: "Milk" })).not.toBeChecked();

    provider.failNext = failure("Refused", "title: 1 to 200 characters, not counting spaces at the ends");
    await user.type(screen.getByLabelText("New todo"), "x{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent("title: 1 to 200 characters");
    expect(screen.getByLabelText("New todo")).toHaveValue("x");
  });

  it("keeps the rows on the screen while the service cannot be reached", async () => {
    const { user, provider } = await openGroceries();
    await screen.findByRole("checkbox", { name: "Milk" });
    // nothing is read and nothing written: the write fails, and so does the read after it
    provider.offline = true;
    await user.click(screen.getByRole("checkbox", { name: "Milk" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Can't reach the server");
    await settled();
    expect(screen.getByRole("checkbox", { name: "Milk" })).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Bread" })).toBeInTheDocument();
    // back: the next change goes through, and the rows are the service's again
    provider.offline = false;
    await settled();
    await user.click(screen.getByRole("checkbox", { name: "Milk" }));
    expect(await screen.findByText("✓ Milk")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toBeEmptyDOMElement();
  });

  it("ignores a second tap that lands on another todo after the first moved its row", async () => {
    const { provider } = await openGroceries();
    await waitFor(() => expect(todos()).toHaveLength(3));
    // Milk is first; completed, it moves last and Bread takes its place under the pointer
    fireEvent.click(todos()[0]);
    await new Promise((done) => setTimeout(done, 30));
    fireEvent.click(todos()[0]);
    await screen.findByText("✓ Milk");
    await new Promise((done) => setTimeout(done, 100));
    expect(provider.calls.filter((c) => c.startsWith("setTodoDone"))).toEqual(["setTodoDone 20 true"]);
    expect(labels()).toEqual(["Bread", "Apples", "✓ Milk"]);
    // Delete and Rename of the row that moved under the pointer are held back the same way
    fireEvent.click(screen.getByRole("button", { name: "Delete Bread" }));
    expect(provider.calls.filter((c) => c.startsWith("deleteTodo"))).toEqual([]);

    // once the list has settled, a tap is a tap again
    await settled();
    fireEvent.click(screen.getByRole("checkbox", { name: "Bread" }));
    expect(await screen.findByText("✓ Bread")).toBeInTheDocument();
  });

  it("disables every todo's actions while one is being written", async () => {
    const { provider, user } = await openGroceries();
    const held = provider.hold("setTodoDone");
    await user.click(await screen.findByRole("checkbox", { name: "Milk" }));
    for (const box of todos()) expect(box).toBeDisabled();
    expect(screen.getByRole("button", { name: "Delete Bread" })).toBeDisabled();
    held.release();
    await screen.findByText("✓ Milk");
    expect(screen.getByRole("checkbox", { name: "Bread" })).toBeEnabled();
  });

  it("shows nothing of a write that answers after a sign-out", async () => {
    const { provider, user } = await openGroceries();
    const held = provider.hold("setTodoDone");
    await user.click(await screen.findByRole("checkbox", { name: "Milk" }));
    await user.click(screen.getByRole("button", { name: "Sign out" }));
    await screen.findByRole("form", { name: "Sign in" });
    held.release(failure("Unauthorized", "Your session has ended. Please sign in again."));
    await new Promise((done) => setTimeout(done, 20));
    expect(screen.getByRole("alert")).toBeEmptyDOMElement();
    expect(window.location.hash).toBe("#/");
  });

  it("goes to the login with a notice when the session has ended", async () => {
    const { user, provider } = await openGroceries();
    provider.token = null;
    await user.click(await screen.findByRole("checkbox", { name: "Milk" }));
    expect(await screen.findByRole("form", { name: "Sign in" })).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("Your session has ended");
  });
});
