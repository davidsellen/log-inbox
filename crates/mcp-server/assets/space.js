// Space: the product/feature tree grown from what agents report. Tidy-ups
// (rename, merge, move) change how future and past activity is grouped; the
// events themselves are never rewritten, and every tidy-up can be undone.

const $ = (id) => document.getElementById(id);
const state = {
  csrf: null,
  nodes: [],
  hints: [],
  selected: null,
  detail: null,
  menu: null, // { id, sub: null | "rename" | "merge" | "move" }
  undo: null, // { tidyId, text }
  tidyOpen: false,
  tidy: [],
};

function el(tag, className = "", text = "") {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  return node;
}

function button(text, className = "", onClick = null) {
  const node = el("button", className, text);
  node.type = "button";
  if (onClick) node.addEventListener("click", onClick);
  return node;
}

async function api(path, options = {}) {
  const headers = { "Content-Type": "application/json" };
  if (options.method && options.method !== "GET" && state.csrf)
    headers["X-CSRF-Token"] = state.csrf;
  let response;
  try {
    response = await fetch(path, { ...options, headers });
  } catch {
    const error = new Error("Log Inbox could not be reached");
    error.status = 0;
    throw error;
  }
  const body = await response.json().catch(() => ({}));
  if (!response.ok) {
    const error = new Error(
      body.error || `Request failed (${response.status})`,
    );
    error.status = response.status;
    throw error;
  }
  return body;
}

const hoursText = (minutes) => `${((minutes || 0) / 60).toFixed(1)} h`;
const dayLabel = (date) =>
  new Date(`${date}T12:00:00`).toLocaleDateString(undefined, {
    weekday: "short",
    day: "numeric",
    month: "short",
  });
const nodeById = (id) => state.nodes.find((node) => node.id === id);
const children = (id) => state.nodes.filter((node) => node.parent_id === id);

function showError(message) {
  $("sp-error").textContent = message || "";
  $("sp-error").hidden = !message;
}

function signedOut() {
  $("sp-signin").hidden = false;
  $("sp-layout").hidden = true;
  $("sp-locked").hidden = true;
  $("sp-status").textContent = "";
}

function handleFailure(error) {
  if (error.status === 401) return signedOut();
  if (error.status === 0) {
    $("sp-offline").hidden = false;
    return;
  }
  showError(error.message);
}

// ---- Undo notice ----

function renderUndo() {
  $("sp-undo").hidden = !state.undo;
  if (state.undo) $("sp-undo-text").textContent = state.undo.text;
}

async function undoTidy(tidyId) {
  showError("");
  try {
    await api(`/api/v2/space/tidy/${tidyId}/undo`, { method: "POST" });
    state.undo = null;
    state.menu = null;
    await reload();
  } catch (error) {
    handleFailure(error);
  }
}

// ---- Tidy actions ----

async function tidy(body, text) {
  showError("");
  try {
    const result = await api("/api/v2/space/tidy", {
      method: "POST",
      body: JSON.stringify(body),
    });
    state.undo = { tidyId: result.tidy_id, text, nodeId: body.node_id };
    state.menu = null;
    if (body.action === "merge") state.selected = body.target_id;
    await reload();
    $("sp-undo-button").focus();
  } catch (error) {
    handleFailure(error);
  }
}

function mergeTargets(node) {
  return state.nodes.filter(
    (other) =>
      other.id !== node.id &&
      other.kind === node.kind &&
      other.parent_id === node.parent_id,
  );
}

function menuFor(node) {
  const menu = el("div", "sp-menu");
  menu.setAttribute("role", "group");
  menu.setAttribute("aria-label", `Tend ${node.name}`);
  const close = () => {
    state.menu = null;
    renderTree();
  };
  const sub = state.menu.sub;
  const canTidy = Boolean(state.csrf);
  if (!sub) {
    for (const [key, label] of [
      ["rename", "Rename"],
      ["merge", "Merge into…"],
      ["move", "Move under…"],
    ]) {
      if (key === "move" && node.kind !== "feature") continue;
      if (key === "merge" && !mergeTargets(node).length) continue;
      const item = button(label, "", () => {
        state.menu = { id: node.id, sub: key };
        renderTree();
        menu.ownerDocument
          .querySelector(".sp-menu input, .sp-menu select")
          ?.focus();
      });
      item.disabled = !canTidy;
      menu.append(item);
    }
    return menu;
  }
  const row = el("div", "sp-inline");
  if (sub === "rename") {
    const input = el("input");
    input.value = node.name;
    input.setAttribute("aria-label", "New name");
    const save = button("Save", "primary", () => {
      const name = input.value.trim();
      if (!name) return;
      void tidy(
        { action: "rename", node_id: node.id, name },
        `Renamed to ${name}.`,
      );
    });
    input.addEventListener("keydown", (event) => {
      if (event.key === "Enter") save.click();
    });
    row.append(input, save);
  } else {
    const merging = sub === "merge";
    const label = el(
      "label",
      "subtle",
      merging ? `Merge ${node.name} into` : `Move ${node.name} under`,
    );
    const select = el("select");
    label.append(" ");
    select.setAttribute("aria-label", merging ? "Merge into" : "Move under");
    const options = merging
      ? mergeTargets(node)
      : state.nodes.filter(
          (other) => other.kind === "product" && other.id !== node.parent_id,
        );
    const hinted = state.hints.find((hint) => hint.variant_id === node.id);
    for (const option of options) {
      const choice = el("option", "", option.name);
      choice.value = String(option.id);
      if (hinted && hinted.target_id === option.id) choice.selected = true;
      select.append(choice);
    }
    const run = button(merging ? "Merge" : "Move", "primary", () => {
      const other = nodeById(Number(select.value));
      if (!other) return;
      if (merging)
        void tidy(
          { action: "merge", node_id: node.id, target_id: other.id },
          `Merged ${node.name} into ${other.name}. Future ${node.name} events land in ${other.name}.`,
        );
      else
        void tidy(
          { action: "move", node_id: node.id, parent_id: other.id },
          `${node.name} now sits under ${other.name}.`,
        );
    });
    row.append(label, select, run);
  }
  row.append(button("Cancel", "", close));
  menu.append(row);
  return menu;
}

