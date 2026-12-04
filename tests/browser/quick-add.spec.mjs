import { expect, test } from "@playwright/test";
import { readFile } from "node:fs/promises";
import { shellFiles } from "./shell-assets.mjs";

const asset = (name) =>
  readFile(
    new URL(`../../crates/mcp-server/assets/${name}`, import.meta.url),
    "utf8",
  );

const ago = (days) => {
  const date = new Date();
  date.setDate(date.getDate() - days);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;
};
const node = (id, parent_id, kind, name, extra = {}) => ({
  id,
  parent_id,
  kind,
  name,
  origin: "written",
  aliases: [],
  last_activity: null,
  ...extra,
});
const nodes = [
  node(1, null, "group", "Sweet"),
  node(2, 1, "product", "Sweet Next", {
    last_activity: ago(0),
    aliases: ["SweetNext"],
  }),
  node(3, 2, "feature", "Chat", { last_activity: ago(0), origin: "agent" }),
  node(4, 1, "product", "Sweet CRM", { last_activity: ago(1) }),
  node(5, 4, "feature", "Contacts", { last_activity: ago(2) }),
  node(6, 5, "feature", "Import", { last_activity: ago(2) }),
  node(7, null, "product", "Log Inbox", {
    last_activity: ago(3),
    origin: "agent",
  }),
  node(8, null, "product", "Sweet Forms", {
    last_activity: ago(8),
    origin: "imported",
    aliases: ["FORMS"],
  }),
];

async function mockPage(page, { addStatus = 200 } = {}) {
  const calls = [];
  const files = {
    "/time-report": ["text/html", await asset("time-report.html")],
    "/assets/time-report.js": [
      "text/javascript",
      await asset("time-report.js"),
    ],
    "/assets/time-report.css": ["text/css", await asset("time-report.css")],
    ...(await shellFiles()),
  };
  await page.route("http://daily.log-inbox.test/**", async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    if (files[url.pathname]) {
      const [contentType, body] = files[url.pathname];
      return route.fulfill({ status: 200, contentType, body });
    }
    calls.push({
      path: url.pathname,
      method: request.method(),
      body: request.postData() ? request.postDataJSON() : null,
    });
    if (url.pathname === "/api/v2/auth/session")
      return route.fulfill({
        json: { authenticated: true, csrf_token: "csrf" },
      });
    if (url.pathname === "/api/v2/space")
      return route.fulfill({ json: { nodes } });
    if (url.pathname === "/api/v2/time-report")
      return route.fulfill({
        json: {
          from: ago(30),
          to: ago(0),
          timezone: "Europe/Stockholm",
          filters: {
            weekdays_only: true,
            exclude_projects: [],
            exclude_sources: [],
          },
          idle_gap_minutes: 30,
          days: [],
        },
      });
    if (
      url.pathname === "/api/v2/manual-entries" &&
      request.method() === "POST"
    ) {
      if (addStatus !== 200)
        return route.fulfill({
          status: addStatus,
          json: { error: "Add a duration like 45m" },
        });
      return route.fulfill({
        json: {
          event_id: "evt_1",
          entry: {
            date: ago(1),
            minutes: 45,
            path: ["Sweet CRM", "Contacts", "Brand new"],
            description: "customer call",
            date_word: "yesterday",
          },
        },
      });
    }
    if (
      url.pathname === "/api/v2/manual-entries/evt_1" &&
      request.method() === "DELETE"
    )
      return route.fulfill({ json: { deleted: true } });
    return route.fulfill({ status: 404, json: { error: "not mocked" } });
  });
  return calls;
}

const options = (page) => page.getByRole("option");

test("[Sw lists matching products, recent first, with aliases and a Create option", async ({
  page,
}) => {
  await mockPage(page);
  await page.goto("http://daily.log-inbox.test/time-report");
  const input = page.getByRole("combobox", { name: "Manual entry" });
  await input.fill("[Sw");
  await expect(input).toHaveAttribute("aria-expanded", "true");
  await expect(options(page)).toHaveText([
    /Sweet Next\s*active today/,
    /Sweet CRM\s*1d ago/,
    /Sweet Forms\s*8d ago/,
    /Create product “Sw”/,
  ]);
  await expect(options(page).first()).toHaveAttribute("aria-selected", "true");
  await input.fill("[sweetn");
  await expect(options(page).first()).toContainText("Sweet Next");
  await expect(options(page).first()).toContainText("also called SweetNext");
  await input.press("Escape");
  await expect(input).toHaveAttribute("aria-expanded", "false");
});

