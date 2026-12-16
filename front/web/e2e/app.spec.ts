import { expect, test } from "@playwright/test";

// Against the real stack: PostgreSQL, Django's seed (the demo family), the Rust service, and
// the provider as WebAssembly in the browser.
const username = process.env.DEMO_USER ?? "";
const password = process.env.DEMO_PASSWORD ?? "";

test.beforeAll(() => {
  expect(password, "run through front/scripts/with-stack.sh (make front-e2e)").not.toBe("");
});

async function signIn(page: import("@playwright/test").Page) {
  await page.goto("/");
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Password").fill(password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByRole("heading", { name: "Lists" })).toBeVisible();
}

// The data (lists, todos) travels on the WebSocket of the service's data API, /api/ws, which a
// route of HTTP requests does not see. This puts the test between the page and the service on
// that connection too: `cut()` ends every open connection and lets none be opened (with the
// requests refused as well, the service cannot be reached); `hold()` keeps the service's
// answers back until `release()`.
async function dataApi(page: import("@playwright/test").Page) {
  const open: import("@playwright/test").WebSocketRoute[] = [];
  let offline = false;
  let held: Promise<void> | undefined;
  let release = () => {};
  let kept = 0;
  await page.routeWebSocket(/\/api\/ws$/, (ws) => {
    if (offline) {
      void ws.close();
      return;
    }
    const server = ws.connectToServer();
    open.push(ws);
    ws.onMessage((message) => server.send(message));
    server.onMessage(async (message) => {
      if (held) {
        kept += 1;
        await held;
      }
      ws.send(message);
    });
  });
  return {
    async cut() {
      offline = true;
      await page.route("**/api/**", (route) => route.abort("connectionrefused"));
      await Promise.all(open.map((ws) => ws.close()));
    },
    hold() {
      held = new Promise<void>((resolve) => (release = resolve));
    },
    release() {
      held = undefined;
      release();
    },
    /** How many answers of the service were kept back so far. */
    held: () => kept,
  };
}

test("logs in, completes a todo, and the service keeps it", async ({ page }) => {
  await page.goto("/");
  // a wrong password first: the service's refusal, in the provider's words
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Password").fill("not the password");
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByRole("alert")).toHaveText("That username and password don't match.");

  await page.getByLabel("Password").fill(password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByRole("heading", { name: "Demo family" })).toBeVisible();
  // seed_demo: Groceries has three todos, two of them open (Django's open_count)
  await expect(page.getByRole("link", { name: "Groceries 2 open" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Chores 2 open" })).toBeVisible();
  // the seed's second family is not this user's: nothing of it is here
  await expect(page.getByText("Demo neighbours")).toHaveCount(0);
  await expect(page.getByRole("link", { name: /Garden/ })).toHaveCount(0);
  await expect(page.getByRole("link")).toHaveCount(4); // the brand, the family's people, the two lists

  await page.getByRole("link", { name: "Groceries 2 open" }).click();
  const todos = page.getByRole("list", { name: "Todos" }).getByRole("checkbox");
  await expect(todos).toHaveCount(3);
  // Todo.Meta.ordering (open first, a due date before none), the labels from Django's `label`
  const titles = page.getByRole("list", { name: "Todos" }).locator(".row__title");
  await expect(titles).toHaveText(["Bread", "Apples", "✓ Milk"]);
  await expect(page.getByRole("checkbox", { name: "Milk" })).toBeChecked();

  // click, not check(): the box is checked when the service has answered, not at the click
  await page.getByRole("checkbox", { name: "Bread" }).click();
  await expect(page.getByRole("checkbox", { name: "Bread" })).toBeChecked();
  await expect(page.getByText("1 open")).toBeVisible();
  // done todos sort last, the one with a due date first among them
  await expect(titles).toHaveText(["Apples", "✓ Bread", "✓ Milk"]);

  // a fresh page load reads it all again from the service, with the kept token
  await page.reload();
  await expect(page.getByRole("checkbox", { name: "Bread" })).toBeChecked();
  await expect(page.getByText("✓ Bread")).toBeVisible();
  await page.getByRole("link", { name: "All lists" }).click();
  await expect(page.getByRole("link", { name: "Groceries 1 open" })).toBeVisible();
});

test("adds, renames and deletes a todo, then signs out", async ({ page }) => {
  await signIn(page);
  await page.getByRole("link", { name: /^Chores/ }).click();
  await page.getByLabel("New todo").fill("Water the plants");
  await page.getByRole("button", { name: "Add" }).click();
  await expect(page.getByRole("checkbox", { name: "Water the plants" })).toBeVisible();
  await expect(page.getByText("3 open")).toBeVisible();

  await page.getByRole("button", { name: "Rename Water the plants" }).click();
  await page.getByLabel("Title").fill("Water the ferns");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByRole("checkbox", { name: "Water the ferns" })).toBeVisible();

  // the rows take no tap for a moment after a change (a moved row must not catch a double tap)
  await page.waitForTimeout(500);
  await page.getByRole("button", { name: "Delete Water the ferns" }).click();
  await expect(page.getByRole("checkbox", { name: "Water the ferns" })).toHaveCount(0);
  await expect(page.getByText("2 open")).toBeVisible();

  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("form", { name: "Sign in" })).toBeVisible();
  await page.reload();
  await expect(page.getByRole("form", { name: "Sign in" })).toBeVisible();
});

