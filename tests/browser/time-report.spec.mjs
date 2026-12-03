import { expect, test } from "@playwright/test";
import { readFile } from "node:fs/promises";

const asset = (name) =>
  readFile(new URL(`../../crates/mcp-server/assets/${name}`, import.meta.url), "utf8");

function row(overrides) {
  return {
    key: "app\u001f57418",
    date: "2026-11-04",
    project: "app",
    work_item: "57418",
    description: "Fixed the export timeout.",
    description_source: "activity",
    observed_minutes: 95,
    first_seen: "2026-11-04T08:00:00Z",
    last_seen: "2026-11-04T09:35:00Z",
    event_ids: ["e1", "e2"],
    flags: ["estimate", "no_daily_note"],
    override_minutes: null,
    override_description: null,
    ...overrides,
  };
}

async function mockTimeReport(page, { session = 200 } = {}) {
  const calls = [];
  const report = {
    from: "2026-11-01",
    to: "2026-11-30",
    timezone: "Europe/Stockholm",
    filters: { weekdays_only: true, exclude_projects: [], exclude_sources: [] },
    idle_gap_minutes: 30,
    days: [
      {
        date: "2026-11-04",
        observed_minutes: 95,
        excluded_events: 0,
        truncated: false,
        rows: [
          row({}),
          row({ key: "tools\u001f", project: "tools", work_item: null, description: "Notes", observed_minutes: 20, override_description: "My own words" }),
          row({ key: "pings\u001f", project: "pings", work_item: null, observed_minutes: null, flags: ["estimate", "lifecycle_only"], description: "Session activity only; no work summary was reported." }),
        ],
      },
    ],
  };
  const files = {
    "/time-report": ["text/html", await asset("time-report.html")],
    "/assets/time-report.js": ["text/javascript", await asset("time-report.js")],
    "/assets/time-report.css": ["text/css", await asset("time-report.css")],
    "/assets/daily.css": ["text/css", await asset("daily.css")],
  };
  await page.route("http://daily.log-inbox.test/**", async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    if (files[url.pathname]) {
      const [contentType, body] = files[url.pathname];
      return route.fulfill({ status: 200, contentType, body });
    }
    calls.push({ path: url.pathname, method: request.method(), query: url.search, body: request.postData() ? request.postDataJSON() : null });
    if (url.pathname === "/api/v2/auth/session")
      return route.fulfill(session === 200 ? { json: { authenticated: true, csrf_token: "csrf" } } : { status: session, json: { error: "no" } });
    if (url.pathname === "/api/v2/time-report") return route.fulfill({ json: report });
    if (url.pathname === "/api/v2/time-report/override") return route.fulfill({ json: { saved: true } });
    if (url.pathname === "/api/v2/time-report/rewrite")
      return route.fulfill({ json: { rows: [{ key: "app\u001f57418", description: "Fixed a slow export for customers." }], skipped_keys: ["tools\u001f"], model: "gpt-test" } });
    return route.fulfill({ status: 404, json: { error: "not mocked" } });
  });
  return calls;
}

test("Time report shows work rows, hides session-only rows and saves quarter-hour owner hours", async ({ page }) => {
  const calls = await mockTimeReport(page);
  await page.goto("http://daily.log-inbox.test/time-report");
  await expect(page.locator(".tr-row")).toHaveCount(2);
  await expect(page.getByRole("button", { name: "Show 1 session-only row" })).toBeVisible();
  await expect(page.locator("#tr-copy")).toHaveText("Copy 2 rows");
  await expect(page.locator("[data-day-total]")).toHaveText("Reported 2.00 h · agents active about 1.50 h");
  const hoursInput = page.getByLabel("Hours for app #57418, Wed, 4 Nov").or(page.getByRole("spinbutton").first());
  await hoursInput.fill("1.1");
  await hoursInput.press("Tab");
  await expect(page.locator(".tr-row").first()).toContainText("Rounded to 1.00 h.");
  const save = calls.find((call) => call.path === "/api/v2/time-report/override");
  expect(save.body).toEqual({ date: "2026-11-04", key: "app\u001f57418", minutes: 60, description: null });
  await expect(page.locator(".tr-row").first()).toContainText("est. 1.50 h");
  await expect(page.getByRole("button", { name: "Use estimated hours" })).toBeVisible();
});

test("Rewrite day with AI keeps the owner's own text and offers undo", async ({ page }) => {
  const calls = await mockTimeReport(page);
  await page.goto("http://daily.log-inbox.test/time-report");
  await page.locator(".tr-day-actions button").click();
  const rewrite = calls.find((call) => call.path === "/api/v2/time-report/rewrite");
  expect(rewrite.body).toEqual({ date: "2026-11-04", keys: [], force: false });
  await expect(page.locator(".tr-day-actions")).toContainText("Rewrote 1 with gpt-test. Kept 1");
  await expect(page.locator('[data-source="ai"] textarea')).toHaveValue("Fixed a slow export for customers.");
  await expect(page.locator(".tr-row").nth(1).locator("textarea")).toHaveValue("My own words");
  await page.locator(".tr-day-actions").getByRole("button", { name: "Undo" }).click();
  await expect(page.locator(".tr-row").first().locator("textarea")).toHaveValue("Fixed the export timeout.");
});

test("Changed filters mark exports stale and signed-out sessions hide the form", async ({ page }) => {
  await mockTimeReport(page);
  await page.goto("http://daily.log-inbox.test/time-report");
  await expect(page.locator("#tr-csv")).toBeEnabled();
  await page.locator("#tr-exclude").fill("tools");
  await expect(page.locator("#tr-stale")).toBeVisible();
  await expect(page.locator("#tr-csv")).toBeDisabled();
  await page.locator("#tr-from").fill("2026-09-01");
  await page.getByRole("button", { name: "Show report" }).click();
  await expect(page.locator("#tr-form-error")).toHaveText("Choose up to 31 days.");
});

test("A signed-out visit points to Daily instead of showing a dead form", async ({ page }) => {
  await mockTimeReport(page, { session: 401 });
  await page.goto("http://daily.log-inbox.test/time-report");
  await expect(page.locator("#tr-signin")).toBeVisible();
  await expect(page.locator("#tr-controls")).toBeHidden();
});
