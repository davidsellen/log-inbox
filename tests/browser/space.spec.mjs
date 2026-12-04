import { expect, test } from "@playwright/test";
import { readFile } from "node:fs/promises";

const asset = (name) =>
  readFile(new URL(`../../crates/mcp-server/assets/${name}`, import.meta.url), "utf8");

const node = (id, parent_id, kind, name, extra = {}) => ({
  id, parent_id, kind, name, is_new: false, last_activity: "2026-12-03", minutes_this_week: 90, ...extra,
});

const NODES = [
  node(1, null, "product", "Sweet Forms"),
  node(2, 1, "feature", "Builder", { minutes_this_week: 60 }),
  node(3, null, "product", "FORMS", { is_new: true, minutes_this_week: 30 }),
];

async function mockSpace(page, { session = 200 } = {}) {
  const calls = [];
  let merged = false;
  let dismissed = false;
  const files = {
    "/space": ["text/html", await asset("space.html")],
    "/assets/space.js": ["text/javascript", await asset("space.js")],
    "/assets/space.css": ["text/css", await asset("space.css")],
    "/assets/daily.css": ["text/css", await asset("daily.css")],
  };
  await page.route("http://daily.log-inbox.test/**", async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    if (files[url.pathname]) {
      const [contentType, body] = files[url.pathname];
      return route.fulfill({ status: 200, contentType, body });
    }
    calls.push({ path: url.pathname, method: request.method(), body: request.postData() ? request.postDataJSON() : null });
    if (url.pathname === "/api/v2/auth/session")
      return route.fulfill(session === 200 ? { json: { authenticated: true, csrf_token: "csrf" } } : { status: session, json: { error: "no" } });
    if (url.pathname === "/api/v2/space")
      return route.fulfill({
        json: {
          nodes: merged ? NODES.filter((n) => n.id !== 3) : NODES,
          variant_hints: merged || dismissed ? [] : [{ variant_id: 3, variant_name: "FORMS", target_id: 1, target_name: "Sweet Forms" }],
        },
      });
    if (url.pathname === "/api/v2/space/tidy" && request.method() === "GET")
      return route.fulfill({ json: { tidy: merged ? [{ id: 7, action: "merge", node_id: 3, text: 'Merged "FORMS" into Sweet Forms', created_at: "x", undone: false }] : [] } });
    if (url.pathname === "/api/v2/space/tidy" && request.method() === "POST") {
      merged = true;
      return route.fulfill({ json: { tidy_id: 7 } });
    }
    if (url.pathname === "/api/v2/space/hints/dismiss") {
      dismissed = true;
      return route.fulfill({ json: { dismissed: true } });
    }
    if (url.pathname === "/api/v2/space/tidy/7/undo") {
      merged = false;
      return route.fulfill({ json: { undone: 7 } });
    }
    const match = url.pathname.match(/^\/api\/v2\/space\/(\d+)$/);
    if (match) {
      const found = NODES.find((n) => n.id === Number(match[1]));
      return route.fulfill({
        json: {
          node: { ...found, parent_name: found.parent_id ? "Sweet Forms" : null, created_at: "2026-12-01T00:00:00Z" },
          last_activity: found.last_activity,
          minutes_this_week: found.minutes_this_week,
          summary: ["Added validation messages."],
          days: [{ date: "2026-12-03", minutes: 60 }, { date: "2026-12-02", minutes: 30 }],
          repos: ["SweetOne"],
          children: NODES.filter((n) => n.parent_id === found.id).map((n) => ({ id: n.id, name: n.name, is_new: false, minutes_this_week: n.minutes_this_week })),
          variant_hint: found.id === 3 ? { target_id: 1, target_name: "Sweet Forms" } : null,
          tidy: [],
        },
      });
    }
    return route.fulfill({ status: 404, json: { error: "not mocked" } });
  });
  return calls;
}