test("Arrow keys and Enter pick a product, then features step deeper at any depth", async ({
  page,
}) => {
  await mockPage(page);
  await page.goto("http://daily.log-inbox.test/time-report");
  const input = page.getByRole("combobox", { name: "Manual entry" });
  await input.fill("[Sw");
  await input.press("ArrowDown");
  await input.press("Enter");
  await expect(input).toHaveValue("[Sweet CRM › ");
  await expect(options(page)).toHaveText([
    /Contacts\s*2d ago/,
    /Create a new feature under Sweet CRM/,
  ]);
  await input.press("Tab");
  await expect(input).toHaveValue("[Sweet CRM › Contacts › ");
  await expect(options(page).first()).toContainText("Import");
  await input.press("Enter");
  await expect(input).toHaveValue("[Sweet CRM › Contacts › Import] ");
  await expect(page.locator("#qa-preview")).toContainText(
    "Add a duration like 45m",
  );
  await input.pressSequentially("call 30m");
  await expect(page.locator("#qa-preview")).toContainText(
    "= 0.5 h · Sweet CRM › Contacts › Import",
  );
  // The slash steps one level deeper as well, and groups are never offered.
  await input.fill("[Sweet CRM / ");
  await expect(options(page).first()).toContainText("Contacts");
  await input.fill("[Sweet");
  await expect(options(page).filter({ hasText: /^Sweet$/ })).toHaveCount(0);
});

test("A new name becomes a Create option and is marked new in the preview", async ({
  page,
}) => {
  await mockPage(page);
  await page.goto("http://daily.log-inbox.test/time-report");
  const input = page.getByRole("combobox", { name: "Manual entry" });
  await input.fill("[Sweet CRM › Onboarding");
  await expect(options(page)).toHaveText([
    "Create “Onboarding” under Sweet CRM",
  ]);
  await input.press("Enter");
  await expect(input).toHaveValue("[Sweet CRM › Onboarding] ");
  await input.pressSequentially("kickoff 1h30");
  await expect(page.locator("#qa-preview")).toContainText(
    "= 1.5 h · Sweet CRM › Onboarding (new)",
  );
});

test("Two durations show chips and picking one keeps it; sprint 5 is not a duration", async ({
  page,
}) => {
  const calls = await mockPage(page);
  await page.goto("http://daily.log-inbox.test/time-report");
  const input = page.getByRole("combobox", { name: "Manual entry" });
  await input.fill("[Sweet CRM › Onboarding] customer call 45m 1h30 yesterday");
  await expect(page.locator("#qa-preview")).toContainText(
    "2 durations found, pick one",
  );
  await expect(
    page.getByRole("button", { name: "45m = 0.75 h" }),
  ).toBeVisible();
  await page.getByRole("button", { name: "1h30 = 1.5 h" }).click();
  await expect(input).toHaveValue(
    "[Sweet CRM › Onboarding] customer call 1h30 yesterday",
  );
  await expect(page.locator("#qa-preview")).toContainText("(yesterday)");
  await input.fill("sprint 5");
  await expect(page.locator("#qa-preview")).toContainText(
    "Add a duration like 45m",
  );
  await page.getByRole("button", { name: "Add", exact: true }).click();
  await expect(page.locator("#qa-error")).toHaveText(
    "Add a duration like 45m first.",
  );
  expect(
    calls.filter((call) => call.path === "/api/v2/manual-entries"),
  ).toHaveLength(0);
});

test("Add posts the line, lists the entry as added by you and Undo removes it", async ({
  page,
}) => {
  const calls = await mockPage(page);
  await page.goto("http://daily.log-inbox.test/time-report");
  const input = page.getByRole("combobox", { name: "Manual entry" });
  await input.fill(
    "[Sweet CRM › Contacts › Brand new] customer call 45m yesterday",
  );
  await input.press("Enter");
  await expect(page.locator("#qa-live")).toHaveText("Added to the report.");
  const post = calls.find(
    (call) => call.path === "/api/v2/manual-entries" && call.method === "POST",
  );
  expect(post.body).toEqual({
    line: "[Sweet CRM › Contacts › Brand new] customer call 45m yesterday",
  });
  await expect(input).toHaveValue("");
  const added = page.locator(".qa-added-row");
  await expect(added).toContainText("0.75 h");
  await expect(added).toContainText("Sweet CRM › Contacts › Brand new");
  await expect(added).toContainText("added by you");
  await added.getByRole("button", { name: /Undo/ }).click();
  await expect(page.locator("#qa-live")).toHaveText("Entry removed.");
  await expect(page.locator(".qa-added-row")).toHaveCount(0);
  expect(
    calls.some(
      (call) =>
        call.method === "DELETE" &&
        call.path === "/api/v2/manual-entries/evt_1",
    ),
  ).toBe(true);
  expect(
    calls.filter((call) => call.path === "/api/v2/time-report").length,
  ).toBeGreaterThanOrEqual(3);
});

test("A refused line shows the server message and keeps the text", async ({
  page,
}) => {
  await mockPage(page, { addStatus: 400 });
  await page.goto("http://daily.log-inbox.test/time-report");
  const input = page.getByRole("combobox", { name: "Manual entry" });
  await input.fill("customer call 45m");
  await input.press("Enter");
  await expect(page.locator("#qa-error")).toHaveText(
    "Not added: Add a duration like 45m",
  );
  await expect(input).toHaveValue("customer call 45m");
});
