import { expect, test } from "@playwright/test";
import { readFile } from "node:fs/promises";
import { shellFiles } from "./shell-assets.mjs";

const asset = (name) =>
  readFile(
    new URL(`../../crates/mcp-server/assets/${name}`, import.meta.url),
    "utf8",
  );

const ORIGIN = "http://daily.log-inbox.test";

const node = (id, parent_id, kind, name, origin, extra = {}) => ({
  id,
  parent_id,
  kind,
  name,
  origin,
  is_new: false,
  has_body: false,
  old: false,
  aliases: [],
  last_activity: "2026-12-03",
  minutes_this_week: 0,
  ...extra,
});

const START = () => [
  node(1, null, "group", "Products", "imported"),
  node(2, 1, "product", "Sweet Forms", "imported", { minutes_this_week: 270 }),
  node(3, 2, "feature", "E-signing", "imported", {
    has_body: true,
    minutes_this_week: 90,
  }),
  node(4, 2, "feature", "Scrive", "imported", { aliases: ["scrive sign"] }),
  node(5, 2, "feature", "External authentication", "imported"),
  node(6, 2, "feature", "authentication", "agent", { minutes_this_week: 60 }),
  node(7, 2, "feature", "form-designer", "agent", { old: true }),
  node(8, 2, "feature", "legacy-renderer", "agent", { old: true }),
  node(9, null, "product", "Sweet Next", "agent", {
    last_activity: "2026-11-20",
  }),
  node(10, 9, "feature", "usermanagement", "agent"),
  node(11, 9, "feature", "External authentication", "agent"),
];

const BODIES = {
  3: "E-signing lets a respondent sign.\n\n## Providers\n- [[Scrive]] is the default.\n- Visit [docs](https://example.com/docs) or [bad](javascript:alert(1)).",
};