test("says so when the service cannot be reached, and changes nothing", async ({ page }) => {
  const data = await dataApi(page);
  await signIn(page);
  await page.getByRole("link", { name: /^Groceries/ }).click();
  // Apples is open in the seed, and no test before this one changes it
  await expect(page.getByRole("checkbox", { name: "Apples" })).not.toBeChecked();
  await data.cut();
  await page.getByRole("checkbox", { name: "Apples" }).click();
  await expect(page.getByRole("alert")).toContainText("Can't reach the server");
  await expect(page.getByRole("checkbox", { name: "Apples" })).not.toBeChecked();
});

test("a second tap 30 ms after completing a todo does not reach the todo that moved up", async ({ page }) => {
  await signIn(page);
  await page.getByRole("link", { name: /^Chores/ }).click();
  const titles = page.getByRole("list", { name: "Todos" }).locator(".row__title");
  await expect(titles).toHaveCount(2);
  const [first, second] = await titles.allTextContents();
  const box = (await page.getByRole("list", { name: "Todos" }).getByRole("checkbox").first().boundingBox())!;
  const at = [box.x + box.width / 2, box.y + box.height / 2] as const;
  await page.mouse.click(...at);
  await page.waitForTimeout(30);
  await page.mouse.click(...at);
  // the first is done and moved down; the one now under the pointer was not touched
  await expect(titles).toHaveText([second, `✓ ${first}`]);
  await page.waitForTimeout(600);
  await expect(titles).toHaveText([second, `✓ ${first}`]);
});

test("a refresh answered after another user signed in leaves that user in", async ({ page }) => {
  await signIn(page);
  // hold the refresh's first request until the next user is in
  let release = () => {};
  const held = new Promise<void>((resolve) => (release = resolve));
  let holding = true;
  await page.route("**/api/me", async (route) => {
    if (holding) {
      holding = false;
      await held;
    }
    await route.continue();
  });
  await page.getByRole("button", { name: "Refresh" }).click();
  await page.getByRole("button", { name: "Sign out" }).click();
  await page.getByLabel("Username").fill("demo_dad");
  await page.getByLabel("Password").fill(password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByText("demo_dad")).toBeVisible();

  release();
  await page.waitForTimeout(500);
  await expect(page.getByRole("heading", { name: "Lists" })).toBeVisible();
  await expect(page.getByText("demo_dad")).toBeVisible();
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(await page.evaluate(() => window.sessionStorage.getItem("family-todo.token"))).not.toBeNull();
  // and the session works: a list opens
  await page.getByRole("link", { name: /^Groceries/ }).click();
  await expect(page.getByRole("checkbox", { name: "Bread" })).toBeVisible();
});

test("a write answered after a deliberate sign-out shows no notice", async ({ page }) => {
  const data = await dataApi(page);
  await signIn(page);
  await page.getByRole("link", { name: /^Groceries/ }).click();
  await expect(page.getByRole("checkbox", { name: "Apples" })).toBeVisible();
  // the service's answer to the write (on the data API's connection) is kept back
  data.hold();
  await page.getByRole("checkbox", { name: "Apples" }).click();
  // the answer IS held (were it not, the write would be on the screen by now, and this test
  // would pass without testing anything): no answer has come, Apples is still open
  await page.waitForTimeout(300);
  expect(data.held()).toBeGreaterThan(0);
  await expect(page.getByRole("checkbox", { name: "Apples" })).not.toBeChecked();
  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("form", { name: "Sign in" })).toBeVisible();
  data.release();
  await page.waitForTimeout(500);
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(page.url()).toMatch(/#\/$/);
});

test("a session ended at the service ends here, told by the close code of the data connection", async ({ page }) => {
  await signIn(page);
  await page.getByRole("link", { name: /^Groceries/ }).click();
  await expect(page.getByRole("checkbox", { name: "Apples" })).toBeVisible();
  // the page's token is logged out at the service (another device, say): the open data
  // connection stays open until its next request, which the service closes with 4401
  const token = await page.evaluate(() => window.sessionStorage.getItem("family-todo.token"));
  expect(token).not.toBeNull();
  const loggedOut = await page.request.post("/api/auth/logout", {
    headers: { Authorization: `Bearer ${token}` },
  });
  expect(loggedOut.status()).toBe(204);
  const asked: string[] = [];
  page.on("request", (request) => asked.push(new URL(request.url()).pathname));
  await page.getByRole("checkbox", { name: "Apples" }).click();
  await expect(page.getByRole("form", { name: "Sign in" })).toBeVisible();
  await expect(page.getByRole("alert")).toContainText("Your session has ended");
  // the close code said it (RemoteStore::closed_with, through the bridge's browser transport):
  // nobody asked the service who the user is
  expect(asked).not.toContain("/api/me");
});
