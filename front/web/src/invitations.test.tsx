import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it } from "vitest";

import { App } from "./App";
import { DataRoot } from "./hooks";
import { takeLinkToken } from "./invitation";
import { FakeProvider, LINK, PASSWORD, TOKEN } from "./testing/fakeProvider";
import { tokenStore } from "./token";

function start(provider = new FakeProvider(), invitation: string | null = null) {
  render(
    <DataRoot provider={provider} invitation={invitation}>
      <App />
    </DataRoot>,
  );
  return { provider, user: userEvent.setup() };
}

async function signIn(user: ReturnType<typeof userEvent.setup>) {
  await user.type(await screen.findByLabelText("Username"), "demo_mom");
  await user.type(screen.getByLabelText("Password"), PASSWORD);
  await user.click(screen.getByRole("button", { name: "Sign in" }));
}

describe("an invitation link", () => {
  beforeEach(() => window.history.replaceState(null, "", "/"));

  it("is taken from /i/<token> and leaves the address at once", () => {
    window.history.replaceState(null, "", `/i/${LINK}`);
    expect(takeLinkToken()).toBe(LINK);
    expect(window.location.pathname).toBe("/");
    expect(takeLinkToken()).toBeNull();
    for (const path of ["/i/short", `/i/${LINK}/more`, `/x/${LINK}`, `/i/${"!".repeat(43)}`]) {
      window.history.replaceState(null, "", path);
      expect(takeLinkToken(), path).toBeNull();
    }
  });

  it("waits through the sign-in, then asks, and only Join joins", async () => {
    const { provider, user } = start(new FakeProvider(), LINK);
    // signed out: the link waits, and the sign-in says what it is for
    expect(await screen.findByText(/Sign in to accept your invitation/)).toBeInTheDocument();
    expect(provider.hasPendingInvitation()).toBe(true);
    expect(provider.calls).toEqual(["openInvitation", "signInConfig"]);

    await signIn(user);
    // signed in: asked, with the family and who invited; nobody has joined
    const question = await screen.findByRole("dialog", { name: "Invitation" });
    expect(question).toHaveTextContent("Join the family Smiths? Anna invited you.");
    expect(provider.calls.some((call) => call.startsWith("acceptInvitation"))).toBe(false);
    expect(screen.queryByRole("heading", { name: "Smiths" })).not.toBeInTheDocument();

    await user.click(within(question).getByRole("button", { name: "Join" }));
    expect(await screen.findByText("You are now a member of Smiths.")).toBeInTheDocument();
    expect(await screen.findByRole("heading", { name: "Smiths" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(provider.hasPendingInvitation()).toBe(false);
    await user.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText("You are now a member of Smiths.")).not.toBeInTheDocument();
  });

  it("asks a signed-in user too: opening the link joins nobody", async () => {
    tokenStore.write(TOKEN);
    const { provider, user } = start(new FakeProvider(), LINK);
    const question = await screen.findByRole("dialog", { name: "Invitation" });
    expect(question).toHaveTextContent("Join the family Smiths? Anna invited you.");
    expect(provider.calls.slice(0, 2)).toEqual(["resume", "openInvitation"]);
    await screen.findByRole("heading", { name: "Demo family" });
    expect(provider.calls.some((call) => call.startsWith("acceptInvitation"))).toBe(false);
    expect(screen.queryByRole("heading", { name: "Smiths" })).not.toBeInTheDocument();
    await user.click(within(question).getByRole("button", { name: "Join" }));
    expect(await screen.findByRole("heading", { name: "Smiths" })).toBeInTheDocument();
  });

  it("declined: the token is forgotten, the service is told nothing, nobody joins", async () => {
    tokenStore.write(TOKEN);
    const { provider, user } = start(new FakeProvider(), LINK);
    const question = await screen.findByRole("dialog", { name: "Invitation" });
    await user.click(within(question).getByRole("button", { name: "Not now" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(provider.calls).toContain("declineInvitation");
    expect(provider.calls.some((call) => call.startsWith("acceptInvitation"))).toBe(false);
    expect(provider.hasPendingInvitation()).toBe(false);
    expect(screen.queryByRole("heading", { name: "Smiths" })).not.toBeInTheDocument();
  });

  it("that cannot be used says so in the provider's words, signed in or through a sign-in", async () => {
    tokenStore.write(TOKEN);
    const first = start(new FakeProvider(), "X".repeat(43));
    expect(await screen.findByText(/this invitation link cannot be used/)).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Lists" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await first.user.click(screen.getByRole("button", { name: "Sign out" }));
    document.body.innerHTML = "";

    tokenStore.clear();
    const { user } = start(new FakeProvider(), "X".repeat(43));
    await signIn(user);
    // the sign-in stands; the link's fate is told
    expect(await screen.findByRole("heading", { name: "Lists" })).toBeInTheDocument();
    expect(screen.getByText(/this invitation link cannot be used/)).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("joins only what was shown: a yes after another link took its place is refused", async () => {
    tokenStore.write(TOKEN);
    const { provider, user } = start(new FakeProvider(), LINK);
    const question = await screen.findByRole("dialog", { name: "Invitation" });
    // another link is opened (in the provider) while the question is on the screen
    await provider.openInvitation(LINK);
    await user.click(within(question).getByRole("button", { name: "Join" }));
    expect(await screen.findByText(/This invitation is no longer the one shown/)).toBeInTheDocument();
    expect(provider.calls).toContain("acceptInvitation 1");
    expect(screen.queryByRole("heading", { name: "Smiths" })).not.toBeInTheDocument();
  });

  it("does not outlive the session it was shown in", async () => {
    tokenStore.write(TOKEN);
    const { provider, user } = start(new FakeProvider(), LINK);
    await screen.findByRole("dialog", { name: "Invitation" });
    await user.click(screen.getByRole("button", { name: "Sign out" }));
    // signed out: nothing waits, and the sign-in screen does not speak of an invitation
    await screen.findByLabelText("Username");
    expect(provider.hasPendingInvitation()).toBe(false);
    expect(screen.queryByText(/Sign in to accept your invitation/)).not.toBeInTheDocument();
    // whoever signs in next is asked nothing
    await signIn(user);
    expect(await screen.findByRole("heading", { name: "Lists" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Smiths" })).not.toBeInTheDocument();
  });

  it("shows a hostile family or inviter name as text, never as markup or a link", async () => {
    tokenStore.write(TOKEN);
    const provider = new FakeProvider();
    const hostile = '<a href="https://evil.example">Click</a> <img src=x onerror=alert(1)>';
    provider.offer = {
      offer_id: "1",
      family_name: hostile,
      invited_by: hostile,
      question: `Join the family ${hostile}?`,
    };
    start(provider, LINK);
    const question = await screen.findByRole("dialog", { name: "Invitation" });
    expect(question).toHaveTextContent(hostile);
    expect(question.querySelector("a, img")).toBeNull();
  });
});

describe("members and invitations", () => {
  async function open(provider = new FakeProvider()) {
    tokenStore.write(TOKEN);
    const app = start(provider);
    await app.user.click(await screen.findByRole("link", { name: "Members and invitations of Demo family" }));
    await screen.findByRole("heading", { name: "Members and invitations" });
    return app;
  }

  it("shows the members; an organiser invites and revokes", async () => {
    const { provider, user } = await open();
    const members = within(await screen.findByRole("list", { name: "Members" })).getAllByRole("listitem");
    expect(members.map((m) => m.textContent)).toEqual(["Kid (demo_kid)child", "Demo Mom (demo_mom)parent"]);
    expect(screen.getByText("No invitations yet.")).toBeInTheDocument();

    await user.type(screen.getByLabelText("Email address"), "gran@example.org");
    await user.selectOptions(screen.getByLabelText("Role"), "parent");
    await user.click(screen.getByRole("button", { name: "Send invitation" }));
    const invitations = () => within(screen.getByRole("list", { name: "Invitations" })).getAllByRole("listitem");
    expect(await screen.findByText("gran@example.org")).toBeInTheDocument();
    expect(invitations()[0]).toHaveTextContent("gran@example.orgparentOpen");
    expect(provider.calls).toContain("invite 1 gran@example.org parent");
    expect(screen.getByLabelText("Email address")).toHaveValue("");

    // a refused address: the provider's words, and what was typed stays
    await user.type(screen.getByLabelText("Email address"), "not an address");
    await user.click(screen.getByRole("button", { name: "Send invitation" }));
    expect(await screen.findByText("email: an email address, such as anna@example.org")).toBeInTheDocument();
    expect(screen.getByLabelText("Email address")).toHaveValue("not an address");

    await user.click(screen.getByRole("button", { name: "Revoke the invitation of gran@example.org" }));
    expect(await within(invitations()[0]).findByText("Revoked")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Revoke/ })).not.toBeInTheDocument();
  });

  it("says who joined, and what expired, from the provider's values", async () => {
    const provider = new FakeProvider();
    await provider.login("demo_mom", PASSWORD);
    await provider.invite(1n, "used@example.org");
    await provider.invite(1n, "late@example.org");
    const [late, used] = provider.invitations_;
    provider.invitations_ = [
      { ...late, is_open: false, status: "Expired" },
      {
        ...used,
        is_open: false,
        accepted_by: "gran",
        status: "Joined: gran",
        invitation: { ...used.invitation, is_pending: false },
      },
    ];
    await open(provider);
    const rows = within(await screen.findByRole("list", { name: "Invitations" })).getAllByRole("listitem");
    expect(rows[0]).toHaveTextContent("late@example.orgchildExpired");
    expect(rows[1]).toHaveTextContent("used@example.orgchildJoined: gran");
  });

  it("lets a member leave, asked twice, and says why the last organiser cannot", async () => {
    const { provider, user } = await open();
    await user.click(await screen.findByRole("button", { name: "Leave family" }));
    expect(screen.getByText(/Leave Demo family\? You will no longer see its lists/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Stay" }));
    expect(provider.calls).not.toContain("leaveFamily 1");

    provider.lastOrganiser = true;
    await user.click(screen.getByRole("button", { name: "Leave family" }));
    await user.click(screen.getByRole("button", { name: "Yes, leave" }));
    expect(await screen.findByText(/you are the last organiser of this family/)).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Members and invitations" })).toBeInTheDocument();

    provider.lastOrganiser = false;
    await user.click(screen.getByRole("button", { name: "Leave family" }));
    await user.click(screen.getByRole("button", { name: "Yes, leave" }));
    expect(await screen.findByRole("heading", { name: "Lists" })).toBeInTheDocument();
    expect(await screen.findByText(/You are not in a family yet/)).toBeInTheDocument();
    expect(provider.calls).toContain("leaveFamily 1");
  });

  it("shows a member who is no organiser the members only", async () => {
    const provider = new FakeProvider();
    provider.canInvite = false;
    await open(provider);
    expect(await screen.findByRole("list", { name: "Members" })).toBeInTheDocument();
    expect(screen.queryByLabelText("Email address")).not.toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Invitations" })).not.toBeInTheDocument();
    expect(screen.getByText("Only an organiser of the family invites.")).toBeInTheDocument();
  });
});