// A small stateful stand-in for the Space API.
async function mockSpace(page, options = {}) {
  const {
    session = 200,
    csrf = "csrf",
    vault = false,
    putStatus = 200,
    tidyStatus = 200,
    suggestions = null,
    prevSpace = null,
  } = options;
  const calls = [];
  const state = {
    nodes: START(),
    bodies: { ...BODIES },
    stamp: 1,
    next: 20,
    snapshots: {},
    tidyId: 100,
    suggestions: suggestions || [
      { kind: "merge", src_id: 11, dst_id: 5 },
      { kind: "move", src_id: 6, dst_id: 5 },
    ],
    putFail: putStatus,
    lostResponse: false,
    copies: [],
    removed: [],
    prevSpace,
  };
  const files = {
    "/space": ["text/html", await asset("space.html")],
    "/assets/space.js": ["text/javascript", await asset("space.js")],
    "/assets/space.css": ["text/css", await asset("space.css")],
    ...(await shellFiles()),
  };
  const name = (id) => state.nodes.find((n) => n.id === id)?.name;
  const snapshot = () => {
    const id = ++state.tidyId;
    state.snapshots[id] = JSON.parse(JSON.stringify(state.nodes));
    return id;
  };
  await page.route(`${ORIGIN}/**`, async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    if (files[url.pathname]) {
      const [contentType, body] = files[url.pathname];
      return route.fulfill({ status: 200, contentType, body });
    }
    const method = request.method();
    const body = request.postData() ? request.postDataJSON() : null;
    calls.push({ path: url.pathname, method, body });
    const p = url.pathname;
    if (p === "/api/v2/auth/session")
      return route.fulfill(
        session === 200
          ? { json: { authenticated: true, csrf_token: csrf } }
          : { status: session, json: { error: "no" } },
      );
    if (p === "/api/v2/space")
      return route.fulfill({
        json: {
          nodes: state.nodes,
          variant_hints: [],
          fresh: [9],
          import: { vault_connected: vault, has_run: false },
        },
      });
    if (p === "/api/v2/space/suggestions")
      return route.fulfill({
        json: {
          suggestions: state.suggestions
            .filter((s) => name(s.src_id) && name(s.dst_id))
            .map((s) => ({
              ...s,
              src_name: name(s.src_id),
              dst_name: name(s.dst_id),
            })),
        },
      });
    if (p === "/api/v2/space/hints/dismiss") {
      state.suggestions = state.suggestions.filter(
        (s) => s.src_id !== body.variant_id,
      );
      return route.fulfill({ json: { dismissed: true } });
    }
    if (p === "/api/v2/space/import")
      return route.fulfill({ json: { notes: 12, tidy_id: 55 } });
    if (p === "/api/v2/space/nodes" && method === "POST") {
      const id = state.next++;
      state.nodes.push(
        node(id, body.parent_id, "feature", "Untitled", "written"),
      );
      return route.fulfill({
        json: { id, name: "Untitled", tidy_id: id + 1000 },
      });
    }
    if (p === "/api/v2/space/tidy" && method === "POST") {
      if (tidyStatus !== 200)
        return route.fulfill({
          status: tidyStatus,
          json: { error: "forbidden" },
        });
      const tidy_id = snapshot();
      const n = state.nodes.find((x) => x.id === body.node_id);
      if (body.action === "move") {
        n.parent_id = body.parent_id;
        n.origin = "written";
      } else if (body.action === "rename") n.name = body.name;
      else if (body.action === "merge" || body.action === "fold")
        state.nodes = state.nodes.filter((x) => x.id !== body.node_id);
      else if (body.action === "remove") {
        const gone = new Set([body.node_id]);
        for (let again = true; again;) {
          again = false;
          for (const x of state.nodes)
            if (gone.has(x.parent_id) && !gone.has(x.id)) {
              gone.add(x.id);
              again = true;
            }
        }
        state.removed.unshift({
          tidy_id,
          node_id: n.id,
          name: n.name,
          kind: n.kind,
          removed_at: "2026-12-04T10:00:00Z",
          ignored: Boolean(body.ignore),
          has_text: state.nodes.some((x) => gone.has(x.id) && x.has_body),
          pages: gone.size,
        });
        state.nodes = state.nodes.filter((x) => !gone.has(x.id));
      }
      state.suggestions = state.suggestions.filter(
        (s) => s.src_id !== body.node_id,
      );
      return route.fulfill({ json: { tidy_id } });
    }
    let m = p.match(/^\/api\/v2\/space\/(\d+)\/delete-preview$/);
    if (m)
      return route.fulfill({
        json: { reports: 37, pages: 4, kept_pages: 0, ...state.deletePreview },
      });
    m = p.match(/^\/api\/v2\/space\/(\d+)\/delete$/);
    if (m && method === "POST") {
      const gone = new Set([Number(m[1])]);
      for (let again = true; again;) {
        again = false;
        for (const x of state.nodes)
          if (gone.has(x.parent_id) && !gone.has(x.id)) {
            gone.add(x.id);
            again = true;
          }
      }
      const parent = state.nodes.find((x) => x.id === Number(m[1])).parent_id;
      state.nodes = state.nodes.filter((x) => !gone.has(x.id));
      return route.fulfill({
        json: { reports: 37, pages: gone.size, kept_pages: 0, parent_id: parent },
      });
    }
    m = p.match(/^\/api\/v2\/space\/tidy\/(\d+)\/undo$/);
    if (m) {
      const snap = state.snapshots[Number(m[1])];
      if (snap) state.nodes = snap;
      state.removed = state.removed.filter((r) => r.tidy_id !== Number(m[1]));
      return route.fulfill({ json: { undone: Number(m[1]) } });
    }
    if (p === "/api/v2/space/removed")
      return route.fulfill({
        json: { removed: state.removed, snapshot: state.prevSpace || null },
      });
    if (p === "/api/v2/space/start-over/preview") {
      state.previews = [...(state.previews || []), url.search];
      return route.fulfill({
        json: {
          pages_to_rebuild: 63,
          events: 1050,
          written_pages: 14,
          merges: 9,
        },
      });
    }
    if (p === "/api/v2/space/start-over" && method === "POST") {
      state.before = JSON.parse(JSON.stringify(state.nodes));
      state.nodes = state.nodes.filter((n) => n.origin !== "agent");
      state.prevSpace = {
        id: 7,
        created_at: "2026-12-04T14:32:00+00:00",
        expires_at: "2026-12-05T14:32:00+00:00",
        pages_rebuilt: 63,
        written_pages: 14,
        events: 1050,
      };
      return route.fulfill({
        json: { snapshot_id: 7, pages_to_rebuild: 63, events: 1050 },
      });
    }
    if (p === "/api/v2/space/snapshots/7/restore" && method === "POST") {
      if (state.before) state.nodes = state.before;
      state.prevSpace = null;
      return route.fulfill({ json: { restored: 7 } });
    }
    m = p.match(/^\/api\/v2\/space\/(\d+)\/body$/);
    if (m && method === "PUT" && body.reason) {
      state.copies.push(body);
      return route.fulfill({
        json: { updated_at: `u${state.stamp}`, changed: false },
      });
    }
    if (m && method === "PUT") {
      if (state.lostResponse) {
        // The save lands, but the answer is lost: the client sees a 409.
        state.lostResponse = false;
        state.bodies[m[1]] = body.body_md;
        state.stamp++;
        return route.fulfill({
          status: 409,
          json: {
            error: "This page changed somewhere else. Reload to see it.",
          },
        });
      }
      if (state.putFail !== 200)
        return route.fulfill({
          status: state.putFail,
          json: {
            error: "This page changed somewhere else. Reload to see it.",
          },
        });
      state.bodies[m[1]] = body.body_md;
      const n = state.nodes.find((x) => x.id === Number(m[1]));
      n.has_body = Boolean(body.body_md.trim());
      state.stamp++;
      const converted = n.origin === "agent" && n.has_body;
      if (converted) n.origin = "written";
      return route.fulfill({
        json: {
          updated_at: `u${state.stamp}`,
          changed: true,
          converted,
          tidy_id: converted ? 77 : null,
        },
      });
    }
    m = p.match(/^\/api\/v2\/space\/(\d+)\/history$/);
    if (m)
      return route.fulfill({
        json: {
          history: [
            {
              id: 9,
              created_at: "2026-12-03T10:00:00Z",
              reason: "edit",
              chars: 31,
              preview: "An earlier version",
            },
          ],
        },
      });
    m = p.match(/^\/api\/v2\/space\/(\d+)\/history\/(\d+)\/restore$/);
    if (m) {
      state.bodies[m[1]] = "An earlier version";
      state.stamp = 50;
    }
    if (m)
      return route.fulfill({
        json: {
          body_md: "An earlier version",
          updated_at: "u50",
          changed: true,
          converted: false,
          tidy_id: null,
        },
      });
    m = p.match(/^\/api\/v2\/space\/(\d+)$/);
    if (m) {
      const id = Number(m[1]);
      const found = state.nodes.find((x) => x.id === id);
      if (!found) return route.fulfill({ status: 404, json: { error: "no" } });
      const linked = Object.entries(state.bodies)
        .filter(([k, v]) => Number(k) !== id && v.includes(`[[${found.name}]]`))
        .map(([k]) => ({ id: Number(k), name: name(Number(k)) }));
      return route.fulfill({
        json: {
          node: {
            ...found,
            body_md: state.bodies[id] || null,
            updated_at: `u${state.stamp}`,
          },
          minutes_this_week: found.minutes_this_week,
          repos: id === 2 ? ["SweetForms", "SweetForms.Docs"] : ["SweetForms"],
          recent:
            id === 3 || id === 2
              ? [
                  {
                    date: "2026-12-03",
                    outcome: "Raised the sealed PDF timeout",
                    repo: "SweetForms",
                  },
                ]
              : [],
          linked_from: linked,
          has_history: id === 3,
          children: [],
          tidy: [],
        },
      });
    }
    return route.fulfill({ status: 404, json: { error: "not mocked" } });
  });
  return { calls, state };
}

