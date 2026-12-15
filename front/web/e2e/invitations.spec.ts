import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";

import { expect, test, type Browser, type Page } from "@playwright/test";

// Invitations and sign-in with a provider, against the real stack: the organiser invites, Django
// renders the mail (written as a file by the stack's `send_outbox`: nothing is sent), the link
// opens the app, the invited person signs in at the stack's TEST identity provider (no real
// provider is configured or called), and is a member.
const username = process.env.DEMO_USER ?? "";
const password = process.env.DEMO_PASSWORD ?? "";
const mailDir = process.env.STACK_MAIL_DIR ?? "";
const run = `${Date.now()}`;

test.describe.configure({ mode: "serial" });

test.beforeAll(() => {
  expect(mailDir, "run through front/scripts/with-stack.sh (make front-e2e)").not.toBe("");
});

/** The mail Django wrote for `email`: its text. */
async function mailTo(email: string): Promise<string> {
  for (let tries = 0; tries < 100; tries += 1) {
    for (const name of readdirSync(mailDir)) {
      const text = readFileSync(join(mailDir, name), "utf8");
      if (text.includes(email)) return text;
    }
    await new Promise((done) => setTimeout(done, 100));
  }
  throw new Error(`no mail to ${email} in ${mailDir}`);
}

function linkIn(mail: string): string {
  const found = /https?:\/\/\S+\/i\/[A-Za-z0-9_-]{43}/.exec(mail);
  expect(found, mail).not.toBeNull();
  return found![0];
}

async function organiser(browser: Browser): Promise<Page> {
  const page = await (await browser.newContext()).newPage();
  await page.goto("/");
  // no real provider is configured here: the screen says so and shows the demo users' login
  await expect(page.getByText("Not configured on this server: Google, Apple, Facebook.")).toBeVisible();
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Password").fill(password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await page.getByRole("link", { name: "Members and invitations of Demo family" }).click();
  await expect(page.getByRole("heading", { name: "Members and invitations" })).toBeVisible();
  return page;
}

async function invite(page: Page, email: string): Promise<string> {
  await page.getByLabel("Email address").fill(email);
  await page.getByRole("button", { name: "Send invitation" }).click();
  const row = page.getByRole("list", { name: "Invitations" }).getByRole("listitem").filter({ hasText: email });
  await expect(row).toContainText("Open");
  const mail = await mailTo(email);
  // fixed wording: the mail names neither the family nor who invited
  expect(mail).toContain("You have been invited to join a family on Family Todo");
  expect(mail).not.toContain("Demo family");
  expect(mail).not.toContain("demo_mom");
  return linkIn(mail);
}

/** Opens `link` in a browser of its own (nobody signed in) and signs in as `identity`. */
async function openAndSignIn(browser: Browser, link: string, identity: string): Promise<Page> {
  const page = await (await browser.newContext()).newPage();
  await page.goto(link);
  // the token left the address at once
  await expect(page).toHaveURL(/127\.0\.0\.1:\d+\/$/);
  await expect(page.getByText("Sign in to accept your invitation.")).toBeVisible();
  await page.getByLabel("Test identity").fill(identity);
  await page.getByRole("button", { name: "Continue with the test provider" }).click();
  await expect(page.getByRole("heading", { name: "Lists" })).toBeVisible();
  return page;
}

const refusal = "this invitation link cannot be used: it was used already, was withdrawn, or has expired";
let usedLink = "";

test("an organiser invites, the mailed link is opened, and after sign-in the member sees the family's lists", async ({
  browser,
}) => {
  const mom = await organiser(browser);
  const email = `guest-${run}@example.org`;
  usedLink = await invite(mom, email);

  const guest = await openAndSignIn(browser, usedLink, `guest-${run}`);
  // signed in, and asked: the family and who invited. Nobody has joined yet.
  const question = guest.getByRole("dialog", { name: "Invitation" });
  await expect(question).toHaveText(/Join the family Demo family\? demo_mom invited you\./);
  await expect(guest.getByText("You are not in a family yet.")).toBeVisible();
  await mom.reload();
  await expect(mom.getByRole("list", { name: "Members" }).getByRole("listitem")).toHaveCount(3);
  // the person says yes
  await question.getByRole("button", { name: "Join" }).click();
  await expect(guest.getByRole("status")).toHaveText(/You are now a member of Demo family\./);
  await expect(guest.getByRole("heading", { name: "Demo family" })).toBeVisible();
  await expect(guest.getByRole("link", { name: /^Groceries/ })).toBeVisible();
  await expect(guest.getByRole("link", { name: /^Chores/ })).toBeVisible();
  // a member reads and writes the family's todos
  await guest.getByRole("link", { name: /^Chores/ }).click();
  await guest.getByLabel("New todo").fill("Brought by the guest");
  await guest.getByRole("button", { name: "Add" }).click();
  await expect(guest.getByRole("checkbox", { name: "Brought by the guest" })).toBeVisible();
  // and stays one after a reload (the service's own token, kept for the tab)
  await guest.goto("/");
  await expect(guest.getByRole("heading", { name: "Demo family" })).toBeVisible();
  // a member who is no organiser sees the members, and is not offered to invite
  await guest.getByRole("link", { name: "Members and invitations of Demo family" }).click();
  await expect(guest.getByText("Only an organiser of the family invites.")).toBeVisible();
  await expect(guest.getByLabel("Email address")).toHaveCount(0);

  // the organiser sees who joined
  await mom.reload();
  const row = mom.getByRole("list", { name: "Invitations" }).getByRole("listitem").filter({ hasText: email });
  await expect(row).toContainText(/Joined: test_[0-9a-f]+/);
  await expect(mom.getByRole("list", { name: "Members" })).toContainText("test_");
});

