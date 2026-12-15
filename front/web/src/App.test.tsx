import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { App } from "./App";
import { DataRoot } from "./hooks";
import { dueText } from "./screens/Todos";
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
    expect(await screen.findByRole("checkbox", { name: "✓ Milk" })).toBeChecked();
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

  it("goes to the login with a notice when the session has ended", async () => {
    const { user, provider } = await openGroceries();
    provider.token = null;
    await user.click(await screen.findByRole("checkbox", { name: "Milk" }));
    expect(await screen.findByRole("form", { name: "Sign in" })).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("Your session has ended");
  });
});
