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
  await expect(page.getByRole("link", { name: "Groceries 3 open" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Chores 2 open" })).toBeVisible();

  await page.getByRole("link", { name: "Groceries 3 open" }).click();
  const todos = page.getByRole("list", { name: "Todos" }).getByRole("checkbox");
  await expect(todos).toHaveCount(3);
  // Todo.Meta.ordering, the labels from Django's `label` member
  await expect(page.getByRole("list", { name: "Todos" }).locator(".row__title")).toHaveText(["Milk", "Bread", "Apples"]);

  // click, not check(): the box is checked when the service has answered, not at the click
  await page.getByRole("checkbox", { name: "Milk" }).click();
  await expect(page.getByRole("checkbox", { name: "Milk" })).toBeChecked();
  await expect(page.getByText("2 open")).toBeVisible();
  // done todos sort last
  await expect(page.getByRole("list", { name: "Todos" }).locator(".row__title")).toHaveText(["Bread", "Apples", "✓ Milk"]);

  // a fresh page load reads it all again from the service, with the kept token
  await page.reload();
  await expect(page.getByRole("checkbox", { name: "Milk" })).toBeChecked();
  await expect(page.getByText("✓ Milk")).toBeVisible();
  await page.getByRole("link", { name: "All lists" }).click();
  await expect(page.getByRole("link", { name: "Groceries 2 open" })).toBeVisible();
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
  await signIn(page);
  await page.getByRole("link", { name: /^Groceries/ }).click();
  await expect(page.getByRole("checkbox", { name: "Bread" })).toBeVisible();
  await page.route("**/api/**", (route) => route.abort("connectionrefused"));
  await page.getByRole("checkbox", { name: "Bread" }).click();
  await expect(page.getByRole("alert")).toContainText("Can't reach the server");
  await expect(page.getByRole("checkbox", { name: "Bread" })).not.toBeChecked();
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
  await signIn(page);
  await page.getByRole("link", { name: /^Groceries/ }).click();
  let release = () => {};
  const held = new Promise<void>((resolve) => (release = resolve));
  await page.route("**/api/todos/*", async (route) => {
    await held;
    await route.continue();
  });
  await page.getByRole("checkbox", { name: "Apples" }).click();
  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("form", { name: "Sign in" })).toBeVisible();
  release();
  await page.waitForTimeout(500);
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(page.url()).toMatch(/#\/$/);
});
