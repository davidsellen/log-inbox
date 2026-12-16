import { expect, test } from "@playwright/test";
import { readFile } from "node:fs/promises";
import { shellFiles } from "./shell-assets.mjs";

const asset = (name) =>
  readFile(new URL(`../../crates/mcp-server/assets/${name}`, import.meta.url), "utf8");

function row(overrides) {
  return {
    key: "app\u001f57418",
    date: "2026-11-04",
    project: "app",
    work_item: null,
    description: "Fixed the export timeout.",
    description_source: "activity",
    observed_minutes: 90,
    first_seen: "2026-11-04T08:00:00Z",
    last_seen: "2026-11-04T09:35:00Z",
    event_ids: ["e1", "e2"],
    flags: ["estimate", "no_daily_note"],
    override_minutes: null,
    override_description: null,
    manual: false,
    space_path: [],
    ...overrides,
  };
}

const chat = ["Sweet Next", "Chat"];
const esign = ["Sweet Forms", "E-signing"];

function days() {
  return [
    {
      date: "2026-11-04",
      observed_minutes: 150,
      excluded_events: 0,
      truncated: false,
      rows: [
        row({ key: "forms\u001fa", date: "2026-11-04", project: "Sweet Forms", observed_minutes: 120, description: "Scrive callback", space_path: esign }),
        row({ key: "forms\u001fb", date: "2026-11-04", project: "Sweet Forms", observed_minutes: 30, description: "Form layout", space_path: ["Sweet Forms"] }),
        row({ key: "pings\u001f", date: "2026-11-04", project: "pings", observed_minutes: null, flags: ["estimate", "lifecycle_only"], description: "Session activity only", space_path: [] }),
      ],
    },
    {
      date: "2026-11-03",
      observed_minutes: 60,
      excluded_events: 0,
      truncated: false,
      rows: [
        row({ key: "next\u001fa", date: "2026-11-03", project: "Sweet Next", observed_minutes: 60, override_minutes: 120, description: "Threads", space_path: chat }),
        row({ key: "crm\u001fm1", date: "2026-11-03", project: "Sweet CRM", observed_minutes: 45, description: "customer call", space_path: ["Sweet CRM", "Onboarding"], manual: true, event_ids: ["m1"], flags: ["manual"] }),
      ],
    },
    {
      date: "2026-11-02",
      observed_minutes: 90,
      excluded_events: 0,
      truncated: false,
      rows: [
        row({ key: "next\u001fb", date: "2026-11-02", project: "Sweet Next", observed_minutes: 60, description: "Search", space_path: chat }),
        row({ key: "next\u001fc", date: "2026-11-02", project: "Sweet Next", observed_minutes: 30, description: "Unread count", space_path: chat }),
        row({ key: "codex\u001f", date: "2026-11-02", project: "codex", observed_minutes: 30, description: "Unplaced session", space_path: [] }),
      ],
    },
  ];
}

async function mockTimeReport(page, { session = 200, reportDays = days() } = {}) {
  await page.clock.setFixedTime(new Date("2026-11-04T10:00:00"));
  const calls = [];
  const report = {
    from: "2026-11-01",
    to: "2026-11-30",
    timezone: "Europe/Stockholm",
    filters: { weekdays_only: true, exclude_projects: [], exclude_sources: [] },
    idle_gap_minutes: 30,
    days: reportDays,
  };
  const files = {
    "/time-report": ["text/html", await asset("time-report.html")],
    "/assets/time-report.js": ["text/javascript", await asset("time-report.js")],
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
    calls.push({ path: url.pathname, method: request.method(), query: url.search, body: request.postData() ? request.postDataJSON() : null });
    if (url.pathname === "/api/v2/auth/session")
      return route.fulfill(session === 200 ? { json: { authenticated: true, csrf_token: "csrf" } } : { status: session, json: { error: "no" } });
    if (url.pathname === "/api/v2/time-report") return route.fulfill({ json: report });
    if (url.pathname === "/api/v2/time-report/override") return route.fulfill({ json: { saved: true } });
    if (url.pathname === "/api/v2/time-report/rewrite")
      return route.fulfill({ json: { rows: [{ key: "forms\u001fa", description: "Fixed the signing callback." }], skipped_keys: ["forms\u001fb"], model: "gpt-test" } });
    return route.fulfill({ status: 404, json: { error: "not mocked" } });
  });
  return calls;
}

const url = "http://daily.log-inbox.test/time-report?week=2026-W45&view=days";

