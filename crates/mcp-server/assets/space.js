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
  expanded: new Set(),
  expandedKnown: false, // false until stored or defaulted on first load
  filter: "",
  focusId: null, // roving tabindex target
};

const EXPANDED_KEY = "space.expanded";
function loadExpanded() {
  try {
    const raw = localStorage.getItem(EXPANDED_KEY);
    if (raw == null) return;
    const list = JSON.parse(raw);
    if (!Array.isArray(list)) return;
    state.expanded = new Set(list.filter((id) => Number.isInteger(id)));
    state.expandedKnown = true;
  } catch {
    // storage unavailable or corrupt: fall back to the default
  }
}
function saveExpanded() {
  try {
    localStorage.setItem(EXPANDED_KEY, JSON.stringify([...state.expanded]));
  } catch {
    // remembering is a nicety; ignore
  }
}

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
const weekdayLabel = (date) =>
  new Date(`${date}T12:00:00`).toLocaleDateString(undefined, {
    weekday: "short",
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
  if (error.status === 403)
    return showError("Unlock changes on Daily, then try again.");
  if (error.status === 0) {
    $("sp-offline").hidden = false;
    return;
  }
  showError(error.message);
}

// ---- Focus helpers ----

function focusSelected() {
  const row = document.querySelector(`[data-key="select:${state.selected}"]`);
  (row || document.querySelector("#sp-node h2"))?.focus();
}

function focusMore(id) {
  document.querySelector(`[data-key="more:${id}"]`)?.focus();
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
    focusSelected();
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
    const earlier = state.undo
      ? " Earlier changes can be undone from Recent tidy-ups."
      : "";
    state.undo = {
      tidyId: result.tidy_id,
      text: text + earlier,
      nodeId: body.node_id,
    };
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
  menu.setAttribute("aria-label", `Options for ${node.name}`);
  const close = () => {
    state.menu = null;
    renderTree();
    focusMore(node.id);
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
      const name = input.value.trim().replace(/\s+/g, " ");
      if (!name) return showError("Give it a name.");
      if (name === node.name) {
        showError("");
        return close();
      }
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
          `Merged ${node.name} into ${other.name}. Its hours now count under ${other.name}.`,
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

const nameMatches = (node) =>
  node.name.toLowerCase().includes(state.filter.trim().toLowerCase());

// With a filter: matches plus the ancestors that lead to them.
function filterShown() {
  const shown = new Set();
  for (const node of state.nodes) {
    if (!nameMatches(node)) continue;
    for (let at = node; at; at = nodeById(at.parent_id)) shown.add(at.id);
  }
  return shown;
}

const filtering = () => state.filter.trim() !== "";
const hasNewBelow = (id) =>
  children(id).some((kid) => kid.is_new || hasNewBelow(kid.id));
const isOpen = (node, shown) =>
  filtering()
    ? children(node.id).some((kid) => shown.has(kid.id))
    : state.expanded.has(node.id);

function revealNode(id) {
  let changed = false;
  for (
    let at = nodeById(nodeById(id)?.parent_id);
    at;
    at = nodeById(at.parent_id)
  )
    if (!state.expanded.has(at.id)) {
      state.expanded.add(at.id);
      changed = true;
    }
  if (changed) saveExpanded();
}

function setOpen(id, open) {
  if (open) state.expanded.add(id);
  else state.expanded.delete(id);
  saveExpanded();
}

function treeList(parentId, shown, level = 1) {
  const items = children(parentId).filter(
    (node) => !shown || shown.has(node.id),
  );
  if (!items.length) return null;
  const list = el("ul");
  list.setAttribute("role", parentId == null ? "tree" : "group");
  if (parentId == null) list.setAttribute("aria-label", "Products");
  for (const node of items) {
    const item = el("li");
    const kids = children(node.id);
    const open = kids.length > 0 && isOpen(node, shown);
    item.setAttribute("role", "treeitem");
    item.setAttribute("aria-level", String(level));
    item.setAttribute("aria-selected", String(state.selected === node.id));
    item.setAttribute("aria-labelledby", `sp-n-${node.id}`);
    if (kids.length) item.setAttribute("aria-expanded", String(open));
    const row = el("div", "sp-row");
    if (kids.length) {
      const chevron = button(open ? "▾" : "▸", "sp-chevron", () => {
        setOpen(node.id, !state.expanded.has(node.id));
        state.focusId = node.id;
        renderTree();
        document.querySelector(`[data-key="chevron:${node.id}"]`)?.focus();
      });
      chevron.dataset.key = `chevron:${node.id}`;
      chevron.tabIndex = -1;
      chevron.disabled = filtering();
      chevron.setAttribute(
        "aria-label",
        `${open ? "Hide" : "Show"} features of ${node.name}`,
      );
      chevron.setAttribute("aria-expanded", String(open));
      row.append(chevron);
    } else if (level === 1) {
      row.append(el("span", "sp-chevron-gap"));
    }
    const select = button("", "sp-select", () => selectNode(node.id));
    select.dataset.key = `select:${node.id}`;
    select.dataset.id = String(node.id);
    select.tabIndex = -1;
    if (state.selected === node.id) select.setAttribute("aria-current", "true");
    const name = el("span", "sp-name");
    name.id = `sp-n-${node.id}`;
    const title = el("span");
    const showDot =
      node.is_new || (kids.length > 0 && !open && hasNewBelow(node.id));
    if (showDot) {
      const dot = el("span", "sp-dot");
      dot.title = "New in the last 7 days";
      title.append(
        dot,
        el("span", "sp-sr", node.is_new ? "New" : "Contains a new feature"),
      );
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
    const meta = el("span", "sp-meta");
    meta.append(el("span", "sp-hours", hoursText(node.minutes_this_week)));
    if (kids.length && !open)
      meta.append(
        el(
          "span",
          "sp-count",
          `${kids.length} ${kids.length === 1 ? "feature" : "features"}`,
        ),
      );
    select.append(name, meta);
    const more = button("⋯", "sp-more", () => {
      state.menu =
        state.menu?.id === node.id ? null : { id: node.id, sub: null };
      renderTree();
    });
    more.dataset.key = `more:${node.id}`;
    more.setAttribute("aria-label", `Options for ${node.name}`);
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
      merge.dataset.key = `hint-merge:${node.id}`;
      const dismiss = button("Not the same", "link-button", () =>
        dismissHint(node.id, hint.target_id),
      );
      dismiss.dataset.key = `hint-dismiss:${node.id}`;
      dismiss.setAttribute(
        "aria-label",
        `${node.name} is not the same as ${hint.target_name}`,
      );
      dismiss.disabled = !state.csrf;
      note.append(merge, " ", dismiss);
      item.append(note);
    }
    if (state.menu?.id === node.id) item.append(menuFor(node));
    const sub = open ? treeList(node.id, shown, level + 1) : null;
    if (sub) item.append(sub);
    list.append(item);
  }
  return list;
}

async function dismissHint(variantId, targetId) {
  showError("");
  try {
    await api("/api/v2/space/hints/dismiss", {
      method: "POST",
      body: JSON.stringify({ variant_id: variantId, target_id: targetId }),
    });
    await reload();
    focusSelected();
  } catch (error) {
    handleFailure(error);
  }
}

function selectNode(id) {
  state.selected = id;
  state.focusId = id;
  revealNode(id);
  renderTree();
  document
    .querySelector(`[data-key="select:${id}"]`)
    ?.focus({ preventScroll: true });
  void loadDetail(true);
}

function visibleRows() {
  return [...document.querySelectorAll("#sp-tree .sp-select")];
}

function setRoving(row) {
  for (const other of visibleRows()) other.tabIndex = other === row ? 0 : -1;
}

function focusRow(row) {
  if (!row) return;
  state.focusId = Number(row.dataset.id);
  setRoving(row);
  row.focus();
}

function renderTree() {
  const focused = document.activeElement?.dataset?.key;
  const shown = filtering() ? filterShown() : null;
  const roots = treeList(null, shown);
  $("sp-tree").replaceChildren(
    ...(roots
      ? [roots]
      : [
          el(
            "p",
            "subtle sp-empty",
            filtering()
              ? "No matches"
              : "Nothing here yet. Products appear when agents report them.",
          ),
        ]),
  );
  const rows = visibleRows();
  setRoving(
    rows.find((row) => Number(row.dataset.id) === state.focusId) ||
      rows.find((row) => Number(row.dataset.id) === state.selected) ||
      rows[0],
  );
  const expandable = state.nodes.filter((node) => children(node.id).length);
  const toggle = $("sp-expand-all");
  const anyOpen = expandable.some((node) => state.expanded.has(node.id));
  toggle.textContent = anyOpen ? "Collapse all" : "Expand all";
  toggle.hidden = !expandable.length || filtering();
  if (focused) document.querySelector(`[data-key="${focused}"]`)?.focus();
}

function onTreeKey(event) {
  const row = event.target.closest?.(".sp-select");
  if (!row || event.altKey || event.ctrlKey || event.metaKey) return;
  const rows = visibleRows();
  const at = rows.indexOf(row);
  const node = nodeById(Number(row.dataset.id));
  const shown = filtering() ? filterShown() : null;
  const kids = children(node.id).filter((kid) => !shown || shown.has(kid.id));
  const open = children(node.id).length > 0 && isOpen(node, shown);
  let handled = true;
  if (event.key === "ArrowDown")
    focusRow(rows[Math.min(at + 1, rows.length - 1)]);
  else if (event.key === "ArrowUp") focusRow(rows[Math.max(at - 1, 0)]);
  else if (event.key === "Home") focusRow(rows[0]);
  else if (event.key === "End") focusRow(rows[rows.length - 1]);
  else if (event.key === "ArrowRight") {
    if (!children(node.id).length) return;
    if (!open && !filtering()) {
      setOpen(node.id, true);
      state.focusId = node.id;
      renderTree();
      document.querySelector(`[data-key="select:${node.id}"]`)?.focus();
    } else if (kids.length) {
      focusRow(document.querySelector(`[data-key="select:${kids[0].id}"]`));
    }
  } else if (event.key === "ArrowLeft") {
    if (open && !filtering()) {
      setOpen(node.id, false);
      state.focusId = node.id;
      renderTree();
      document.querySelector(`[data-key="select:${node.id}"]`)?.focus();
    } else if (node.parent_id != null) {
      focusRow(document.querySelector(`[data-key="select:${node.parent_id}"]`));
    }
  } else handled = false; // Enter and Space press the button natively
  if (handled) event.preventDefault();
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
  title.tabIndex = -1;
  if (node.is_new)
    title.append(el("span", "sp-dot"), el("span", "sp-sr", "New"));
  title.append(node.name);
  const head = el("div");
  head.append(
    title,
    el(
      "p",
      "subtle",
      `${node.kind === "feature" && node.parent_name ? `${node.parent_name} › ` : ""}Last activity ${
        detail.last_activity ? dayLabel(detail.last_activity) : "none yet"
      } · ${hoursText(detail.minutes_this_week)} in the last 7 days`,
    ),
  );
  const parts = [head];
  if (node.is_new) {
    const notice = el("div", "notice info");
    notice.append(
      el("p", "", "First seen in the last 7 days. Nothing to confirm."),
    );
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
      bar.append(el("span", "", weekdayLabel(day.date)));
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
        button(child.name, "quiet", () => selectNode(child.id)),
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
    for (const entry of detail.tidy)
      list.append(
        el("li", "", entry.undone ? `${entry.text} (undone)` : entry.text),
      );
    log.append(list);
    parts.push(log);
  }
  root.replaceChildren(...parts);
}

async function loadDetail(focusHeading = false) {
  const wanted = state.selected;
  if (wanted == null) {
    state.detail = null;
    return renderNode();
  }
  try {
    const detail = await api(`/api/v2/space/${wanted}`);
    if (state.selected !== wanted) return; // a newer selection won
    state.detail = detail;
  } catch (error) {
    if (state.selected !== wanted) return;
    if (error.status === 404) {
      state.selected = null;
      state.detail = null;
    } else return handleFailure(error);
  }
  renderNode();
  if (focusHeading) {
    const root = $("sp-node");
    if (window.matchMedia("(max-width: 760px)").matches)
      root.scrollIntoView({ block: "start" });
    root.querySelector("h2")?.focus({ preventScroll: true });
  }
}

// ---- Tidy-ups list ----

function renderTidy() {
  $("sp-tidy-toggle").textContent = `Recent tidy-ups (${state.tidy.length})`;
  $("sp-tidy-toggle").setAttribute("aria-expanded", String(state.tidyOpen));
  $("sp-tidy").hidden = !state.tidyOpen;
  const items = state.tidy.map((entry) => {
    const item = el("li");
    item.append(
      el(
        "span",
        entry.undone ? "undone" : "",
        entry.undone ? `${entry.text} (undone)` : entry.text,
      ),
    );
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
  $("sp-offline").hidden = true;
  const [space, tidyList] = await Promise.all([
    api("/api/v2/space"),
    api("/api/v2/space/tidy?limit=10"),
  ]);
  state.nodes = space.nodes;
  state.hints = space.variant_hints;
  state.tidy = tidyList.tidy;
  if (state.selected == null || !nodeById(state.selected))
    state.selected = children(null)[0]?.id ?? null;
  if (!state.expandedKnown) {
    const latest = children(null)
      .filter((node) => children(node.id).length)
      .sort((a, b) =>
        (b.last_activity || "").localeCompare(a.last_activity || ""),
      )[0];
    if (latest) state.expanded.add(latest.id);
    state.expandedKnown = true;
    saveExpanded();
  }
  revealNode(state.selected);
  $("sp-layout").hidden = false;
  $("sp-status").textContent = "";
  renderUndo();
  renderTree();
  renderTidy();
  await loadDetail();
}

document.addEventListener("keydown", (event) => {
  if (event.key !== "Escape" || !state.menu) return;
  const id = state.menu.id;
  state.menu = null;
  renderTree();
  focusMore(id);
});

async function boot() {
  loadExpanded();
  $("sp-tree").addEventListener("keydown", onTreeKey);
  $("sp-filter").addEventListener("input", (event) => {
    state.filter = event.target.value;
    renderTree();
  });
  $("sp-expand-all").addEventListener("click", () => {
    const parents = state.nodes.filter((node) => children(node.id).length);
    const anyOpen = parents.some((node) => state.expanded.has(node.id));
    state.expanded = new Set(anyOpen ? [] : parents.map((node) => node.id));
    revealNode(state.selected);
    saveExpanded();
    renderTree();
  });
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