const open = async (page, options) => {
  const mock = await mockSpace(page, options);
  await page.goto(`${ORIGIN}/space`);
  await expect(page.locator("#tree")).toBeVisible();
  return mock;
};
const ready = (page) =>
  expect(
    page.getByRole("button", { name: /^(Edit|Write a note)$/ }),
  ).toBeVisible();
const row = (page, id) => page.locator(`[id="t-${id}"]`);

test("The tree shows curated pages and a From agents bucket per parent", async ({
  page,
}) => {
  await open(page);
  await expect(page.getByRole("link", { name: "Space" })).toHaveAttribute(
    "aria-current",
    "page",
  );
  // Groups are open, the busiest product is selected and open.
  await expect(row(page, 1)).toContainText("Products");
  await expect(row(page, 2)).toHaveAttribute("aria-selected", "true");
  for (const id of [3, 4, 5]) await expect(row(page, id)).toBeVisible();
  // Agent pages wait in the bucket, closed. Sweet Next is a top-level product.
  await expect(row(page, "fa:2")).toContainText("From agents (3)");
  await expect(row(page, 6)).toHaveCount(0);
  await expect(row(page, 9)).toBeVisible();
  await expect(row(page, 9).locator(".dot")).toHaveCount(1);
  // One line, ellipsis and a title for long names.
  await expect(row(page, 5)).toHaveAttribute(
    "title",
    "External authentication",
  );
  expect((await row(page, 5).boundingBox()).height).toBe(24);

  // The product page: breadcrumb, title, meta, recent work, notes, time.
  await expect(page.locator("#content h1")).toHaveText("Sweet Forms");
  await expect(page.locator(".crumb")).toContainText("Products");
  await expect(page.locator(".meta")).toHaveText(
    "SweetForms · SweetForms.Docs",
  );
  await expect(page.locator(".rw")).toContainText(
    "Raised the sealed PDF timeout",
  );
  await expect(page.locator(".sec h2")).toHaveText([
    "Recent work",
    "Notes inside",
  ]);
  await expect(page.locator(".time")).toContainText("4.5 h");
  await expect(page.locator(".time")).toContainText(
    "including everything inside",
  );
  await row(page, "fa:2").click();
  await expect(row(page, 6)).toBeVisible();
  await expect(row(page, 7)).toHaveCount(0);
  await expect(row(page, "more:2")).toContainText("Show 2 older");
  await row(page, "more:2").click();
  await expect(row(page, 7)).toBeVisible();
  await expect(row(page, 8)).toBeVisible();

  // A page with nothing inside hides the empty sections.
  await row(page, 5).click();
  await expect(page.locator(".sec")).toHaveCount(0);
  await expect(page.locator(".time")).toHaveCount(0);
  await expect(page.locator(".empty")).toHaveText(
    "Nothing here yet. Write a note or wait for agent activity.",
  );
});

test("Wikilinks, safe links and Linked from render on a note page", async ({
  page,
}) => {
  await open(page);
  await row(page, 3).click();
  const prose = page.locator("#content .prose");
  await expect(prose.locator("h3")).toHaveText("Providers");
  await prose.getByRole("link", { name: "Scrive" }).click();
  await expect(page.locator("#content h1")).toHaveText("Scrive");
  // Scrive is linked from E-signing, so E-signing shows up there.
  await expect(page.locator(".sec h2")).toHaveText(["Linked from"]);
  await expect(page.locator(".chip")).toHaveText("E-signing");
  await row(page, 3).click();
  await expect(prose.getByRole("link", { name: "docs" })).toHaveAttribute(
    "href",
    "https://example.com/docs",
  );
  await expect(prose.getByRole("link", { name: "bad" })).toHaveCount(0);
});

