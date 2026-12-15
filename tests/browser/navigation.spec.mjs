import { expect, test } from "@playwright/test";
import { readFile } from "node:fs/promises";

// The navigation standard (docs/navigation.md) across every page: the shared
// header, footer and keys, history on Space and Time report, and old addresses.

const ORIGIN = "http://daily.log-inbox.test";
const asset = (name) =>
  readFile(new URL(`../../crates/mcp-server/assets/${name}`, import.meta.url), "utf8");

const glossaryPage = (await asset("glossary.html")).replace(
  "{{CONTENT}}",
  "<h1>Glossary</h1><h3>Estimate</h3><p>Hours.</p><h3>Keys</h3><p>Shortcuts.</p>",
);
const pages = {
  "/": await asset("daily.html"),
  "/settings": await asset("daily.html"),
  "/space": await asset("space.html"),
  "/time-report": await asset("time-report.html"),
  "/glossary": glossaryPage,
};
const assetNames = [
  "daily.js", "daily-navigation.js", "daily-helpers.js", "daily-recap.js", "quick-add.js",
  "daily-references.js", "daily-kb.js", "daily-settings.js", "daily-generation.js",
  "daily-history.js", "daily-dashboard.js", "daily-rail.js", "shell.js", "shell.css",
  "daily.css", "space.js", "space.css", "time-report.js", "time-report.css",
  "glossary.css", "glossary.js",
];
const files = Object.fromEntries(await Promise.all(assetNames.map(async (name) => [name, await asset(name)])));

const node = (id, parent_id, kind, name, origin = "imported") => ({
  id, parent_id, kind, name, origin, is_new: false, has_body: false, old: false,
  aliases: [], last_activity: "2026-12-03", minutes_this_week: 0, reports: 0,
});
const nodes = [
  node(1, null, "product", "Sweet Forms"),
  node(2, null, "product", "Sweet Next"),
  node(3, null, "product", "Log Inbox"),
];

function reportFor(from, to) {
  const days = [];
  for (let day = new Date(`${from}T12:00:00Z`); day <= new Date(`${to}T12:00:00Z`); day.setUTCDate(day.getUTCDate() + 1)) {
    const date = day.toISOString().slice(0, 10);
    const dow = day.getUTCDay();
    days.push({
      date, observed_minutes: 60, excluded_events: 0, truncated: false,
      rows: dow === 0 || dow === 6 ? [] : [{
        key: `forms\u001f${date}`, date, project: "Sweet Forms", work_item: null,
        description: "Worked on it.", description_source: "activity", observed_minutes: 60,
        first_seen: `${date}T08:00:00Z`, last_seen: `${date}T09:00:00Z`, event_ids: ["e"],
        flags: ["estimate"], override_minutes: null, override_description: null,
        manual: false, space_path: ["Sweet Forms"],
      }],
    });
  }
  return { from, to, timezone: "Europe/Stockholm", filters: { weekdays_only: false, exclude_projects: [], exclude_sources: [] }, idle_gap_minutes: 30, days };
}

async function mock(page, { signedIn = true, latest = new Date(Date.now() - 4 * 60000).toISOString() } = {}) {
  await page.route(`${ORIGIN}/**`, async (route) => {
    const url = new URL(route.request().url());
    const p = url.pathname;
    if (pages[p]) return route.fulfill({ status: 200, contentType: "text/html", body: pages[p] });
    if (p.startsWith("/assets/") && files[p.slice(8)])
      return route.fulfill({ status: 200, contentType: p.endsWith(".css") ? "text/css" : "text/javascript", body: files[p.slice(8)] });
    if (p === "/api/v2/auth/session")
      return route.fulfill(signedIn ? { json: { authenticated: true, csrf_token: "csrf" } } : { status: 401, json: { error: "no" } });
    if (p === "/api/v2/activity/latest") return route.fulfill({ json: { latest_received_at: latest } });
    if (p === "/api/v2/space") return route.fulfill({ json: { nodes, fresh: [], import: { vault_connected: false } } });
    if (p === "/api/v2/space/suggestions") return route.fulfill({ json: { suggestions: [] } });
    if (p === "/api/v2/space/removed") return route.fulfill({ json: { removed: [] } });
    const detail = p.match(/^\/api\/v2\/space\/(\d+)$/);
    if (detail)
      return route.fulfill({
        json: {
          node: { ...nodes[Number(detail[1]) - 1], body_md: "", updated_at: "2026-12-03T10:00:00Z" },
          repos: [], recent: [], linked_from: [], minutes_this_week: 0, has_history: false,
        },
      });
    if (p === "/api/v2/time-report") return route.fulfill({ json: reportFor(url.searchParams.get("from"), url.searchParams.get("to")) });
    return route.fulfill({ status: 404, json: { error: "not mocked" } });
  });
}