test("Space renders the tree and the selected node page", async ({ page }) => {
  await mockSpace(page);
  await page.goto("http://daily.log-inbox.test/space");
  await expect(page.getByRole("link", { name: "Space" })).toHaveAttribute("aria-current", "page");
  await expect(page.locator("#sp-tree .sp-select")).toHaveCount(3);
  await expect(page.locator("#sp-tree .sp-select").first()).toContainText("Sweet Forms");
  await expect(page.locator("#sp-tree .sp-select").first()).toContainText("1.5 h");
  await expect(page.locator("#sp-node h2")).toHaveText("Sweet Forms");
  await expect(page.locator("#sp-node")).toContainText("Added validation messages.");
  await expect(page.locator("#sp-node")).toContainText("SweetOne");
  await page.locator("#sp-tree .sp-select", { hasText: "Builder" }).click();
  await expect(page.locator("#sp-node h2")).toHaveText("Builder");
});

test("Merge shows an undo notice and Undo restores the node", async ({ page }) => {
  const calls = await mockSpace(page);
  await page.goto("http://daily.log-inbox.test/space");
  await page.getByRole("button", { name: "Options for FORMS" }).click();
  await page.getByRole("button", { name: "Merge into…" }).click();
  await expect(page.getByLabel("Merge into")).toHaveValue("1");
  await page.locator(".sp-menu").getByRole("button", { name: "Merge", exact: true }).click();
  const post = calls.find((c) => c.path === "/api/v2/space/tidy" && c.method === "POST");
  expect(post.body).toEqual({ action: "merge", node_id: 3, target_id: 1 });
  await expect(page.locator("#sp-undo")).toContainText("Merged FORMS into Sweet Forms. Its hours now count under Sweet Forms.");
  await expect(page.locator("#sp-tree .sp-select")).toHaveCount(2);
  await page.locator("#sp-undo").getByRole("button", { name: "Undo" }).click();
  expect(calls.some((c) => c.path === "/api/v2/space/tidy/7/undo" && c.method === "POST")).toBe(true);
  await expect(page.locator("#sp-tree .sp-select")).toHaveCount(3);
  await expect(page.locator("#sp-undo")).toBeHidden();
});

test("The Looks like hint opens a merge with the suggested target", async ({ page }) => {
  await mockSpace(page);
  await page.goto("http://daily.log-inbox.test/space");
  await expect(page.locator(".sp-hint")).toContainText("Looks like Sweet Forms?");
  await page.getByRole("button", { name: "Merge FORMS into Sweet Forms" }).click();
  await expect(page.getByLabel("Merge into")).toHaveValue("1");
});

test("Not the same dismisses the hint and keeps both items", async ({ page }) => {
  const calls = await mockSpace(page);
  await page.goto("http://daily.log-inbox.test/space");
  await page.getByRole("button", { name: "FORMS is not the same as Sweet Forms" }).click();
  const post = calls.find((c) => c.path === "/api/v2/space/hints/dismiss");
  expect(post.body).toEqual({ variant_id: 3, target_id: 1 });
  await expect(page.locator(".sp-hint")).toHaveCount(0);
  await expect(page.locator("#sp-tree .sp-select")).toHaveCount(3);
});

test("Escape closes the options menu and returns focus to its button", async ({ page }) => {
  await mockSpace(page);
  await page.goto("http://daily.log-inbox.test/space");
  const more = page.getByRole("button", { name: "Options for FORMS" });
  await more.click();
  await expect(page.locator(".sp-menu")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".sp-menu")).toHaveCount(0);
  await expect(more).toBeFocused();
});

test("A signed-out visit points to Daily", async ({ page }) => {
  await mockSpace(page, { session: 401 });
  await page.goto("http://daily.log-inbox.test/space");
  await expect(page.locator("#sp-signin")).toBeVisible();
  await expect(page.locator("#sp-layout")).toBeHidden();
});