// ---- Tree ----

function treeList(parentId) {
  const items = children(parentId);
  if (!items.length) return null;
  const list = el("ul");
  for (const node of items) {
    const item = el("li");
    const row = el("div", "sp-row");
    const select = button("", "sp-select", () => {
      state.selected = node.id;
      renderTree();
      void loadDetail();
    });
    if (state.selected === node.id) select.setAttribute("aria-current", "true");
    const name = el("span", "sp-name");
    const title = el("span");
    if (node.is_new) {
      const dot = el("span", "sp-dot");
      dot.title = "New this week";
      title.append(dot);
    }
    title.append(node.name);
    name.append(
      title,
      el(
        "small",
        "",
        node.last_activity
          ? `Last ${dayLabel(node.last_activity)}`
          : "No recent activity",
      ),
    );
    select.append(
      name,
      el("span", "sp-hours", hoursText(node.minutes_this_week)),
    );
    const more = button("⋯", "sp-more", () => {
      state.menu =
        state.menu?.id === node.id ? null : { id: node.id, sub: null };
      renderTree();
    });
    more.setAttribute("aria-label", `Tend ${node.name}`);
    more.setAttribute("aria-expanded", String(state.menu?.id === node.id));
    row.append(select, more);
    item.append(row);
    const hint = state.hints.find(
      (candidate) => candidate.variant_id === node.id,
    );
    if (hint && state.undo?.nodeId !== node.id) {
      const note = el("p", "sp-hint", `Looks like ${hint.target_name}? `);
      const merge = button("Merge", "link-button", () => {
        state.menu = { id: node.id, sub: "merge" };
        renderTree();
        document.querySelector(".sp-menu select")?.focus();
      });
      merge.setAttribute(
        "aria-label",
        `Merge ${node.name} into ${hint.target_name}`,
      );
      merge.disabled = !state.csrf;
      note.append(merge);
      item.append(note);
    }
    if (state.menu?.id === node.id) item.append(menuFor(node));
    const sub = treeList(node.id);
    if (sub) item.append(sub);
    list.append(item);
  }
  return list;
}

function renderTree() {
  const roots = treeList(null);
  $("sp-tree").replaceChildren(
    ...(roots
      ? [roots]
      : [
          el(
            "p",
            "subtle",
            "Nothing here yet. Products appear when agents report them.",
          ),
        ]),
  );
}

// ---- Node page ----