test("Keyboard walks the tree, opens pages and focuses the filter", async ({
  page,
}) => {
  await open(page);
  await row(page, 2).focus();
  await page.keyboard.press("ArrowDown");
  await expect(row(page, 3)).toBeFocused();
  await page.keyboard.press("End");
  await expect(row(page, 9)).toBeFocused();
  await page.keyboard.press("ArrowRight"); // opens Sweet Next
  await expect(row(page, "fa:9")).toBeVisible();
  await page.keyboard.press("ArrowRight"); // first child
  await expect(row(page, "fa:9")).toBeFocused();
  await page.keyboard.press("ArrowLeft"); // fa row is closed: parent
  await expect(row(page, 9)).toBeFocused();
  await page.keyboard.press("Home");
  await expect(row(page, 1)).toBeFocused();
  await page.keyboard.press("ArrowLeft"); // collapse the group
  await expect(row(page, 1)).toHaveAttribute("aria-expanded", "false");
  await expect(row(page, 2)).toHaveCount(0);
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(row(page, 2)).toHaveAttribute("aria-selected", "true");
  await page.locator("#content").click({ position: { x: 5, y: 300 } });
  await page.keyboard.press("/");
  await expect(page.locator("#q")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(row(page, 2)).toBeFocused();
  const stored = await page.evaluate(() =>
    localStorage.getItem("space.expanded"),
  );
  expect(JSON.parse(stored)).toContain("1");
});

test("Search keeps matches and their parents, and says when nothing matches", async ({
  page,
}) => {
  await open(page);
  await page.locator("#q").fill("auth");
  await expect(row(page, 5)).toBeVisible();
  await expect(row(page, 6)).toBeVisible();
  await expect(row(page, 6)).toContainText("from agents");
  await expect(row(page, 11)).toBeVisible();
  await expect(row(page, 3)).toHaveCount(0);
  await expect(row(page, 5).locator("mark")).toHaveText("auth");
  await page.keyboard.press("Escape");
  await expect(page.locator("#q")).toHaveValue("");
  await expect(row(page, 3)).toBeVisible();
  await page.locator("#q").fill("zzz");
  await expect(page.locator(".treeempty")).toHaveText("No matches");
});

test("Editing autosaves, previews safely and converts an agent page", async ({
  page,
}) => {
  const { calls } = await open(page);
  await row(page, "fa:2").click();
  await row(page, 6).click();
  await ready(page);
  await expect(page.locator(".crumb")).toContainText("From agents");
  await expect(page.locator(".meta")).toContainText("from agents");
  await page.keyboard.press("e");
  await expect(page.locator("#edta")).toBeFocused();
  await expect(page.locator(".edfoot")).toContainText(
    "Becomes a written page when you finish.",
  );
  await page
    .locator("#edta")
    .fill("Hello <script>window.__x=1</script> **bold**");
  await expect(page.locator("#edst")).toHaveText("Saving…");
  await expect(page.locator("#edst")).toHaveText("Saved");
  const put = calls.filter((c) => c.method === "PUT");
  expect(put).toHaveLength(1);
  expect(put[0].body).toEqual({
    body_md: "Hello <script>window.__x=1</script> **bold**",
    base_updated_at: "u1",
  });
  // Typing again uses the stamp the server returned.
  await page.locator("#edta").pressSequentially(" more");
  await expect(page.locator("#edst")).toHaveText("Saved");
  expect(
    calls.filter((c) => c.method === "PUT").at(-1).body.base_updated_at,
  ).toBe("u2");
  await page.getByRole("button", { name: "Preview", exact: true }).click();
  await expect(page.locator("#edta")).toBeHidden();
  await expect(page.locator("#edpv b")).toHaveText("bold");
  await expect(page.locator("#edpv script")).toHaveCount(0);
  await expect(page.locator("#edpv")).toContainText(
    "<script>window.__x=1</script>",
  );
  await page.getByRole("button", { name: "Write", exact: true }).click();
  await page.getByRole("button", { name: "Done" }).click();
  await expect(page.locator("#content .prose")).toContainText("Hello");
  await expect(page.locator("#content .prose script")).toHaveCount(0);
  expect(await page.evaluate(() => window.__x)).toBeUndefined();
  await expect(page.locator("#toast")).toContainText(
    "‘authentication’ is now a written page inside Sweet Forms.",
  );
  // The undo toast calls the tidy undo endpoint.
  await page.locator("#toast").getByRole("button", { name: "Undo" }).click();
  expect(calls.some((c) => c.path === "/api/v2/space/tidy/77/undo")).toBe(true);
});

test("A lost response is not a conflict when the server has the same text", async ({
  page,
}) => {
  const { state, calls } = await open(page);
  await row(page, 3).click();
  await ready(page);
  await page.keyboard.press("e");
  state.lostResponse = true;
  await page.locator("#edta").fill("Typed and saved");
  await expect(page.locator("#edst")).toHaveText("Saved");
  await expect(page.locator("#edst button")).toHaveCount(0);
  // The next save uses the server's stamp.
  await page.locator("#edta").pressSequentially("!");
  await expect(page.locator("#edst")).toHaveText("Saved");
  expect(calls.filter((c) => c.method === "PUT").at(-1).body).toEqual({
    body_md: "Typed and saved!",
    base_updated_at: "u2",
  });
});

test("A real conflict keeps the text and offers Keep mine and Load theirs", async ({
  page,
}) => {
  const { state, calls } = await open(page);
  await row(page, 3).click();
  await ready(page);
  await page.keyboard.press("e");
  state.putFail = 409;
  await page.locator("#edta").fill("My unsaved words");
  await expect(page.locator("#edst")).toContainText(
    "This page changed somewhere else.",
  );
  await expect(page.locator("#edst")).not.toContainText("Reload");
  await expect(page.getByRole("button", { name: "Reload" })).toHaveCount(0);
  await expect(page.locator("#edta")).toHaveValue("My unsaved words");
  await expect(page.locator("#edst button")).toHaveText([
    "Keep mine",
    "Load theirs",
  ]);
  // Done does not throw the text away.
  await page.getByRole("button", { name: "Done" }).click();
  await expect(page.locator("#edta")).toHaveValue("My unsaved words");

  // Keep mine: their version goes to history, ours is saved.
  state.putFail = 200;
  await page.getByRole("button", { name: "Keep mine" }).click();
  await expect(page.locator("#edst")).toHaveText("Saved");
  expect(state.copies.at(-1)).toMatchObject({
    reason: "other version",
    body_md: BODIES[3],
  });
  expect(state.bodies[3]).toBe("My unsaved words");
  expect(calls.filter((c) => c.method === "PUT").at(-1).body).toEqual({
    body_md: "My unsaved words",
    base_updated_at: "u1",
  });
});

test("Load theirs saves the typed text to history before showing theirs", async ({
  page,
}) => {
  const { state } = await open(page);
  await row(page, 3).click();
  await ready(page);
  await page.keyboard.press("e");
  state.putFail = 409;
  await page.locator("#edta").fill("Mine, not saved");
  await expect(page.locator("#edst button")).toHaveCount(2);
  await page.getByRole("button", { name: "Load theirs" }).click();
  await expect(page.locator("#edta")).toHaveValue(BODIES[3]);
  expect(state.copies).toHaveLength(1);
  expect(state.copies[0]).toMatchObject({
    reason: "unsaved copy",
    body_md: "Mine, not saved",
  });
  await expect(page.locator("#edst")).toContainText("Your text is in History");
});

test("Leaving the page warns about unsaved text and flushes it", async ({
  page,
}) => {
  const { state, calls } = await open(page);
  await row(page, 3).click();
  await ready(page);
  await page.keyboard.press("e");
  // Hiding the page sends the text without waiting for the autosave delay.
  await page.locator("#edta").fill("Typed just before leaving");
  await page.evaluate(() => {
    Object.defineProperty(document, "visibilityState", {
      value: "hidden",
      configurable: true,
    });
    document.dispatchEvent(new Event("visibilitychange"));
  });
  await expect
    .poll(() => calls.filter((c) => c.method === "PUT").length, {
      timeout: 600,
    })
    .toBe(1);
  expect(calls.find((c) => c.method === "PUT").body.body_md).toBe(
    "Typed just before leaving",
  );
  await expect(page.locator("#edst")).toHaveText("Saved");

  // Unsaved text makes the browser ask before the tab closes.
  state.putFail = 409;
  await page.locator("#edta").fill("Now it cannot be saved");
  await expect(page.locator("#edst button")).toHaveCount(2);
  const dialog = page.waitForEvent("dialog");
  const closing = page.close({ runBeforeUnload: true });
  expect((await dialog).type()).toBe("beforeunload");
  await (await dialog).dismiss();
  await closing;
  expect(page.isClosed()).toBe(false);
});

test("Saved text lets the page close without a warning", async ({ page }) => {
  await open(page);
  await row(page, 3).click();
  await ready(page);
  await page.keyboard.press("e");
  await page.locator("#edta").fill("All saved");
  await expect(page.locator("#edst")).toHaveText("Saved");
  let asked = false;
  page.on("dialog", () => (asked = true));
  const closed = page.waitForEvent("close");
  await page.close({ runBeforeUnload: true });
  await closed;
  expect(asked).toBe(false);
});

test("Escape finishes editing and History restores an earlier version", async ({
  page,
}) => {
  const { calls } = await open(page);
  await row(page, 3).click();
  await page.getByRole("button", { name: "Edit" }).click();
  await page.getByRole("link", { name: "History" }).click();
  await expect(page.locator(".hv")).toContainText("An earlier version");
  await page.getByRole("button", { name: "Restore" }).click();
  await expect(page.locator("#edta")).toHaveValue("An earlier version");
  expect(
    calls.some((c) => c.path === "/api/v2/space/3/history/9/restore"),
  ).toBe(true);
  await page.locator("#edta").press("Escape");
  await expect(page.locator("#edta")).toHaveCount(0);
  await expect(page.locator("#content .prose")).toContainText(
    "An earlier version",
  );
  await expect(page.getByRole("button", { name: "Edit" })).toBeFocused();
});

test("Typing [[ offers pages from the tree", async ({ page }) => {
  await open(page);
  await row(page, 4).click();
  await ready(page);
  await page.keyboard.press("e");
  const ta = page.locator("#edta");
  await ta.pressSequentially("See [[E-s");
  await expect(page.locator("#ac li")).toHaveText(["E-signing"]);
  await ta.press("Enter");
  await expect(ta).toHaveValue("See [[E-signing]]");
  await ta.pressSequentially(" and [[zzz");
  await expect(page.locator("#ac")).toBeHidden();
  await ta.press("Escape"); // closes nothing (no list), finishes the edit
  await expect(page.locator("#edta")).toHaveCount(0);
  await expect(page.locator("#content .prose a")).toHaveText("E-signing");
});

test("New page creates, names and offers undo", async ({ page }) => {
  const { calls } = await open(page);
  await row(page, 2).click();
  await page.getByRole("button", { name: "+ New page" }).click();
  expect(calls.find((c) => c.path === "/api/v2/space/nodes").body).toEqual({
    parent_id: 2,
    name: "Untitled",
  });
  const input = page.locator(".ren");
  await expect(input).toBeFocused();
  await expect(input).toHaveValue("Untitled");
  await input.fill("Runbook");
  await input.press("Enter");
  expect(
    calls.find((c) => c.path === "/api/v2/space/tidy" && c.method === "POST")
      .body,
  ).toEqual({ action: "rename", node_id: 20, name: "Runbook" });
  await expect(page.locator("#content h1")).toHaveText("Runbook");
  await expect(page.locator("#toast")).toContainText("Renamed to ‘Runbook’.");
});

test("Move to… from the menu works at any depth and can be undone", async ({
  page,
}) => {
  const { calls } = await open(page);
  await row(page, "fa:2").click();
  await row(page, 6).click();
  await row(page, 6).hover();
  await row(page, 6)
    .getByRole("button", { name: /More actions/ })
    .click();
  const menu = page.locator("#menu");
  await expect(menu.getByRole("menuitem")).toHaveText([
    "New page inside",
    "Move to…",
    "Merge into…",
    "Rename F2",
    "Fold into Sweet Forms",
    "Remove…",
  ]);
  await menu.getByRole("menuitem", { name: "Move to…" }).click();
  await page.locator("#dq").fill("scr");
  await page
    .locator("#dl")
    .getByRole("button", { name: /Scrive/ })
    .click();
  expect(
    calls.find((c) => c.path === "/api/v2/space/tidy" && c.method === "POST")
      .body,
  ).toEqual({ action: "move", node_id: 6, parent_id: 4 });
  await expect(page.locator("#toast")).toContainText(
    "Moved ‘authentication’ to Scrive.",
  );
  // It is a written page now, under Scrive.
  await expect(page.locator(".crumb")).toContainText("Scrive");
  await expect(page.locator(".crumb")).not.toContainText("From agents");
  await page.locator("#toast").getByRole("button", { name: "Undo" }).click();
  expect(
    calls.some((c) => /^\/api\/v2\/space\/tidy\/\d+\/undo$/.test(c.path)),
  ).toBe(true);
  await expect(page.locator("#toast")).toContainText("Undone.");
  await expect(row(page, 6)).toBeVisible();
  await expect(page.locator(".crumb")).toContainText("From agents");
});

test("Fold and Merge into… use the tidy endpoint", async ({ page }) => {
  const { calls } = await open(page);
  await row(page, 4).hover();
  await row(page, 4)
    .getByRole("button", { name: /More actions/ })
    .click();
  await page
    .locator("#menu")
    .getByRole("menuitem", { name: /Fold into/ })
    .click();
  await expect(page.locator("#toast")).toContainText(
    "Folded ‘Scrive’ into Sweet Forms.",
  );
  expect(
    calls.filter(
      (c) => c.method === "POST" && c.path === "/api/v2/space/tidy",
    )[0].body,
  ).toMatchObject({ action: "fold", node_id: 4 });
  await expect(row(page, 4)).toHaveCount(0);
});

test("The tidy list merges, moves and says not the same", async ({ page }) => {
  const { calls } = await open(page);
  const link = page.locator("#tidyLink");
  await expect(link).toHaveText("2 to tidy");
  await link.click();
  await expect(page.locator("#content h1")).toHaveText("To tidy");
  await expect(page.locator(".trow")).toHaveCount(2);
  await expect(page.locator(".trow").first()).toContainText(
    "‘External authentication’ looks like External authentication.",
  );
  await expect(page.locator(".trow").nth(1)).toContainText(
    "‘authentication’ looks like it belongs under External authentication.",
  );
  await page
    .locator(".trow")
    .nth(1)
    .getByRole("button", { name: "Not the same" })
    .click();
  expect(
    calls.find((c) => c.path === "/api/v2/space/hints/dismiss").body,
  ).toEqual({ variant_id: 6, target_id: 5 });
  await expect(link).toHaveText("1 to tidy");
  await page.locator(".trow").getByRole("button", { name: "Merge" }).click();
  expect(
    calls.find((c) => c.path === "/api/v2/space/tidy" && c.method === "POST")
      .body,
  ).toEqual({ action: "merge", node_id: 11, target_id: 5 });
  await expect(page.locator("#toast")).toContainText(
    "Merged ‘External authentication’ into External authentication.",
  );
  await expect(link).toBeHidden();
});

test("A suggestion shows on the page with a one-click merge", async ({
  page,
}) => {
  await open(page);
  await row(page, "fa:2").click();
  await row(page, 6).click();
  await expect(page.locator(".tidynote")).toContainText(
    "Looks like it belongs under External authentication.",
  );
  await page
    .locator(".tidynote")
    .getByRole("button", { name: "Move to…" })
    .click();
  await expect(page.locator("#dlg")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("#dlg")).toBeHidden();
});

test("The column resizes by keyboard and remembers its width", async ({
  page,
}) => {
  await open(page);
  await page.locator("#rz").focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  await expect(page.locator("#rz")).toHaveAttribute("aria-valuenow", "312");
  expect(await page.evaluate(() => localStorage.getItem("li.space.w"))).toBe(
    "312",
  );
  await page.reload();
  await expect(page.locator("#rz")).toHaveAttribute("aria-valuenow", "312");
});

test("Bring in notes only shows when a notes folder is connected", async ({
  page,
}) => {
  await open(page);
  await expect(page.getByRole("link", { name: "Bring in notes" })).toHaveCount(
    0,
  );
  const second = await page.context().newPage();
  const { calls } = await mockSpace(second, { vault: true });
  await second.goto(`${ORIGIN}/space`);
  await second.getByRole("link", { name: "Bring in notes" }).click();
  await expect(second.locator("#toast")).toContainText("Brought in 12 notes.");
  expect(
    calls.some((c) => c.path === "/api/v2/space/import" && c.method === "POST"),
  ).toBe(true);
});

test("Start from zero invites writing", async ({ page }) => {
  const mock = await mockSpace(page);
  mock.state.nodes = [
    node(9, null, "product", "Sweet Next", "agent"),
    node(10, 9, "feature", "usermanagement", "agent"),
  ];
  mock.state.suggestions = [];
  await page.goto(`${ORIGIN}/space`);
  await expect(page.locator("#content .empty")).toHaveText(
    "Pick anything and write what it is. Agents keep adding recent work.",
  );
  await expect(page.locator(".treefoot")).toContainText(
    "No notes folder connected.",
  );
});

test("Mobile shows the tree in a drawer behind a Browse button", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 780 });
  await open(page);
  const tree = page.locator("#treeCol");
  await expect(page.locator("#content h1")).toHaveText("Sweet Forms");
  expect(
    (await tree.boundingBox()).x + (await tree.boundingBox()).width,
  ).toBeLessThanOrEqual(0);
  await page.getByRole("button", { name: "Browse" }).click();
  await expect(page.locator("#layout")).toHaveClass(/drawer/);
  await expect
    .poll(async () => (await tree.boundingBox()).x)
    .toBeGreaterThanOrEqual(0);
  expect((await row(page, 3).boundingBox()).height).toBe(40);
  await row(page, 3).click();
  await expect(page.locator("#layout")).not.toHaveClass(/drawer/);
  await expect(page.locator("#content h1")).toHaveText("E-signing");
  await page.getByRole("button", { name: "Browse" }).click();
  await page.keyboard.press("Escape");
  await expect(page.locator("#layout")).not.toHaveClass(/drawer/);
});