test("Days view groups by Space with subtotals, collapses single entries and edits hours", async ({ page }) => {
  const calls = await mockTimeReport(page);
  await page.goto(url);
  const wed = page.locator("#day-2026-11-04");
  await expect(wed.locator(".ds")).toHaveText("Reported 2.5 h · agents active about 2.5 h · added by you 0 h");
  await expect(page.locator("#day-2026-11-03 .ds")).toHaveText("Reported 2.75 h · agents active about 1 h · added by you 0.75 h");
  // Newest two days are open; the third is closed.
  await expect(page.locator("#day-2026-11-02 .dh")).toHaveAttribute("aria-expanded", "false");
  // Product with its own hours and one feature: a node with subtotal, then a one-line E-signing entry.
  await expect(wed.locator(".nh .tg")).toHaveText("Sweet Forms");
  await expect(wed.locator("[data-node-sum]")).toHaveText("2.5 h");
  await expect(wed.locator(".er")).toHaveCount(2);
  await expect(wed.locator(".er").filter({ hasText: "E-signing" })).toContainText("Scrive callback");
  // Session-only rows do not show.
  await expect(page.getByText("Session activity only")).toHaveCount(0);
  // One-line nodes: Sweet Next > Chat has a single entry, so no Chat header.
  const tue = page.locator("#day-2026-11-03");
  await expect(tue.locator(".er").filter({ hasText: "Chat" }).locator(".pill")).toHaveText("edited");
  await expect(tue.locator(".er").filter({ hasText: "Onboarding" }).locator(".pill")).toHaveText("added by you");
  // Edit hours: saved as an override, pill changes, header total follows.
  const input = wed.getByRole("textbox", { name: /Hours for E-signing/ });
  await expect(input).toHaveValue("2 h");
  await input.fill("1.1");
  await input.press("Enter");
  const save = calls.find((call) => call.path === "/api/v2/time-report/override");
  expect(save.body).toEqual({ date: "2026-11-04", key: "forms\u001fa", minutes: 60, description: null });
  await expect(wed.locator(".er").filter({ hasText: "E-signing" }).locator(".pill")).toHaveText("edited");
  await expect(wed.locator(".ds b").first()).toHaveText("1.5 h");
  await expect(page.locator("#tr-status")).toContainText("Rounded to 1 h");
  // Esc cancels.
  await input.fill("5");
  await input.press("Escape");
  await expect(input).toHaveValue("1 h");
  expect(calls.filter((call) => call.path === "/api/v2/time-report/override")).toHaveLength(1);
});

test("Descriptions edit inline, edited hours can be reset and AI rewrites offer undo", async ({ page }) => {
  const calls = await mockTimeReport(page);
  await page.goto(url);
  const puts = () => calls.filter((call) => call.path === "/api/v2/time-report/override");
  const tue = page.locator("#day-2026-11-03");
  // Reset returns an edited row to its estimate.
  await tue.getByRole("button", { name: /Use estimated hours for Chat/ }).click();
  expect(puts().pop().body).toEqual({ date: "2026-11-03", key: "next\u001fa", minutes: null, description: null });
  await expect(tue.getByRole("textbox", { name: /Hours for Chat/ })).toHaveValue("1 h");
  await expect(tue.getByRole("button", { name: /Use estimated hours/ })).toBeHidden();
  // Click the text, edit, Enter saves.
  const wed = page.locator("#day-2026-11-04");
  await wed.getByRole("button", { name: "Scrive callback" }).click();
  const area = wed.getByRole("textbox", { name: /^Description for/ });
  await area.fill("My own words");
  await area.press("Enter");
  expect(puts().pop().body).toEqual({ date: "2026-11-04", key: "forms\u001fa", minutes: null, description: "My own words" });
  await expect(wed.getByRole("button", { name: "My own words" })).toBeVisible();
  // Rewrite day, then undo.
  await wed.getByRole("button", { name: /Rewrite descriptions for/ }).click();
  const rewrite = calls.find((call) => call.path === "/api/v2/time-report/rewrite");
  expect(rewrite.body).toEqual({ date: "2026-11-04", keys: [], force: false });
  await expect(page.locator("#tr-status")).toContainText("Rewrote 1 with gpt-test. Kept 1");
  await expect(wed.getByRole("button", { name: "Fixed the signing callback." })).toBeVisible();
  await page.locator("#tr-status").getByRole("button", { name: "Undo" }).click();
  await expect(wed.getByRole("button", { name: "My own words" })).toBeVisible();
});

test("Other rows say they are not placed yet and offer no placing control", async ({ page }) => {
  await mockTimeReport(page);
  await page.goto(url);
  await page.locator("#day-2026-11-02 .dh").click();
  const other = page.locator("#day-2026-11-02 .er").filter({ hasText: "Other" });
  await expect(other).toContainText("not placed yet · still counts");
  await expect(page.locator("select")).toHaveCount(0);
});