const PAGES = [
  ["/", "Daily"],
  ["/space", "Space"],
  ["/time-report", "Time report"],
  ["/settings", "Settings"],
  ["/glossary", null],
];

test("Every page has the same header with real links and marks the current page", async ({ page }) => {
  await mock(page, { signedIn: false });
  for (const [path, current] of PAGES) {
    await page.goto(`${ORIGIN}${path}`);
    const nav = page.getByRole("navigation", { name: "Pages" });
    await expect(nav.getByRole("link")).toHaveText(["Daily", "Space", "Time report"]);
    await expect(nav.getByRole("link", { name: "Daily" })).toHaveAttribute("href", "/");
    await expect(nav.getByRole("link", { name: "Space" })).toHaveAttribute("href", "/space");
    await expect(nav.getByRole("link", { name: "Time report" })).toHaveAttribute("href", "/time-report");
    await expect(page.getByRole("link", { name: "Log Inbox" })).toHaveAttribute("href", "/");
    const settings = page.locator("header").getByRole("link", { name: "Settings", exact: true });
    await expect(settings).toHaveAttribute("href", "/settings");
    await expect(page.locator("header [aria-current='page']")).toHaveCount(current ? 1 : 0);
    if (current) {
      const active = page.locator("header [aria-current='page']");
      await expect(active).toHaveAccessibleName(current);
      await expect(active).toHaveCSS("border-bottom-color", "rgb(62, 196, 138)");
    }
    // The rail and the shared footer are on every page, even when signed out.
    await expect(page.getByRole("navigation").filter({ has: page.locator(".li-ri") })).toHaveCount(1);
    await expect(page.locator("footer")).toContainText("What do these words mean?");
  }
});

test("Signed-out pages show one sign-in notice that keeps the URL", async ({ page }) => {
  await mock(page, { signedIn: false });
  for (const path of ["/space", "/time-report?week=2026-W48&view=week"]) {
    await page.goto(`${ORIGIN}${path}`);
    const notice = page.locator("#li-notices [data-notice='signedout']");
    await expect(notice).toContainText("You're signed out.");
    await expect(notice.getByRole("button", { name: "Sign in" })).toBeVisible();
    await expect(page).toHaveURL(`${ORIGIN}${path}`);
  }
});

test("The footer links the glossary, shows the last agent report and opens Keys", async ({ page }) => {
  await mock(page);
  await page.goto(`${ORIGIN}/time-report`);
  const footer = page.locator("footer");
  await expect(footer.getByRole("link", { name: "What do these words mean?" })).toHaveAttribute("href", "/glossary");
  await expect(footer).toContainText("Last agent report 4 min ago");
  const keys = footer.getByRole("button", { name: "Keys" });
  await keys.click();
  const pop = page.locator("#li-keys");
  await expect(pop).toBeVisible();
  await expect(pop.locator(".kbd")).toHaveText(["n", "/", "[", "]"]);
  await page.keyboard.press("Escape");
  await expect(pop).toBeHidden();
});

test("Offline shows one notice, keeps typing and retries", async ({ page }) => {
  await mock(page);
  await page.route(`${ORIGIN}/api/v2/auth/session`, (route) => route.abort());
  await page.goto(`${ORIGIN}/space`);
  const notice = page.locator("#li-notices [data-notice='offline']");
  await expect(notice).toHaveText("Can't reach Log Inbox. Nothing is lost; your typing is kept.Try again");
  await page.unroute(`${ORIGIN}/api/v2/auth/session`);
  await page.route(`${ORIGIN}/api/v2/auth/session`, (route) => route.fulfill({ json: { authenticated: true, csrf_token: "csrf" } }));
  await notice.getByRole("button", { name: "Try again" }).click();
  await expect(page.getByRole("tree")).toBeVisible();
  await expect(notice).toHaveCount(0);
});