test("A signed-out visit points to Daily", async ({ page }) => {
  await mockSpace(page, { session: 401 });
  await page.goto(`${ORIGIN}/space`);
  await expect(page.locator("#sp-signin")).toBeVisible();
  await expect(page.locator("#layout")).toBeHidden();
});

test("Offline shows a notice and Try again recovers", async ({ page }) => {
  await mockSpace(page);
  let down = true;
  await page.route(`${ORIGIN}/api/v2/auth/session`, (route) =>
    down
      ? route.abort()
      : route.fulfill({ json: { authenticated: true, csrf_token: "csrf" } }),
  );
  await page.goto(`${ORIGIN}/space`);
  await expect(page.locator("#sp-offline")).toBeVisible();
  down = false;
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(page.locator("#tree")).toBeVisible();
  await expect(page.locator("#sp-offline")).toBeHidden();
});

test("Locked sessions browse fine and explain that changes need unlocking", async ({
  page,
}) => {
  await mockSpace(page, { csrf: "", tidyStatus: 403 });
  await page.goto(`${ORIGIN}/space`);
  await expect(page.locator("#sp-locked")).toBeVisible();
  await expect(page.locator("#sp-locked")).toContainText(
    "Unlock changes on Daily",
  );
  await page.locator("#tidyLink").click();
  await page
    .locator(".trow")
    .first()
    .getByRole("button", { name: "Merge" })
    .click();
  await expect(page.locator("#sp-error")).toHaveText(
    "Unlock changes on Daily, then try again.",
  );
});