test("Week view shows the Space grid, edits single cells and jumps to Days from multi cells", async ({ page }) => {
  const calls = await mockTimeReport(page);
  await page.goto(url);
  await page.getByRole("button", { name: "Week", exact: true }).click();
  await expect(page.locator("#tr-range")).toHaveText("Week 45");
  const table = page.locator("#tr-body table");
  await expect(table.locator("thead th")).toHaveText(["Space", "Mon 2", "Tue 3", "Wed 4", "Thu 5", "Fri 6", "Sat 7", "Sun 8", "Total"]);
  // Product row sums, General holds the parent's own hours.
  const forms = table.locator("tbody tr").filter({ has: page.getByRole("button", { name: "Sweet Forms", exact: true }) });
  await expect(forms.locator("td").nth(2)).toHaveText("2.5");
  await expect(forms.locator("td.tot")).toHaveText("2.5");
  await expect(table.locator("tbody tr").filter({ hasText: "General" }).locator("td.tot")).toHaveText("0.5");
  // Several entries on a day: a button with a count; single entry: an input.
  const chatRow = table.locator("tbody tr").filter({ hasText: /^Chat/ });
  await expect(chatRow.locator("td").nth(0)).toContainText("1.5");
  await expect(chatRow.locator("td").nth(0).locator(".wv")).toContainText("×2");
  const tuesday = chatRow.locator("td").nth(1).locator("input");
  await expect(tuesday).toHaveValue("2");
  // Footer and target.
  await expect(page.locator("#tr-grand")).toHaveText("7.25");
  await expect(page.locator("#tr-target")).toHaveText("7.25 of 40 h this week · 32.75 h left");
  // Enter saves and the estimate becomes edited; totals follow.
  const wedChat = table.locator("tbody tr").filter({ hasText: /^E-signing/ }).locator("td").nth(2).locator("input");
  await wedChat.fill("3");
  await wedChat.press("Enter");
  const save = calls.filter((call) => call.path === "/api/v2/time-report/override").pop();
  expect(save.body).toEqual({ date: "2026-11-04", key: "forms\u001fa", minutes: 180, description: null });
  await expect(page.locator("#tr-grand")).toHaveText("8.25");
  // Esc cancels without saving.
  const before = calls.filter((call) => call.path === "/api/v2/time-report/override").length;
  await tuesday.fill("9");
  await tuesday.press("Escape");
  await expect(tuesday).toHaveValue("2");
  expect(calls.filter((call) => call.path === "/api/v2/time-report/override")).toHaveLength(before);
  // A multi-entry cell jumps to that day in Days view.
  await chatRow.locator("td").nth(0).locator(".wv").click();
  await expect(page.getByRole("button", { name: "Days", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator("#day-2026-11-02 .dh")).toHaveAttribute("aria-expanded", "true");
});

test("Copy and CSV keep working and the Space column is part of the copied table", async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText: async (text) => { window.copied = text; } },
    });
  });
  await mockTimeReport(page);
  await page.goto(url);
  await page.locator("#tr-export-open").click();
  await expect(page.locator("#tr-copy")).toBeVisible();
  await page.locator("#tr-copy").click();
  await expect(page.locator("#tr-status")).toContainText("Copied 7 rows");
  const text = await page.evaluate(() => window.copied);
  expect(text.split("\n")[0]).toBe("Date\tSpace\tProject\tWork item\tHours\tDescription");
  expect(text).toContain("2026-11-04\tSweet Forms › E-signing\tSweet Forms\t\t2\tScrive callback");
  expect(text).toContain("2026-11-02\tOther\tcodex");
  await expect(page.locator("#tr-csv")).toBeEnabled();
});

test("The footer links to the full glossary", async ({ page }) => {
  await mockTimeReport(page);
  await page.goto(url);
  await expect(page.getByRole("link", { name: "What do these words mean?" })).toHaveAttribute("href", "/glossary");
});

test("Changed filters mark exports stale and signed-out sessions hide the form", async ({ page }) => {
  await mockTimeReport(page);
  await page.goto(url);
  await page.locator("#tr-custom summary").click();
  await page.locator("#tr-exclude").fill("tools");
  await expect(page.locator("#tr-stale")).toBeVisible();
  await expect(page.locator("#tr-csv")).toBeDisabled();
  await page.locator("#tr-from").fill("2026-09-01");
  await page.getByRole("button", { name: "Show report" }).click();
  await expect(page.locator("#tr-form-error")).toHaveText("Choose up to 31 days.");
});

test("A signed-out visit points to Daily instead of showing a dead form", async ({ page }) => {
  await mockTimeReport(page, { session: 401 });
  await page.goto(url);
  await expect(page.locator("#li-notices [data-notice='signedout']")).toBeVisible();
  await expect(page.locator("#tr-controls")).toBeHidden();
});


test("Time report names the retained reviewed revision and preserves an owner description override", async ({ page }) => {
  const reportDays = days();
  reportDays[0].reviewed_revision_number = 3;
  reportDays[0].current_revision_number = 4;
  reportDays[0].rows[0].description_source = "daily_note";
  reportDays[0].rows[0].override_description = "Owner description remains intact";
  await mockTimeReport(page, { reportDays });
  await page.goto(url);
  const entry = page.locator("#day-2026-11-04 .er").filter({ hasText: "Owner description remains intact" });
  await expect(entry).toContainText("Reviewed summary · revision 3 · newer draft revision 4 not reviewed · your description override retained");
  await expect(entry).not.toContainText("Reviewed summary · revision 4");
});