test("Space writes ?node= on selection and Back returns to the previous page", async ({ page }) => {
  await mock(page);
  await page.goto(`${ORIGIN}/space`);
  await page.getByRole("treeitem", { name: /Sweet Forms/ }).click();
  await expect(page).toHaveURL(/\/space\?node=1$/);
  await expect(page.getByRole("heading", { name: "Sweet Forms", level: 1 })).toBeVisible();
  await page.getByRole("treeitem", { name: /Sweet Next/ }).click();
  await expect(page).toHaveURL(/\/space\?node=2$/);
  await expect(page.getByRole("heading", { name: "Sweet Next", level: 1 })).toBeVisible();
  await page.goBack();
  await expect(page).toHaveURL(/\/space\?node=1$/);
  await expect(page.getByRole("heading", { name: "Sweet Forms", level: 1 })).toBeVisible();
  await page.goForward();
  await expect(page).toHaveURL(/\/space\?node=2$/);
  await expect(page.getByRole("heading", { name: "Sweet Next", level: 1 })).toBeVisible();
});

test("Time report keeps week, view and space in the URL; places push, toggles replace", async ({ page }) => {
  await mock(page);
  await page.goto(`${ORIGIN}/time-report?week=2026-W48&view=days`);
  await expect(page.locator("#tr-range")).toHaveText("Week 48");
  await expect(page.locator("#day-2026-11-27")).toBeVisible();
  // A toggle replaces: Back does not step through it.
  await page.getByRole("button", { name: "Week", exact: true }).click();
  await expect(page).toHaveURL(`${ORIGIN}/time-report?week=2026-W48&view=week`);
  await page.getByRole("radio", { name: "Sweet Forms" }).click();
  await expect(page).toHaveURL(`${ORIGIN}/time-report?week=2026-W48&view=week&space=sweet-forms`);
  // Choosing another week pushes.
  await page.getByRole("button", { name: "Next week" }).click();
  await expect(page).toHaveURL(`${ORIGIN}/time-report?week=2026-W49&view=week&space=sweet-forms`);
  await expect(page.locator("#tr-range")).toHaveText("Week 49");
  await page.goBack();
  await expect(page).toHaveURL(`${ORIGIN}/time-report?week=2026-W48&view=week&space=sweet-forms`);
  await expect(page.locator("#tr-range")).toHaveText("Week 48");
  await expect(page.getByRole("radio", { name: "Sweet Forms" })).toHaveAttribute("aria-checked", "true");
  // The rail lists weeks with links and hours; "All" shows everything again.
  await page.getByRole("radio", { name: "All" }).click();
  await expect(page).toHaveURL(`${ORIGIN}/time-report?week=2026-W48&view=week`);
  await expect(page.locator("#tr-weeks a")).toHaveCount(6);
});

test("The keys: / filters, [ ] step the week, n opens Daily; ignored while typing or in a dialog", async ({ page }) => {
  await mock(page);
  await page.goto(`${ORIGIN}/time-report?week=2026-W48&view=days`);
  await expect(page.locator("#tr-range")).toHaveText("Week 48");
  await page.keyboard.press("]");
  await expect(page).toHaveURL(/week=2026-W49/);
  await page.keyboard.press("[");
  await page.keyboard.press("[");
  await expect(page).toHaveURL(/week=2026-W47/);
  // Typing in a field never triggers a key.
  await page.locator("#qa-input").fill("");
  await page.locator("#qa-input").press("n");
  await page.locator("#qa-input").press("]");
  await expect(page.locator("#qa-input")).toHaveValue("n]");
  await expect(page).toHaveURL(/week=2026-W47/);
  await page.locator("#qa-input").blur();

  await page.goto(`${ORIGIN}/space`);
  await expect(page.getByRole("tree")).toBeVisible();
  await page.keyboard.press("/");
  await expect(page.getByRole("searchbox", { name: "Filter pages" })).toBeFocused();
  await page.getByRole("searchbox", { name: "Filter pages" }).press("n");
  await expect(page).toHaveURL(`${ORIGIN}/space?node=1`);
  await page.getByRole("searchbox", { name: "Filter pages" }).blur();
  // A dialog swallows the keys.
  await page.evaluate(() => {
    document.getElementById("dlg").hidden = false;
  });
  await page.keyboard.press("n");
  await expect(page).toHaveURL(`${ORIGIN}/space?node=1`);
  await page.evaluate(() => {
    document.getElementById("dlg").hidden = true;
  });
  await page.keyboard.press("n");
  await expect(page).toHaveURL(`${ORIGIN}/?focus=note`);
});