const openMenuFor = async (page, id) => {
  await row(page, id).hover();
  await row(page, id)
    .getByRole("button", { name: /More actions/ })
    .click();
};
const removeCall = (calls) =>
  calls.find(
    (c) =>
      c.path === "/api/v2/space/tidy" &&
      c.method === "POST" &&
      c.body.action === "remove",
  );

test("Remove hides a page, keeps its text and the toast undoes it", async ({
  page,
}) => {
  const { calls } = await open(page);
  await openMenuFor(page, 3);
  const item = page.locator("#menu").getByRole("menuitem", { name: "Remove…" });
  await expect(item).toBeVisible();
  await item.click();
  const dlg = page.locator("#dlg");
  await expect(dlg.locator("#dt")).toHaveText("Remove ‘E-signing’?");
  await expect(dlg).toContainText(
    "Its text is kept and can be brought back from Recently removed.",
  );
  // A written page offers no "Ignore from agents".
  await expect(
    dlg.getByRole("button", { name: "Ignore from agents" }),
  ).toHaveCount(0);
  await dlg.getByRole("button", { name: "Hide this page" }).click();
  expect(removeCall(calls).body).toEqual({
    action: "remove",
    node_id: 3,
    ignore: false,
  });
  await expect(row(page, 3)).toHaveCount(0);
  await expect(page.locator("#toast")).toContainText("Removed ‘E-signing’.");
  await expect(page.getByText("Recently removed (1)")).toBeVisible();
  await page.locator("#toast").getByRole("button", { name: "Undo" }).click();
  await expect(page.locator("#toast")).toContainText("Undone.");
  await expect(row(page, 3)).toBeVisible();
  await expect(page.locator("#treefoot")).not.toContainText("Recently removed");
});