function renderNode() {
  const root = $("sp-node");
  const detail = state.detail;
  if (!detail) {
    root.replaceChildren(el("p", "subtle", "Choose a product or feature."));
    return;
  }
  const node = detail.node;
  const title = el("h2");
  if (node.is_new) title.append(el("span", "sp-dot"));
  title.append(node.name);
  const head = el("div");
  head.append(
    title,
    el(
      "p",
      "subtle",
      `${node.kind === "feature" && node.parent_name ? `${node.parent_name} › ` : ""}Last activity ${
        detail.last_activity ? dayLabel(detail.last_activity) : "none yet"
      } · ${hoursText(detail.minutes_this_week)} this week`,
    ),
  );
  const parts = [head];
  if (node.is_new) {
    const notice = el("div", "notice info");
    notice.append(el("p", "", "First seen this week. Nothing to confirm."));
    parts.push(notice);
  }
  if (detail.variant_hint) {
    const notice = el("div", "notice");
    notice.append(
      el(
        "p",
        "",
        `Looks like ${detail.variant_hint.target_name}. You can merge it, or leave it; its hours still count.`,
      ),
    );
    parts.push(notice);
  }

  const summary = el("div");
  summary.append(el("h3", "", "Summary"));
  if (detail.summary.length) {
    const list = el("ul", "sp-summary");
    for (const line of detail.summary) list.append(el("li", "", line));
    summary.append(list);
  } else {
    summary.append(
      el("p", "", "Not enough yet. This grows as agents report outcomes."),
    );
  }
  parts.push(summary);

  const days = el("div");
  days.append(el("h3", "", "Recent days"));
  if (detail.days.length) {
    const ordered = [...detail.days].reverse();
    const peak = Math.max(...ordered.map((day) => day.minutes), 1);
    const bars = el("div", "sp-bars");
    bars.setAttribute("aria-hidden", "true");
    for (const day of ordered) {
      const bar = el("i");
      bar.style.height = `${(day.minutes / peak) * 100}%`;
      bar.append(el("span", "", dayLabel(day.date).split(" ")[0]));
      bars.append(bar);
    }
    const list = el("ul", "sp-days");
    for (const day of detail.days)
      list.append(
        (() => {
          const item = el("li");
          item.append(
            el("b", "", dayLabel(day.date)),
            el("span", "", hoursText(day.minutes)),
          );
          return item;
        })(),
      );
    days.append(bars, list);
  } else {
    days.append(el("p", "subtle", "No time yet."));
  }
  parts.push(days);

  const grid = el("div", "sp-grid");
  const features = el("div");
  features.append(el("h3", "", "Features"));
  const featureChips = el("div", "sp-chips");
  if (detail.children.length)
    for (const child of detail.children)
      featureChips.append(
        button(child.name, "quiet", () => {
          state.selected = child.id;
          renderTree();
          void loadDetail();
        }),
      );
  else featureChips.append(el("span", "subtle", "None"));
  features.append(featureChips);
  const repos = el("div");
  repos.append(el("h3", "", "Repos seen"));
  const repoChips = el("div", "sp-chips");
  if (detail.repos.length)
    for (const repo of detail.repos)
      repoChips.append(el("span", "sp-chip", repo));
  else repoChips.append(el("span", "subtle", "None yet"));
  repos.append(repoChips);
  grid.append(features, repos);
  parts.push(grid);

  if (detail.tidy.length) {
    const log = el("div");
    log.append(el("h3", "", "Recent tidy-ups"));
    const list = el("ul", "sp-summary");
    for (const entry of detail.tidy) list.append(el("li", "", entry.text));
    log.append(list);
    parts.push(log);
  }
  root.replaceChildren(...parts);
}

async function loadDetail() {
  if (state.selected == null) {
    state.detail = null;
    return renderNode();
  }
  try {
    state.detail = await api(`/api/v2/space/${state.selected}`);
  } catch (error) {
    if (error.status === 404) {
      state.selected = null;
      state.detail = null;
    } else return handleFailure(error);
  }
  renderNode();
}

// ---- Tidy-ups list ----

function renderTidy() {
  $("sp-tidy-toggle").textContent = `Recent tidy-ups (${state.tidy.length})`;
  $("sp-tidy-toggle").setAttribute("aria-expanded", String(state.tidyOpen));
  $("sp-tidy").hidden = !state.tidyOpen;
  const items = state.tidy.map((entry) => {
    const item = el("li");
    item.append(el("span", entry.undone ? "undone" : "", entry.text));
    if (!entry.undone) {
      const undo = button("Undo", "link-button", () => void undoTidy(entry.id));
      undo.setAttribute("aria-label", `Undo: ${entry.text}`);
      undo.disabled = !state.csrf;
      item.append(undo);
    }
    return item;
  });
  if (!items.length) items.push(el("li", "subtle", "Nothing yet."));
  $("sp-tidy").replaceChildren(...items);
}

// ---- Loading ----

async function reload() {
  const [space, tidyList] = await Promise.all([
    api("/api/v2/space"),
    api("/api/v2/space/tidy?limit=10"),
  ]);
  state.nodes = space.nodes;
  state.hints = space.variant_hints;
  state.tidy = tidyList.tidy;
  if (state.selected == null || !nodeById(state.selected))
    state.selected = children(null)[0]?.id ?? null;
  $("sp-layout").hidden = false;
  $("sp-status").textContent = "";
  renderUndo();
  renderTree();
  renderTidy();
  await loadDetail();
}

async function boot() {
  $("sp-retry").addEventListener("click", () => {
    $("sp-offline").hidden = true;
    void boot();
  });
  $("sp-undo-button").addEventListener("click", () => {
    if (state.undo) void undoTidy(state.undo.tidyId);
  });
  $("sp-tidy-toggle").addEventListener("click", () => {
    state.tidyOpen = !state.tidyOpen;
    renderTidy();
  });
  try {
    const session = await api("/api/v2/auth/session");
    state.csrf = session.csrf_token || null;
  } catch (error) {
    return handleFailure(error);
  }
  $("sp-locked").hidden = Boolean(state.csrf);
  $("sp-status").textContent = "Loading…";
  try {
    await reload();
  } catch (error) {
    $("sp-status").textContent = "";
    handleFailure(error);
  }
}

void boot();