test("a used link is refused", async ({ browser }) => {
  const other = await openAndSignIn(browser, usedLink, `other-${run}`);
  // the sign-in stands; the link's fate is said in the service's words; no family was joined
  await expect(other.getByRole("alert").filter({ hasText: refusal })).toBeVisible();
  await expect(other.getByText("You are not in a family yet.")).toBeVisible();
  await expect(other.getByRole("heading", { name: "Demo family" })).toHaveCount(0);
  // opened again while signed in: refused at once, the same way
  await other.goto(usedLink);
  await expect(other.getByRole("alert").filter({ hasText: refusal })).toBeVisible();
  await expect(other.getByRole("heading", { name: "Demo family" })).toHaveCount(0);
});

test("a revoked link is refused", async ({ browser }) => {
  const mom = await organiser(browser);
  const email = `revoked-${run}@example.org`;
  const link = await invite(mom, email);
  await mom.getByRole("button", { name: `Revoke the invitation of ${email}` }).click();
  const row = mom.getByRole("list", { name: "Invitations" }).getByRole("listitem").filter({ hasText: email });
  await expect(row).toContainText("Revoked");
  await expect(mom.getByRole("button", { name: `Revoke the invitation of ${email}` })).toHaveCount(0);

  const late = await openAndSignIn(browser, link, `late-${run}`);
  await expect(late.getByRole("alert").filter({ hasText: refusal })).toBeVisible();
  await expect(late.getByText("You are not in a family yet.")).toBeVisible();
});

test("a signed-in user who opens a link is asked: declines, then accepts, then leaves", async ({ browser }) => {
  const mom = await organiser(browser);
  const email = `second-${run}@example.org`;
  const link = await invite(mom, email);
  // somebody who signed in before, with no family
  const page = await (await browser.newContext()).newPage();
  await page.goto("/");
  await page.getByLabel("Test identity").fill(`second-${run}`);
  await page.getByRole("button", { name: "Continue with the test provider" }).click();
  await expect(page.getByText("You are not in a family yet.")).toBeVisible();
  await page.goto(link);
  // opening the link joins nobody: the person is asked
  const question = page.getByRole("dialog", { name: "Invitation" });
  await expect(question).toHaveText(/Join the family Demo family\?/);
  await expect(page.getByText("You are not in a family yet.")).toBeVisible();

  // declined: nothing happens, and the invitation is as it was
  await question.getByRole("button", { name: "Not now" }).click();
  await expect(question).toHaveCount(0);
  await expect(page.getByText("You are not in a family yet.")).toBeVisible();
  await mom.reload();
  const row = mom.getByRole("list", { name: "Invitations" }).getByRole("listitem").filter({ hasText: email });
  await expect(row).toContainText("Open");

  // opened again and accepted: a member
  await page.goto(link);
  await page.getByRole("dialog", { name: "Invitation" }).getByRole("button", { name: "Join" }).click();
  await expect(page.getByRole("status")).toHaveText(/You are now a member of Demo family\./);
  await expect(page.getByRole("link", { name: /^Groceries/ })).toBeVisible();

  // and they leave again, by themselves: asked twice, then nothing of the family is theirs
  await page.getByRole("link", { name: "Members and invitations of Demo family" }).click();
  await page.getByRole("button", { name: "Leave family" }).click();
  await page.getByRole("button", { name: "Yes, leave" }).click();
  await expect(page.getByText("You are not in a family yet.")).toBeVisible();
  await expect(page.getByRole("heading", { name: "Demo family" })).toHaveCount(0);
  await page.reload();
  await expect(page.getByText("You are not in a family yet.")).toBeVisible();
  await mom.reload();
  await expect(mom.getByRole("list", { name: "Members" })).not.toContainText(`second`);
});

test("the only organiser of a family cannot leave it, and is told why", async ({ browser }) => {
  const page = await (await browser.newContext()).newPage();
  await page.goto("/");
  await page.getByLabel("Username").fill("demo_neighbour");
  await page.getByLabel("Password").fill(password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await page.getByRole("link", { name: "Members and invitations of Demo neighbours" }).click();
  await page.getByRole("button", { name: "Leave family" }).click();
  await page.getByRole("button", { name: "Yes, leave" }).click();
  await expect(page.getByRole("alert").filter({ hasText: "you are the last organiser of this family" })).toBeVisible();
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Demo neighbours" })).toBeVisible();
});