test("Ignore from agents is offered on agent pages and sends ignore", async ({
  page,
}) => {
  const { calls } = await open(page);
  await row(page, "fa:2").click();
  await openMenuFor(page, 6);
  await page
    .locator("#menu")
    .getByRole("menuitem", { name: "Remove…" })
    .click();
  const dlg = page.locator("#dlg");
  await expect(dlg).toContainText(
    "Agents' reports about ‘authentication’ won't create pages. Their time still counts under Sweet Forms.",
  );
  await dlg.getByRole("button", { name: "Ignore from agents" }).click();
  expect(removeCall(calls).body).toEqual({
    action: "remove",
    node_id: 6,
    ignore: true,
  });
  await expect(row(page, 6)).toHaveCount(0);
  await expect(page.locator("#toast")).toContainText(
    "Removed ‘authentication’.",
  );
});

test("Delete for good confirms with counts, deletes and selects the parent", async ({
  page,
}) => {
  const { calls } = await open(page);
  await row(page, "fa:2").click();
  await openMenuFor(page, 6);
  await page
    .locator("#menu")
    .getByRole("menuitem", { name: "Remove…" })
    .click();
  const dlg = page.locator("#dlg");
  await expect(
    dlg.getByRole("button", { name: "Delete for good…" }),
  ).toHaveClass(/danger/);
  await dlg.getByRole("button", { name: "Delete for good…" }).click();
  await expect(dlg.locator("#dt")).toHaveText("Delete ‘authentication’ for good?");
  await expect(dlg).toContainText(
    "Delete 37 agent reports and 4 pages for good. This can't be undone.",
  );
  expect(calls.some((c) => c.path === "/api/v2/space/6/delete")).toBe(false);
  // Escape backs out without deleting.
  await page.keyboard.press("Escape");
  await expect(dlg).toBeHidden();
  expect(calls.some((c) => c.path === "/api/v2/space/6/delete")).toBe(false);
  await openMenuFor(page, 6);
  await page
    .locator("#menu")
    .getByRole("menuitem", { name: "Remove…" })
    .click();
  await dlg.getByRole("button", { name: "Delete for good…" }).click();
  const go = dlg.getByRole("button", { name: "Delete 37 reports" });
  await expect(go).toHaveClass(/danger/);
  await go.click();
  expect(
    calls.some((c) => c.path === "/api/v2/space/6/delete" && c.method === "POST"),
  ).toBe(true);
  await expect(row(page, 6)).toHaveCount(0);
  await expect(page.locator("#toast")).toContainText("Deleted for good.");
  await expect(page.locator("#toast").getByRole("button")).toHaveCount(0);
  await expect(page.getByText("Recently removed (")).toHaveCount(0);
});