test("Old settings and dashboard addresses land on /settings", async ({ page }) => {
  await mock(page, { signedIn: false });
  await page.goto(`${ORIGIN}/?view=settings&section=destination`);
  await expect(page).toHaveURL(`${ORIGIN}/settings?section=sync`);
  await page.goto(`${ORIGIN}/?view=dashboard`);
  await expect(page).toHaveURL(`${ORIGIN}/settings?section=overview`);
  await page.goto(`${ORIGIN}/?view=settings`);
  await expect(page).toHaveURL(`${ORIGIN}/settings?section=agents`);
});

test("The glossary rail indexes every word from A to Z", async ({ page }) => {
  await mock(page);
  await page.goto(`${ORIGIN}/glossary#keys`);
  const az = page.locator(".az");
  await expect(az.getByRole("link", { name: "E" })).toHaveAttribute("href", "#estimate");
  await expect(az.getByRole("link", { name: "K" })).toHaveAttribute("href", "#keys");
  await expect(az.locator("span", { hasText: "Z" })).toBeVisible();
  await expect(page.locator("#keys")).toBeInViewport();
});

test("Below 960px the rail is a drawer opened from the header", async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 700 });
  await mock(page);
  await page.goto(`${ORIGIN}/time-report`);
  const rail = page.locator("#li-rail");
  await expect(rail).not.toBeInViewport();
  await page.getByRole("button", { name: "Open navigation" }).click();
  await expect(rail).toBeInViewport();
  await page.keyboard.press("Escape");
  await expect(rail).not.toBeInViewport();
});


test("Signed-out Settings keeps its frame and section without protected reads", async ({ page }) => {
  await mock(page, { signedIn: false });
  const reads = [];
  page.on("request", request => { if (new URL(request.url()).pathname.startsWith("/api/")) reads.push(new URL(request.url()).pathname); });
  await page.goto(`${ORIGIN}/settings?section=draft`);
  await expect(page.getByRole("heading", { name: "Settings", exact: true })).toBeVisible();
  await expect(page).toHaveTitle("Log Inbox · Settings");
  await expect(page.locator("#settings-context")).toHaveText("Daily draft");
  await expect(page.locator('[data-settings-link="draft"]')).toHaveAttribute("aria-current", "page");
  await expect(page.locator(".settings-layout")).toBeHidden();
  await page.locator('[data-settings-link="overview"]').click();
  await expect(page.locator("#settings-context")).toHaveText("Overview");
  await expect(page).toHaveURL(`${ORIGIN}/settings?section=overview`);
  await page.goBack();
  await expect(page.locator("#settings-context")).toHaveText("Daily draft");
  expect(reads.filter(path => !["/api/v2/auth/session", "/api/v2/activity/latest"].includes(path))).toEqual([]);
});

test("Closed mobile rail is inert, Escape returns focus and resize restores access", async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 700 });
  await mock(page);
  await page.goto(`${ORIGIN}/space`);
  const rail = page.locator("#li-rail");
  await expect(page.locator("#tree [role=treeitem]").first()).toBeAttached();
  await expect(rail).toHaveJSProperty("inert", true);
  await page.getByRole("link", { name: "Settings", exact: true }).focus();
  await page.keyboard.press("Tab");
  expect(await rail.evaluate(el => el.contains(document.activeElement))).toBe(false);
  await page.getByRole("button", { name: "Open navigation" }).click();
  await expect(rail).toHaveJSProperty("inert", false);
  await page.getByRole("searchbox", { name: "Filter pages" }).focus();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("button", { name: "Open navigation" })).toBeFocused();
  await expect(rail).toHaveJSProperty("inert", true);
  await page.keyboard.press("/");
  await expect(page.getByRole("searchbox", { name: "Filter pages" })).toBeFocused();
  await page.getByRole("treeitem", { name: /Sweet Next/ }).click();
  await expect(rail).toHaveJSProperty("inert", true);
  await page.setViewportSize({ width: 1100, height: 800 });
  await expect(rail).toHaveJSProperty("inert", false);
  await page.setViewportSize({ width: 800, height: 700 });
  await expect(rail).toHaveJSProperty("inert", true);
});