test("Recently removed lists pages and Restore brings one back", async ({
  page,
}) => {
  const { calls } = await open(page);
  await openMenuFor(page, 4);
  await page
    .locator("#menu")
    .getByRole("menuitem", { name: "Remove…" })
    .click();
  await page
    .locator("#dlg")
    .getByRole("button", { name: "Hide this page" })
    .click();
  await expect(row(page, 4)).toHaveCount(0);
  await page.getByText("Recently removed (1)").click();
  await expect(page.locator("#content h1")).toHaveText("Recently removed");
  await expect(page.locator("#content")).toContainText("‘Scrive’");
  await page.getByRole("button", { name: "Restore" }).click();
  expect(
    calls.some((c) => /^\/api\/v2\/space\/tidy\/\d+\/undo$/.test(c.path)),
  ).toBe(true);
  await expect(page.locator("#toast")).toContainText("Restored ‘Scrive’.");
  await expect(row(page, 4)).toBeVisible();
  await expect(page.locator("#content")).toContainText("Nothing removed.");
});

test("Delete on a tree row opens the dialog and Escape closes it", async ({
  page,
}) => {
  const { calls } = await open(page);
  await row(page, 4).focus();
  await page.keyboard.press("Delete");
  await expect(page.locator("#dt")).toHaveText("Remove ‘Scrive’?");
  await expect(
    page.getByRole("button", { name: "Hide this page" }),
  ).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(page.locator("#dlg")).toBeHidden();
  expect(removeCall(calls)).toBeUndefined();
  await row(page, 4).focus();
  await page.keyboard.press("Delete");
  await page.keyboard.press("Enter");
  await expect(row(page, 4)).toHaveCount(0);
  expect(removeCall(calls).body.node_id).toBe(4);
});

test("Start over: dialog counts, fresh-start acknowledgement, rebuild and undo", async ({
  page,
}) => {
  const { calls } = await open(page);
  await page.getByRole("link", { name: "Start over…" }).click();
  const dlg = page.locator("#sodlg");
  await expect(dlg).toBeVisible();
  await expect(page.locator("#sokw")).toBeChecked();
  await expect(page.locator("#sokm")).toBeChecked();
  await expect(page.locator("#sokw")).toBeFocused();
  await expect(page.locator("#socnt")).toContainText(
    "63 pages will be rebuilt from 1,050 events",
  );
  await expect(page.locator("#socnt")).toContainText("14 written pages stay");
  await expect(page.locator("#soackw")).toBeHidden();
  await expect(dlg).toContainText("You can undo this for 24 hours.");
  // Focus stays inside the dialog.
  for (let i = 0; i < 8; i++) {
    await page.keyboard.press("Tab");
    expect(
      await page.evaluate(() => !!document.activeElement.closest("#sodlg")),
    ).toBe(true);
  }
  await page.locator("#sokw").uncheck();
  await page.locator("#sokm").uncheck();
  await expect(page.locator("#soackw")).toBeVisible();
  await expect(page.locator("#sogo")).toBeDisabled();
  await expect(page.locator("#socnt")).toContainText(
    "move to Recently removed",
  );
  await page.locator("#soack").check();
  await expect(page.locator("#sogo")).toBeEnabled();
  await page.keyboard.press("Escape");
  await expect(dlg).toBeHidden();
  expect(calls.some((c) => c.path === "/api/v2/space/start-over")).toBe(false);

  await page.getByRole("link", { name: "Start over…" }).click();
  await page.getByRole("button", { name: "Rebuild Space" }).click();
  await expect(dlg).toBeHidden();
  const post = calls.find(
    (c) => c.path === "/api/v2/space/start-over" && c.method === "POST",
  );
  expect(post.body).toEqual({ keep_written: true, keep_merges: true });
  await expect(page.locator("#toast")).toContainText("Space rebuilt.");
  await expect(page.locator("#content")).toContainText(
    "Space rebuilt from 1,050 events. Pages you wrote are unchanged.",
  );
  await expect(row(page, 6)).toHaveCount(0);

  await page.locator("#toast").getByRole("button", { name: "Undo" }).click();
  await expect(page.locator("#toast")).toContainText(
    "Previous Space restored.",
  );
  expect(
    calls.some((c) => c.path === "/api/v2/space/snapshots/7/restore"),
  ).toBe(true);
});

test("Recently removed offers the previous Space until it expires", async ({
  page,
}) => {
  const { calls } = await open(page, {
    prevSpace: {
      id: 7,
      created_at: "2026-12-04T14:32:00+00:00",
      expires_at: "2026-12-05T14:32:00+00:00",
      pages_rebuilt: 63,
      written_pages: 14,
      events: 1050,
    },
  });
  await page.getByText("Recently removed (1)").click();
  await expect(page.locator("#content")).toContainText("Previous Space");
  await page.getByRole("button", { name: "Restore previous Space" }).click();
  await expect(page.locator("#content")).toContainText(
    "Space goes back to how it was before the rebuild. Text you wrote since is kept; merges or renames made since are undone.",
  );
  expect(calls.some((c) => c.path.includes("/snapshots/"))).toBe(false);
  await page.getByRole("button", { name: "Restore", exact: true }).click();
  expect(
    calls.some(
      (c) =>
        c.path === "/api/v2/space/snapshots/7/restore" && c.method === "POST",
    ),
  ).toBe(true);
});
