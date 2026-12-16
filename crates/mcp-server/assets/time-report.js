// Time report: rows of day × project with estimated hours the owner can adjust.
// Overrides are saved per row; the evidence itself is never changed.

import { showNotice, hideNotice, setLocked, registerKeys } from "./shell.js";

const $ = (id) => document.getElementById(id);
const state = {
  space: "all",
  custom: false,
  fullReport: null,
  products: [],
  csrf: null,
  report: null,
  loadedQuery: null,
  dirty: false,
  mode: "days",
  weekStart: null,
  opened: null,
  collapsed: new Set(),
  lines: [],
  aiWritten: new Set(),
};
const MAX_DAYS = 31;

function el(tag, className = "", text = "") {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  return node;
}

function button(text, className = "") {
  const node = el("button", className, text);
  node.type = "button";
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

const iso = (date) =>
  `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;

function preset(name) {
  const today = new Date();
  const monday = new Date(today);
  monday.setDate(today.getDate() - ((today.getDay() + 6) % 7));
  if (name === "this-week") return [monday, today];
  if (name === "last-week") {
    const start = new Date(monday);
    start.setDate(monday.getDate() - 7);
    const end = new Date(monday);
    end.setDate(monday.getDate() - ($("tr-weekdays").checked ? 3 : 1));
    return [start, end];
  }
  if (name === "last-month")
    return [
      new Date(today.getFullYear(), today.getMonth() - 1, 1),
      new Date(today.getFullYear(), today.getMonth(), 0),
    ];
  return [new Date(today.getFullYear(), today.getMonth(), 1), today];
}

function controlsQuery() {
  return new URLSearchParams({
    from: $("tr-from").value,
    to: $("tr-to").value,
    weekdays_only: String($("tr-weekdays").checked),
    exclude_projects: $("tr-exclude").value,
  }).toString();
}

const rowMinutes = (row) => row.override_minutes ?? row.observed_minutes;
const rowText = (row) => row.override_description ?? row.description;
const fn = (value) => String(Math.round(value * 100) / 100);
const hoursOf = (minutes) => (minutes || 0) / 60;
const fh = (minutes) => `${fn(hoursOf(minutes))} h`;
const WEEK_TARGET_HOURS = 40;
const OTHER = "Other";
const NAMES = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const parseDate = (date) => new Date(`${date}T12:00:00`);
const shortDay = (date) =>
  parseDate(date).toLocaleDateString(undefined, {
    weekday: "short",
    day: "numeric",
    month: "short",
  });
const longDay = (date) =>
  parseDate(date).toLocaleDateString(undefined, {
    weekday: "long",
    month: "short",
    day: "numeric",
  });
const spaceOf = (row) => (row.space_path?.length ? row.space_path : [OTHER]);
const pathText = (path) => path.join(" › ");
const keyOf = (path) => path.join("\u001f");

function rowSource(row) {
  if (row.manual) return ["you", "added by you"];
  if (row.override_minutes != null) return ["edited", "edited"];
  return ["", "estimate"];
}

// Parse "1.5", "1,5", "45m", "1h30" into hours; null when it is not a number.
function parseHours(text) {
  const value = text.trim().toLowerCase().replace(",", ".");
  if (value === "") return 0;
  if (/^\d+(\.\d+)?$/.test(value)) return Number(value);
  const found = parseDurations(text);
  return found.length === 1 && found[0].text === text.trim()
    ? found[0].minutes / 60
    : null;
}

// ---- Space tree built from rows ----

const sumRows = (rows) =>
  rows.reduce((total, row) => total + (rowMinutes(row) || 0), 0);

function buildTree(rows) {
  const root = { name: "", key: "", depth: -1, kids: [], rows: [] };
  for (const row of rows) {
    const path = spaceOf(row);
    let node = root;
    path.forEach((name, index) => {
      let next = node.kids.find((item) => item.name === name);
      if (!next) {
        next = {
          name,
          key: keyOf(path.slice(0, index + 1)),
          path: path.slice(0, index + 1),
          depth: index,
          kids: [],
          rows: [],
        };
        node.kids.push(next);
      }
      node = next;
    });
    node.rows.push(row);
  }
  const total = (node) =>
    sumRows(node.rows) + node.kids.reduce((s, kid) => s + total(kid), 0);
  const order = (node) => {
    node.kids.sort(
      (a, b) =>
        (a.name === OTHER && !a.depth) - (b.name === OTHER && !b.depth) ||
        total(b) - total(a) ||
        a.name.localeCompare(b.name),
    );
    node.kids.forEach(order);
  };
  order(root);
  return root;
}

const nodeRows = (node) => [
  ...node.rows,
  ...node.kids.flatMap((kid) => nodeRows(kid)),
];

function markStale() {
  if (!state.report) return;
  state.dirty = state.mode === "days" && controlsQuery() !== state.loadedQuery;
  $("tr-stale").hidden = !state.dirty;
  $("tr-copy").disabled = state.dirty;
  $("tr-csv").disabled = state.dirty;
}

function setPreset(name) {
  for (const item of document.querySelectorAll("[data-preset]"))
    item.setAttribute("aria-pressed", String(item.dataset.preset === name));
}

function say(text, isError = false) {
  const status = $("tr-status");
  status.classList.toggle("is-error", isError);
  status.replaceChildren(text);
}

async function saveRow(row, minutes, description = row.override_description) {
  say("Saving…");
  try {
    await api("/api/v2/time-report/override", {
      method: "PUT",
      body: JSON.stringify({
        date: row.date,
        key: row.key,
        minutes,
        description,
      }),
    });
    row.override_minutes = minutes;
    row.override_description = description;
    return true;
  } catch (error) {
    say(`Not saved: ${error.message}`, true);
    return false;
  }
}

// Turn typed text into saved minutes. Returns the new minutes, or null when
// nothing was saved (invalid, unchanged or the save failed).
async function commitHours(row, input, show) {
  const typed = parseHours(input.value);
  if (typed == null || typed < 0 || typed > 24) {
    input.setAttribute("aria-invalid", "true");
    say("Use a number or a duration like 1.5, 45m or 1h30 (up to 24 h).", true);
    input.value = show(rowMinutes(row));
    setTimeout(() => input.removeAttribute("aria-invalid"), 1800);
    return null;
  }
  input.removeAttribute("aria-invalid");
  const minutes = Math.round((typed * 60) / 15) * 15;
  if (minutes === Math.round(rowMinutes(row) / 15) * 15) {
    input.value = show(rowMinutes(row));
    return null;
  }
  if (!(await saveRow(row, minutes))) return null;
  input.value = show(minutes);
  say(
    minutes / 60 !== typed
      ? `Saved. Rounded to ${fh(minutes)}. Marked as edited.`
      : "Saved. Marked as edited.",
  );
  return minutes;
}

// ---- Days view ----

const chevron = () => {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("width", "10");
  svg.setAttribute("height", "10");
  svg.setAttribute("viewBox", "0 0 10 10");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
  path.setAttribute("d", "M3 1l4 4-4 4");
  path.setAttribute("fill", "none");
  path.setAttribute("stroke", "currentColor");
  path.setAttribute("stroke-width", "1.6");
  svg.append(path);
  return svg;
};

function updatePill(row, pill) {
  const [kind, label] = rowSource(row);
  pill.className = `pill ${kind}`.trim();
  pill.textContent = label;
}

const rowId = (row) => `${row.date}\u001f${row.key}`;

// The description is plain text; a click turns it into a textarea.
function descriptionView(row) {
  const wrap = el("span", "desc");
  const show = () => {
    const edit = button(rowText(row) || "(no description)", "d tr-desc");
    edit.disabled = !state.csrf;
    edit.title = "Click to edit";
    edit.addEventListener("click", () => {
      const area = el("textarea", "tr-desc-edit");
      area.rows = 2;
      area.value = rowText(row);
      area.setAttribute(
        "aria-label",
        `Description for ${pathText(spaceOf(row))}, ${shortDay(row.date)}`,
      );
      let done = false;
      const finish = async (save) => {
        if (done) return;
        done = true;
        const value = area.value.trim();
        if (save && value !== rowText(row).trim()) {
          if (await saveRow(row, row.override_minutes, value || null)) {
            state.aiWritten.delete(rowId(row));
            say("Saved.");
          }
        }
        wrap.replaceChildren();
        show();
      };
      area.addEventListener("keydown", (event) => {
        if (event.key === "Enter" && !event.shiftKey) {
          event.preventDefault();
          void finish(true);
        }
        if (event.key === "Escape") void finish(false);
      });
      area.addEventListener("blur", () => void finish(true));
      edit.replaceWith(area);
      area.focus();
    });
    wrap.append(edit);
    if (row.override_description != null && row.description) {
      const restore = button("restore original", "link-button tr-reset");
      restore.disabled = !state.csrf;
      restore.addEventListener("click", async () => {
        if (await saveRow(row, row.override_minutes, null)) {
          state.aiWritten.delete(rowId(row));
          say("Original text restored.");
          wrap.replaceChildren();
          show();
        }
      });
      wrap.append(" ", restore);
    }
  };
  show();
  return wrap;
}

async function rewrite(date, keys, trigger, force = false) {
  const label = trigger.textContent;
  trigger.disabled = true;
  trigger.textContent = "Rewriting…";
  const day = state.report.days.find((item) => item.date === date);
  const before = new Map(
    day.rows.map((row) => [row.key, row.override_description]),
  );
  try {
    const result = await api("/api/v2/time-report/rewrite", {
      method: "POST",
      body: JSON.stringify({ date, keys, force }),
    });
    const changed = [];
    for (const written of result.rows) {
      const row = day.rows.find((item) => item.key === written.key);
      if (!row) continue;
      row.override_description = written.description;
      state.aiWritten.add(rowId(row));
      changed.push(row);
    }
    renderDays();
    const kept = result.skipped_keys?.length || 0;
    const undo = button("Undo", "link-button");
    undo.addEventListener("click", async () => {
      for (const row of changed) {
        const previous = before.get(row.key) ?? null;
        if (await saveRow(row, row.override_minutes, previous))
          state.aiWritten.delete(rowId(row));
      }
      renderDays();
      say("Rewrite undone.");
    });
    say(
      `Rewrote ${changed.length} with ${result.model}.${kept ? ` Kept ${kept} you wrote or beyond the limit.` : ""} `,
    );
    $("tr-status").append(undo);
    setTimeout(() => undo.remove(), 30000);
  } catch (error) {
    trigger.disabled = false;
    trigger.textContent = label;
    say(`Not rewritten: ${error.message}`, true);
  }
}

function entryRow(row, label, depth) {
  const item = el("div", "er");
  item.style.setProperty("--d", String(depth));
  item.dataset.row = `${row.date}\u001f${row.key}`;
  const text = el("div", "tx");
  if (label) text.append(el("b", "", label), " ");
  text.append(descriptionView(row));
  const day = state.report?.days?.find((day) => day.date === row.date);
  if (row.description_source === "daily_note" && day?.reviewed_revision_number)
    text.append(
      el(
        "span",
        "hint",
        `Reviewed summary · revision ${day.reviewed_revision_number}${day.current_revision_number > day.reviewed_revision_number ? ` · newer draft revision ${day.current_revision_number} not reviewed` : ""}${row.override_description != null ? " · your description override retained" : ""}`,
      ),
    );
  if (spaceOf(row)[0] === OTHER)
    text.append(el("span", "hint", "not placed yet · still counts"));
  if (row.event_ids.length && !row.manual) {
    const evidence = el(
      "a",
      "tr-evidence",
      `activity (${row.event_ids.length})`,
    );
    evidence.href = `/?date=${row.date}`;
    evidence.target = "_blank";
    evidence.rel = "noopener";
    evidence.setAttribute(
      "aria-label",
      `Show ${row.event_ids.length} activity updates for ${longDay(row.date)} in a new tab`,
    );
    text.append(" ", evidence);
  }
  const input = el("input", "hin");
  input.type = "text";
  input.inputMode = "decimal";
  input.value = fh(rowMinutes(row));
  input.disabled = !state.csrf;
  input.setAttribute(
    "aria-label",
    `Hours for ${label || pathText(spaceOf(row))}, ${shortDay(row.date)}`,
  );
  const pill = el("span", "");
  updatePill(row, pill);
  const slot = el("span", "pl");
  const reset = button("reset", "link-button tr-reset");
  const syncReset = () => {
    reset.hidden = !(
      row.override_minutes != null &&
      row.observed_minutes != null &&
      !row.manual
    );
  };
  reset.disabled = !state.csrf;
  reset.title = "Use the estimated hours again";
  reset.setAttribute(
    "aria-label",
    `Use estimated hours for ${label || pathText(spaceOf(row))}, ${shortDay(row.date)}`,
  );
  reset.addEventListener("click", async () => {
    if (!(await saveRow(row, null))) return;
    input.value = fh(rowMinutes(row));
    updatePill(row, pill);
    syncReset();
    say("Estimate restored.");
    refreshDays();
  });
  syncReset();
  slot.append(pill, reset);
  input.addEventListener("focus", () => input.select());
  input.addEventListener("keydown", (event) => {
    if (event.key === "Enter") input.blur();
    if (event.key === "Escape") {
      input.value = fh(rowMinutes(row));
      input.blur();
    }
  });
  input.addEventListener("change", async () => {
    if ((await commitHours(row, input, fh)) != null) {
      updatePill(row, pill);
      syncReset();
      refreshDays();
    }
  });
  const ai = button("Rewrite with AI", "quiet tr-ai");
  ai.disabled =
    !state.csrf ||
    row.manual ||
    !row.event_ids.length ||
    row.flags.includes("lifecycle_only");
  ai.addEventListener("click", () => {
    const own =
      row.override_description != null && !state.aiWritten.has(rowId(row));
    if (
      own &&
      !window.confirm("Replace the description you wrote with an AI rewrite?")
    )
      return;
    void rewrite(row.date, [row.key], ai, own);
  });
  item.append(text, input, slot, ai);
  return item;
}

function nodeDays(node, date) {
  const single = !node.kids.length && node.rows.length === 1;
  if (single) return [entryRow(node.rows[0], node.name, node.depth)];
  const id = `${date}\u001f${node.key}`;
  const open = !state.collapsed.has(id);
  const head = el("div", "nh");
  head.style.setProperty("--d", String(node.depth));
  const toggle = button("", "tg");
  toggle.append(chevron(), node.name);
  toggle.setAttribute("aria-expanded", String(open));
  toggle.dataset.node = id;
  const sub = el("span", "hs", fh(sumRows(nodeRows(node))));
  sub.dataset.nodeSum = id;
  head.append(toggle, sub);
  const out = [head];
  if (open) {
    for (const row of node.rows) out.push(entryRow(row, "", node.depth + 1));
    for (const kid of node.kids) out.push(...nodeDays(kid, date));
  }
  return out;
}

function daySummary(day) {
  const rows = workRows(day);
  const mine = sumRows(rows.filter((row) => row.manual));
  const summary = el("span", "ds");
  summary.append(
    "Reported ",
    el("b", "", fh(sumRows(rows))),
    " · agents active about ",
    el("b", "", fh(day.observed_minutes)),
    " · added by you ",
    el("b", "", fh(mine)),
  );
  return summary;
}

// Update sums in place so other rows keep their focus and typing.
function refreshDays() {
  for (const section of document.querySelectorAll("[data-day-section]")) {
    const day = state.report.days.find(
      (item) => item.date === section.dataset.daySection,
    );
    const old = section.querySelector(".ds");
    if (day && old) old.replaceWith(daySummary(day));
    if (!day) continue;
    const tree = buildTree(workRows(day));
    const find = (node) => [node, ...node.kids.flatMap(find)];
    for (const node of tree.kids.flatMap(find)) {
      const target = section.querySelector(
        `[data-node-sum="${CSS.escape(`${day.date}\u001f${node.key}`)}"]`,
      );
      if (target) target.textContent = fh(sumRows(nodeRows(node)));
    }
  }
  renderRange();
}

function renderDays() {
  const report = state.report;
  const days = report.days
    .filter((day) => workRows(day).length)
    .sort((a, b) => b.date.localeCompare(a.date));
  if (!state.opened) {
    state.opened = new Set(days.slice(0, 2).map((day) => day.date));
  }
  const sections = days.map((day) => {
    const open = state.opened.has(day.date);
    const section = el("section", "day");
    section.id = `day-${day.date}`;
    section.dataset.daySection = day.date;
    const head = button("", "dh");
    head.setAttribute("aria-expanded", String(open));
    head.dataset.day = day.date;
    head.append(el("span", "dn", longDay(day.date)), daySummary(day));
    const headRow = el("div", "dhr");
    const rewriteDay = button("Rewrite day with AI", "quiet tr-ai");
    rewriteDay.disabled = !state.csrf;
    rewriteDay.setAttribute(
      "aria-label",
      `Rewrite descriptions for ${shortDay(day.date)} with AI`,
    );
    rewriteDay.addEventListener("click", () =>
      rewrite(day.date, [], rewriteDay),
    );
    const seeDay = el("a", "tr-see", "See the day");
    seeDay.href = `/?date=${day.date}`;
    headRow.append(head, seeDay, rewriteDay);
    section.append(headRow);
    if (open) {
      const body = el("div", "dbody");
      body.append(
        ...buildTree(workRows(day)).kids.flatMap((kid) =>
          nodeDays(kid, day.date),
        ),
      );
      if (day.excluded_events)
        body.append(
          el(
            "p",
            "subtle",
            `${day.excluded_events} updates left out by your filter.`,
          ),
        );
      if (day.truncated)
        body.append(
          el(
            "p",
            "notice",
            "This day has more activity than one report reads; hours may be low.",
          ),
        );
      section.append(body);
    }
    return section;
  });
  $("tr-body").replaceChildren(...sections);
  say(
    days.length
      ? `${days.length} days with work. Hours leave out gaps over ${report.idle_gap_minutes} minutes and count parallel sessions once.`
      : `No recorded work between ${report.from} and ${report.to}. Try another period or check Leave out projects.`,
  );
}

// ---- Week view ----

const mondayOf = (date) => {
  const day = new Date(date);
  day.setDate(day.getDate() - ((day.getDay() + 6) % 7));
  return day;
};
const addDays = (date, count) => {
  const next = new Date(date);
  next.setDate(next.getDate() + count);
  return next;
};
const weekDates = () =>
  NAMES.map((_, index) => iso(addDays(state.weekStart, index)));

// Rows shown in the grid: [{node, own}]. A page with pages below it is a sum
// row; its own hours sit on a "General" row under it.
function weekLines(tree) {
  const lines = [];
  const walk = (node) => {
    const parent = node.kids.length > 0;
    lines.push({ node, own: !parent });
    if (parent && !state.collapsed.has(`week\u001f${node.key}`)) {
      if (node.rows.some((row) => rowMinutes(row) != null))
        lines.push({ node, own: true, general: true });
      node.kids.forEach(walk);
    }
  };
  tree.kids.forEach(walk);
  return lines;
}

const cellRows = (line, date) =>
  (line.own ? line.node.rows : nodeRows(line.node)).filter(
    (row) => rowMinutes(row) != null && (date == null || row.date === date),
  );

function weekCell(line, date, index) {
  const cell = el("td", index > 4 ? "we" : "");
  cell.dataset.line = line.id;
  cell.dataset.date = date;
  const rows = cellRows(line, date);
  if (!rows.length) {
    cell.append(el("span", "zero", "–"));
  } else if (line.own && rows.length === 1) {
    const row = rows[0];
    const input = el("input", "wi");
    input.type = "text";
    input.inputMode = "decimal";
    input.value = fn(hoursOf(rowMinutes(row)));
    input.disabled = !state.csrf;
    input.setAttribute(
      "aria-label",
      `${pathText(spaceOf(row))} ${shortDay(date)} hours`,
    );
    input.addEventListener("focus", () => {
      input.select();
      $("tr-week-help").textContent =
        `Editing ${pathText(spaceOf(row))}, ${shortDay(date)}. Enter saves, Esc cancels. Changed estimates are marked edited.`;
    });
    input.addEventListener("blur", () => {
      $("tr-week-help").textContent = "";
    });
    input.addEventListener("keydown", (event) => {
      if (event.key === "Enter") input.blur();
      if (event.key === "Escape") {
        input.value = fn(hoursOf(rowMinutes(row)));
        input.blur();
      }
    });
    input.addEventListener("change", async () => {
      const show = (minutes) => fn(hoursOf(minutes));
      if ((await commitHours(row, input, show)) != null) refreshWeek();
    });
    cell.append(input);
  } else {
    const go = button(fn(hoursOf(sumRows(rows))), "wv");
    go.dataset.go = date;
    if (line.own) go.append(el("small", "", `×${rows.length}`));
    go.title = `${line.own ? `${rows.length} entries` : "Several rows"} · open ${shortDay(date)} in Days`;
    go.setAttribute(
      "aria-label",
      `${pathText(line.node.path)} ${shortDay(date)}: ${fn(hoursOf(sumRows(rows)))} hours, open in Days`,
    );
    cell.append(go);
  }
  return cell;
}

function renderWeek() {
  const dates = weekDates();
  const today = iso(new Date());
  const rows = workRowsOf(state.report);
  const tree = buildTree(rows);
  const lines = weekLines(tree);
  lines.forEach((line, index) => (line.id = String(index)));
  state.lines = lines;
  const table = el("table");
  const head = el("tr");
  const space = el("th", "nm", "Space");
  space.scope = "col";
  head.append(space);
  dates.forEach((date, index) => {
    const th = el(
      "th",
      date === today ? "today" : "",
      `${NAMES[index]} ${parseDate(date).getDate()}`,
    );
    th.scope = "col";
    head.append(th);
  });
  const totalHead = el("th", "tot", "Total");
  totalHead.scope = "col";
  head.append(totalHead);
  const thead = el("thead");
  thead.append(head);
  table.append(thead);
  const body = el("tbody");
  for (const line of lines) {
    const tr = el("tr", line.own ? "" : "ag");
    const name = el("th", "nm");
    name.scope = "row";
    name.style.setProperty(
      "--d",
      String(line.general ? line.node.depth + 1 : line.node.depth),
    );
    if (line.general) {
      name.append(el("span", "gen", "General"));
    } else if (line.node.kids.length) {
      const toggle = button("", "tg");
      toggle.append(chevron(), line.node.name);
      const id = `week\u001f${line.node.key}`;
      toggle.setAttribute("aria-expanded", String(!state.collapsed.has(id)));
      toggle.dataset.node = id;
      name.append(toggle);
    } else {
      name.append(el("span", "leaf", line.node.name));
    }
    if (line.node.name === OTHER && !line.node.depth && !line.general)
      name.append(el("span", "hint", "not placed yet"));
    tr.append(name);
    dates.forEach((date, index) => tr.append(weekCell(line, date, index)));
    const total = el("td", "tot", fn(hoursOf(sumRows(cellRows(line)))));
    total.dataset.lineTotal = line.id;
    tr.append(total);
    body.append(tr);
  }
  table.append(body);
  const foot = el("tfoot");
  const footRow = el("tr");
  const all = el("th", "nm", "All");
  all.scope = "row";
  footRow.append(all);
  dates.forEach((date) => {
    const cell = el("td");
    cell.dataset.colTotal = date;
    footRow.append(cell);
  });
  const grand = el("td", "tot");
  grand.id = "tr-grand";
  footRow.append(grand);
  foot.append(footRow);
  table.append(foot);
  const wrap = el("div", "wk");
  wrap.append(table);
  const target = el("div", "tgt");
  target.append(el("span", ""), el("span", "bar2"));
  target.lastChild.append(el("i"));
  target.firstChild.id = "tr-target";
  const help = el("div", "wh");
  help.id = "tr-week-help";
  help.setAttribute("aria-live", "polite");
  $("tr-body").replaceChildren(wrap, target, help);
  refreshWeek();
  say(
    rows.length
      ? ""
      : `No recorded work in the week of ${dates[0]}. Use the arrows to look at another week.`,
  );
}

function refreshWeek() {
  const rows = workRowsOf(state.report);
  for (const cell of document.querySelectorAll("td[data-line]")) {
    const line = state.lines[Number(cell.dataset.line)];
    const found = cellRows(line, cell.dataset.date);
    const go = cell.querySelector(".wv");
    if (go) go.firstChild.textContent = fn(hoursOf(sumRows(found)));
  }
  for (const total of document.querySelectorAll("[data-line-total]"))
    total.textContent = fn(
      hoursOf(sumRows(cellRows(state.lines[Number(total.dataset.lineTotal)]))),
    );
  for (const total of document.querySelectorAll("[data-col-total]")) {
    const minutes = sumRows(
      rows.filter((row) => row.date === total.dataset.colTotal),
    );
    total.textContent = minutes ? fn(hoursOf(minutes)) : "–";
  }
  const week = hoursOf(sumRows(rows));
  $("tr-grand").textContent = fn(week);
  const target = $("tr-target");
  target.replaceChildren();
  target.append(
    el("b", "", `${fn(week)} of ${WEEK_TARGET_HOURS} h`),
    " this week",
  );
  if (week > WEEK_TARGET_HOURS) target.append(" · over target");
  else if (week < WEEK_TARGET_HOURS)
    target.append(` · ${fn(WEEK_TARGET_HOURS - week)} h left`);
  target.nextSibling.firstChild.style.width = `${Math.min(100, (week / WEEK_TARGET_HOURS) * 100)}%`;
  renderRange();
}

// ---- Loading, modes and export ----

// Rows with only session start/stop pings carry no work.
const sessionOnly = (row) =>
  row.flags.includes("lifecycle_only") && row.override_minutes == null;
const workRows = (day) => day.rows.filter((row) => !sessionOnly(row));
const workRowsOf = (report) => report.days.flatMap(workRows);

function render() {
  const report = state.report;
  const rows = workRowsOf(report);
  setLocked(!state.csrf && rows.length > 0, {
    onSignedIn: () => location.reload(),
  });
  $("tr-bar").hidden = false;
  $("tr-export").hidden = false;
  $("tr-custom").hidden = state.mode !== "days";
  $("tr-mode-days").setAttribute("aria-pressed", String(state.mode === "days"));
  $("tr-mode-week").setAttribute("aria-pressed", String(state.mode === "week"));
  state.dirty = false;
  $("tr-stale").hidden = true;
  $("tr-copy").disabled = false;
  $("tr-csv").disabled = false;
  if (state.mode === "week") renderWeek();
  else renderDays();
  renderRange();
}

function renderRange() {
  if (!state.report) return;
  const rows = workRowsOf(state.report);
  const range = state.custom
    ? `${state.report.from} – ${state.report.to}`
    : `${shortDay(iso(state.weekStart))} – ${shortDay(iso(addDays(state.weekStart, 6)))}`;
  $("tr-range").textContent = state.custom
    ? "Custom period"
    : `Week ${isoWeek(state.weekStart).week}`;
  const how = el("a", "", "how?");
  how.href = "/glossary#estimate";
  $("tr-ctx").replaceChildren(
    `${range} · `,
    el("b", "", fh(sumRows(rows))),
    ", estimated from agent reports · ",
    how,
  );
  $("tr-copy").textContent =
    `Copy ${rows.length} row${rows.length === 1 ? "" : "s"}`;
}

function activeQuery() {
  if (state.mode === "days") {
    if (!state.custom) syncControlsToWeek();
    return controlsQuery();
  }
  return new URLSearchParams({
    from: iso(state.weekStart),
    to: iso(addDays(state.weekStart, 6)),
    weekdays_only: "false",
    exclude_projects: $("tr-exclude").value,
  }).toString();
}

function validate() {
  if (state.mode === "week") return true;
  const from = $("tr-from").value;
  const to = $("tr-to").value;
  const error = $("tr-form-error");
  let message = "";
  if (!from || !to) message = "Choose a start and end date.";
  else if (from > to) message = "The start date is after the end date.";
  else if ((Date.parse(to) - Date.parse(from)) / 86400000 + 1 > MAX_DAYS)
    message = `Choose up to ${MAX_DAYS} days.`;
  error.textContent = message;
  error.hidden = !message;
  return !message;
}

async function load(event) {
  event?.preventDefault();
  if (!validate()) return;
  const query = activeQuery();
  say("Loading…");
  try {
    state.fullReport = await api(`/api/v2/time-report?${query}`);
    state.report = filterReport(state.fullReport);
    state.loadedQuery = query;
    render();
    void loadWeekHours();
  } catch (error) {
    if (error.status === 401) return signedOut();
    say(`The report could not load: ${error.message}`, true);
  }
}

async function setMode(mode, afterLoad) {
  if (state.mode === mode && !afterLoad) return;
  state.mode = mode;
  state.collapsed = new Set();
  state.opened = null;
  writeUrl(false);
  await load();
  afterLoad?.();
}

// Open one day of the week grid in Days view.
async function goToDay(date) {
  state.custom = false;
  $("tr-weekdays").checked = false;
  setPreset(null);
  await setMode("days", () => {
    state.opened = new Set([...(state.opened || []), date]);
    render();
    const section = document.getElementById(`day-${date}`);
    section?.scrollIntoView({ block: "start" });
    section?.querySelector(".dh")?.focus();
  });
}

function signedOut() {
  $("qa-card").hidden = true;
  $("tr-custom").hidden = true;
  $("tr-bar").hidden = true;
  $("tr-export").hidden = true;
  $("tr-body").replaceChildren();
  $("tr-status").textContent = "";
  showNotice("signedout", { onSignedIn: () => boot() });
}

async function copyTable() {
  const lines = [
    ["Date", "Space", "Project", "Work item", "Hours", "Description"].join(
      "\t",
    ),
  ];
  for (const day of state.report.days)
    for (const row of workRows(day))
      lines.push(
        [
          row.date,
          row.space_path?.length ? pathText(row.space_path) : OTHER,
          row.project,
          row.work_item || "",
          fn(hoursOf(rowMinutes(row))),
          rowText(row).replace(/\s+/g, " "),
        ].join("\t"),
      );
  try {
    await navigator.clipboard.writeText(lines.join("\n"));
    say(`Copied ${lines.length - 1} rows. Paste them into your sheet.`);
  } catch {
    say("Clipboard access is unavailable; use Download CSV instead.", true);
  }
}

function downloadCsv() {
  window.location.assign(`/api/v2/time-report?${state.loadedQuery}&format=csv`);
}

// ---- Quick add: a line such as "[Sweet CRM › Onboarding] customer call 45m" ----

const qa = {
  nodes: [],
  opts: [],
  active: -1,
  dismissed: false,
  ctx: null,
  added: [],
  busy: false,
};
const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
];
const DURATION_RE =
  /(?<![\w.,])(?:(\d+(?:[.,]\d+)?)\s*(?:timmar|tim|hours?|hrs?|h)(?![a-z])(?:(\d{1,2})(?!\d)|\s(\d{1,2})\s?m(?:in)?(?![a-z]))?|(\d+)\s*(?:minutes?|mins?|m)(?![a-z]))/gi;
const DAY_RE =
  /(?<![\w])(yesterday|today|mon(?:day)?|tue(?:s|sday)?|wed(?:nesday)?|thu(?:r|rs|rsday)?|fri(?:day)?|sat(?:urday)?|sun(?:day)?)(?![\w])/i;
const low = (text) => text.toLowerCase();
const midday = (date = new Date()) =>
  new Date(date.getFullYear(), date.getMonth(), date.getDate(), 12);
const fmtDay = (date) =>
  `${WEEKDAYS[date.getDay()]} ${date.getDate()} ${MONTHS[date.getMonth()]}`;
const fmtHours = (minutes) => `${Math.round((minutes / 60) * 100) / 100} h`;

function parseDurations(text) {
  return [...text.matchAll(DURATION_RE)].map((match) => {
    const minutes =
      match[4] != null
        ? Number(match[4])
        : parseFloat(match[1].replace(",", ".")) * 60 +
          Number(match[2] || match[3] || 0);
    return { text: match[0], minutes: Math.round(minutes), index: match.index };
  });
}

function parseDay(text) {
  const today = midday();
  const match = text.match(DAY_RE);
  if (!match) return { date: today, word: "", relative: "today" };
  const word = low(match[1]);
  const date = new Date(today);
  if (word === "yesterday") {
    date.setDate(date.getDate() - 1);
    return { date, word: match[0], relative: "yesterday" };
  }
  if (word === "today") return { date, word: match[0], relative: "today" };
  const target = WEEKDAYS.findIndex((day) => low(day) === word.slice(0, 3));
  date.setDate(date.getDate() - ((today.getDay() - target + 7) % 7 || 7));
  return { date, word: match[0], relative: "" };
}

// Space as a tree: products (any depth under groups), then any depth of pages.
const products = () => qa.nodes.filter((node) => node.kind === "product");
const children = (node) =>
  qa.nodes.filter(
    (item) => item.parent_id === node.id && item.kind !== "group",
  );
const hasName = (node, text) =>
  low(node.name) === low(text.trim()) ||
  (node.aliases || []).some((alias) => low(alias) === low(text.trim()));
const origin = (node) => (node.origin === "agent" ? 1 : 0);
const byRecent = (a, b) =>
  (b.last_activity || "").localeCompare(a.last_activity || "") ||
  origin(a) - origin(b) ||
  a.name.localeCompare(b.name);

function ago(node) {
  if (!node.last_activity) return "";
  const [y, m, d] = node.last_activity.split("-").map(Number);
  const days = Math.round((midday() - new Date(y, m - 1, d, 12)) / 86400000);
  if (days <= 0) return "active today";
  return `${days}d ago`;
}

// Walk the typed names down the tree: [{name, node|null}], stopping being known
// at the first name that is not there.
function resolveChain(names) {
  const chain = [];
  let parent = null;
  let known = true;
  names.forEach((name, depth) => {
    const pool = depth === 0 ? products() : parent ? children(parent) : [];
    const node = known ? pool.find((item) => hasName(item, name)) : null;
    if (!node) known = false;
    chain.push({ name: node ? node.name : name, node: node || null });
    parent = node || null;
  });
  return chain;
}

function parseLine(value) {
  const tag = value.match(/\[([^\]]*)\]/);
  const open = !tag && value.includes("[");
  let rest = value;
  let path = [];
  if (tag) {
    rest = value.replace(tag[0], " ");
    const names = tag[1]
      .split(/\s*[›/]\s*/)
      .map((part) => part.trim())
      .filter(Boolean);
    path = resolveChain(names);
  } else if (open) rest = value.slice(0, value.indexOf("["));
  const durations = parseDurations(rest);
  const day = parseDay(rest);
  let description = rest;
  if (durations.length === 1)
    description = description.replace(durations[0].text, " ");
  if (day.word) description = description.replace(day.word, " ");
  return {
    path,
    open,
    durations,
    day,
    description: description.replace(/\s+/g, " ").trim(),
  };
}

function renderPreview() {
  const input = $("qa-input");
  const preview = $("qa-preview");
  if (!input.value.trim()) {
    preview.replaceChildren(
      el("span", "subtle", "Your entry will be previewed here."),
    );
    return { ok: false };
  }
  const parsed = parseLine(input.value);
  const parts = [];
  const warn = (text) => el("span", "qa-warn", text);
  let ok = false;
  if (parsed.open) parts.push(warn("Close the product tag with ]"));
  else if (parsed.durations.length > 1) {
    parts.push(warn(`${parsed.durations.length} durations found, pick one `));
    const chips = el("span", "qa-chips");
    parsed.durations.forEach((found, index) => {
      const chip = button(
        `${found.text} = ${fmtHours(found.minutes)}`,
        "qa-chip",
      );
      chip.dataset.pick = String(index);
      chips.append(chip);
    });
    parts.push(chips);
  } else if (!parsed.durations.length)
    parts.push(warn("Add a duration like 45m"));
  else if (
    parsed.durations[0].minutes <= 0 ||
    parsed.durations[0].minutes > 1440
  )
    parts.push(warn("A duration must be between 1 minute and 24 hours"));
  else {
    parts.push(el("b", "", `= ${fmtHours(parsed.durations[0].minutes)}`));
    ok = true;
  }
  const where = parsed.path.length
    ? parsed.path
        .map((step) => step.name + (step.node ? "" : " (new)"))
        .join(" › ")
    : "no product";
  const tail = ` · ${where} · ${fmtDay(parsed.day.date)}${parsed.day.relative ? ` (${parsed.day.relative})` : ""} · `;
  const line = el("span");
  line.append(tail);
  parts.push(line);
  parts.push(
    parsed.description
      ? document.createTextNode(parsed.description)
      : el("span", "subtle", "no description"),
  );
  preview.replaceChildren(...parts);
  return { ok, parsed };
}

// Where the caret is: inside [..] (product or deeper page), or right after digits.
function caretContext() {
  const input = $("qa-input");
  const caret = input.selectionStart ?? input.value.length;
  const before = input.value.slice(0, caret);
  const start = before.lastIndexOf("[");
  if (start > -1 && before.indexOf("]", start) < 0) {
    const parts = before
      .slice(start + 1)
      .split(/\s*[›/]\s*/)
      .map((part) => part.trim());
    const query = parts.pop();
    return {
      kind: parts.length ? "page" : "product",
      start,
      caret,
      parts,
      query,
    };
  }
  const digits = before.match(/(?<![\w.,])(\d+)$/);
  return digits ? { kind: "duration", caret, digits: digits[1] } : null;
}

function buildOptions() {
  const ctx = caretContext();
  qa.ctx = ctx;
  qa.opts = [];
  if (!ctx) return;
  if (ctx.kind === "product") {
    const needle = low(ctx.query);
    products()
      .sort(byRecent)
      .forEach((node) => {
        const byName = low(node.name).includes(needle);
        const alias = (node.aliases || []).find((a) => low(a).includes(needle));
        if (byName || alias)
          qa.opts.push({
            label: node.name,
            note: ago(node),
            sub: !byName && alias ? `also called ${alias}` : "",
            names: [node.name],
            node,
          });
      });
    if (ctx.query && !products().some((node) => hasName(node, ctx.query)))
      qa.opts.push({
        label: `Create product “${ctx.query}”`,
        names: [ctx.query],
        create: true,
      });
  } else if (ctx.kind === "page") {
    const chain = resolveChain(ctx.parts);
    const parent = chain.at(-1);
    const names = chain.map((step) => step.name);
    ctx.parentName = parent.name;
    ctx.known = Boolean(parent.node);
    const needle = low(ctx.query);
    if (parent.node)
      children(parent.node)
        .filter(
          (node) =>
            low(node.name).includes(needle) ||
            (node.aliases || []).some((a) => low(a).includes(needle)),
        )
        .sort(byRecent)
        .forEach((node) =>
          qa.opts.push({
            label: node.name,
            note: ago(node),
            names: [...names, node.name],
            node,
          }),
        );
    const exact =
      parent.node && children(parent.node).some((n) => hasName(n, ctx.query));
    if (!exact)
      qa.opts.push({
        label: ctx.query
          ? `Create “${ctx.query}” under ${parent.name}`
          : `Create a new feature under ${parent.name}`,
        note: ctx.query ? "" : "type a name",
        names: ctx.query ? [...names, ctx.query] : null,
        create: true,
      });
  } else {
    qa.opts = [
      { label: `${ctx.digits}m`, note: "minutes", text: `${ctx.digits}m ` },
      {
        label: `${ctx.digits} min`,
        note: "minutes",
        text: `${ctx.digits} min `,
      },
    ];
  }
  qa.active = ctx.kind === "duration" ? -1 : qa.opts.length ? 0 : -1;
}

function paintOptions() {
  const input = $("qa-input");
  const list = $("qa-options");
  const open =
    !qa.dismissed && qa.opts.length > 0 && document.activeElement === input;
  input.setAttribute("aria-expanded", String(open));
  list.hidden = !open;
  if (!open) {
    input.removeAttribute("aria-activedescendant");
    return;
  }
  input.setAttribute(
    "aria-activedescendant",
    qa.active >= 0 ? `qa-o${qa.active}` : "",
  );
  const { ctx } = qa;
  const head = el(
    "li",
    "qa-head",
    ctx.kind === "product"
      ? "Products, recent first"
      : ctx.kind === "page"
        ? `Inside ${ctx.parentName}`
        : "Duration",
  );
  head.setAttribute("role", "presentation");
  const items = qa.opts.map((opt, index) => {
    const item = el("li");
    item.id = `qa-o${index}`;
    item.setAttribute("role", "option");
    item.setAttribute("aria-selected", String(index === qa.active));
    item.dataset.i = String(index);
    item.append(
      el("span", opt.create ? "qa-create" : "", opt.label),
      el(
        "span",
        `qa-note${opt.sub ? " faint" : ""}`,
        opt.sub || opt.note || "",
      ),
    );
    return item;
  });
  list.replaceChildren(head, ...items);
  $(`qa-o${qa.active}`)?.scrollIntoView?.({ block: "nearest" });
}

function updateQuickAdd() {
  buildOptions();
  paintOptions();
  return renderPreview();
}

function acceptOption(index) {
  const opt = qa.opts[index];
  const input = $("qa-input");
  const { ctx } = qa;
  if (!opt || !ctx || (!opt.text && !opt.names)) return;
  const value = input.value;
  let before;
  let insert;
  let after = value.slice(ctx.caret);
  if (ctx.kind === "duration") {
    before = value.slice(0, ctx.caret - ctx.digits.length);
    insert = opt.text;
  } else {
    before = value.slice(0, ctx.start + 1);
    const deeper = opt.node ? children(opt.node).length > 0 : false;
    const isProduct = ctx.kind === "product";
    insert = opt.names.join(" › ");
    if (isProduct || deeper) insert += " › ";
    else {
      insert += "] ";
      after = after.replace(/^\]\s?/, "");
    }
  }
  input.value = before + insert + after;
  const caret = (before + insert).length;
  input.setSelectionRange(caret, caret);
  qa.dismissed = false;
  updateQuickAdd();
  input.focus();
}

function setLive(text, isError = false) {
  $("qa-live").textContent = isError ? "" : text;
  const error = $("qa-error");
  error.textContent = isError ? text : "";
  error.hidden = !isError;
}

function renderAdded() {
  const target = $("qa-added");
  if (!qa.added.length) {
    target.replaceChildren(
      el("p", "qa-empty", "Nothing added yet. Entries you add show up here."),
    );
    return;
  }
  target.replaceChildren(
    ...qa.added.map((entry) => {
      const item = el("div", "qa-added-row");
      const what = el("span", "what", entry.description || "(no description)");
      const sub = el("span", "sub");
      sub.append(
        `${entry.path.length ? entry.path.join(" › ") : "No product"} · ${entry.dayLabel} · `,
        el("span", "tr-source", "added by you"),
      );
      what.append(sub);
      const undo = button("Undo", "quiet");
      undo.dataset.undo = entry.id;
      undo.setAttribute(
        "aria-label",
        `Undo ${fmtHours(entry.minutes)} ${entry.description || "entry"}`,
      );
      item.append(el("span", "h", fmtHours(entry.minutes)), what, undo);
      return item;
    }),
  );
}

async function removeManual(eventId) {
  try {
    await api(`/api/v2/manual-entries/${encodeURIComponent(eventId)}`, {
      method: "DELETE",
    });
  } catch (error) {
    if (error.status !== 404) throw error;
  }
  qa.added = qa.added.filter((entry) => entry.id !== eventId);
  renderAdded();
}

function inLoadedPeriod(date) {
  if (!state.loadedQuery) return false;
  const query = new URLSearchParams(state.loadedQuery);
  return date >= query.get("from") && date <= query.get("to");
}

async function addEntry() {
  if (qa.busy || !state.csrf) return;
  const input = $("qa-input");
  const result = updateQuickAdd();
  if (!result.ok) {
    const parsed = result.parsed;
    setLive(
      parsed?.open
        ? "Close the product tag with ] first."
        : parsed?.durations.length > 1
          ? "Pick one duration first."
          : "Add a duration like 45m first.",
      true,
    );
    return;
  }
  qa.busy = true;
  $("qa-add").disabled = true;
  try {
    const saved = await api("/api/v2/manual-entries", {
      method: "POST",
      body: JSON.stringify({ line: input.value }),
    });
    const entry = saved.entry;
    qa.added.unshift({
      id: saved.event_id,
      minutes: entry.minutes,
      path: entry.path,
      description: entry.description,
      dayLabel: fmtDay(new Date(`${entry.date}T12:00:00`)),
    });
    input.value = "";
    qa.dismissed = false;
    updateQuickAdd();
    renderAdded();
    setLive("Added to the report.");
    void loadSpaceNames();
    if (inLoadedPeriod(entry.date)) await load();
    else
      $("tr-status").textContent =
        `Added to ${entry.date}, which is outside the period shown.`;
  } catch (error) {
    if (error.status === 401) return signedOut();
    setLive(
      error.status === 0
        ? "Log Inbox could not be reached. Your line is still here; try again."
        : `Not added: ${error.message}`,
      true,
    );
  } finally {
    qa.busy = false;
    $("qa-add").disabled = !state.csrf;
  }
}

async function loadSpaceNames() {
  try {
    qa.nodes = (await api("/api/v2/space")).nodes || [];
  } catch {
    // Suggestions are a convenience; typing a full line still works.
    qa.nodes = [];
  }
}

function initQuickAdd() {
  const input = $("qa-input");
  const list = $("qa-options");
  const locked = !state.csrf;
  input.disabled = locked;
  $("qa-add").disabled = locked;
  $("qa-locked").hidden = !locked;
  $("qa-card").hidden = false;
  renderAdded();
  renderPreview();
  void loadSpaceNames();
  const refresh = () => {
    qa.dismissed = false;
    updateQuickAdd();
  };
  input.addEventListener("input", () => {
    setLive("");
    refresh();
  });
  input.addEventListener("focus", refresh);
  input.addEventListener("click", refresh);
  input.addEventListener("blur", () => setTimeout(paintOptions, 0));
  input.addEventListener("keydown", (event) => {
    const open = input.getAttribute("aria-expanded") === "true";
    if (open && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      event.preventDefault();
      const step = event.key === "ArrowDown" ? 1 : -1;
      qa.active = (qa.active + step + qa.opts.length) % qa.opts.length;
      paintOptions();
    } else if (event.key === "Escape" && open) {
      event.preventDefault();
      qa.dismissed = true;
      paintOptions();
    } else if (event.key === "Enter") {
      event.preventDefault();
      const picked = qa.opts[qa.active];
      if (open && picked && (picked.names || picked.text))
        acceptOption(qa.active);
      else void addEntry();
    } else if (event.key === "Tab" && open && !event.shiftKey) {
      const index = qa.active >= 0 ? qa.active : 0;
      const picked = qa.opts[index];
      if (picked && (picked.names || picked.text)) {
        event.preventDefault();
        acceptOption(index);
      }
    } else if (event.key === "ArrowDown" && !open) refresh();
    else if (["]", "[", "›", "/"].includes(event.key)) setTimeout(refresh, 0);
  });
  input.addEventListener("keyup", (event) => {
    if (event.key === "ArrowLeft" || event.key === "ArrowRight") refresh();
  });
  list.addEventListener("mousedown", (event) => event.preventDefault());
  list.addEventListener("click", (event) => {
    const item = event.target.closest("[role=option]");
    if (item) acceptOption(Number(item.dataset.i));
  });
  $("qa-add").addEventListener("click", () => void addEntry());
  $("qa-preview").addEventListener("click", (event) => {
    const chip = event.target.closest("[data-pick]");
    if (!chip) return;
    const found = parseDurations(input.value);
    const keep = found[Number(chip.dataset.pick)];
    let text = input.value;
    found
      .map((item, index) => [item, index])
      .filter(([, index]) => index !== Number(chip.dataset.pick))
      .sort((a, b) => b[0].index - a[0].index)
      .forEach(([item]) => {
        text =
          text.slice(0, item.index) + text.slice(item.index + item.text.length);
      });
    input.value = text.replace(/\s+/g, " ").trim();
    updateQuickAdd();
    setLive(`Kept ${keep.text}.`);
  });
  $("qa-added").addEventListener("click", async (event) => {
    const undo = event.target.closest("[data-undo]");
    if (!undo) return;
    undo.disabled = true;
    try {
      await removeManual(undo.dataset.undo);
      setLive("Entry removed.");
      await load();
      input.focus();
    } catch (error) {
      undo.disabled = false;
      setLive(`Not removed: ${error.message}`, true);
    }
  });
}

// ---- Weeks, URL and the Show filter ----

const slug = (text) =>
  String(text)
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "");

// ISO 8601 week of a local date: { year, week }.
function isoWeek(date) {
  const thursday = addDays(mondayOf(date), 3);
  const jan1 = new Date(thursday.getFullYear(), 0, 1);
  const week = 1 + Math.floor((thursday - jan1) / (7 * 86400000));
  return { year: thursday.getFullYear(), week };
}
const weekKey = (date) => {
  const { year, week } = isoWeek(date);
  return `${year}-W${String(week).padStart(2, "0")}`;
};
function mondayOfWeekKey(key) {
  const match = /^(\d{4})-W(\d{2})$/.exec(key || "");
  if (!match) return null;
  const jan4 = new Date(Number(match[1]), 0, 4, 12);
  return addDays(mondayOf(jan4), (Number(match[2]) - 1) * 7);
}

function syncControlsToWeek() {
  $("tr-from").value = iso(state.weekStart);
  $("tr-to").value = iso(addDays(state.weekStart, 6));
}

function urlFor() {
  const params = new URLSearchParams();
  if (state.custom) {
    params.set("from", $("tr-from").value);
    params.set("to", $("tr-to").value);
  } else params.set("week", weekKey(state.weekStart));
  params.set("view", state.mode);
  if (state.space !== "all") params.set("space", state.space);
  return `/time-report?${params}`;
}

// Places (week, period) push; toggles (view, Show) replace.
function writeUrl(push) {
  const url = urlFor();
  if (url === `${location.pathname}${location.search}`) return;
  history[push ? "pushState" : "replaceState"]({ timeReport: true }, "", url);
}

function readUrl() {
  const params = new URLSearchParams(location.search);
  const monday = mondayOfWeekKey(params.get("week"));
  const from = params.get("from");
  const to = params.get("to");
  const dateOk = (value) => /^\d{4}-\d{2}-\d{2}$/.test(value || "");
  state.mode = params.get("view") === "week" ? "week" : "days";
  state.space = slug(params.get("space") || "") || "all";
  state.custom = false;
  if (dateOk(from) && dateOk(to) && from <= to && state.mode === "days") {
    state.custom = true;
    state.weekStart = mondayOf(parseDate(from));
    $("tr-from").value = from;
    $("tr-to").value = to;
    setPreset(null);
  } else {
    state.weekStart = monday || mondayOf(new Date());
    syncControlsToWeek();
    setPreset(null);
  }
}

const matchesSpace = (row) =>
  state.space === "all" ||
  spaceOf(row).some((name) => slug(name) === state.space);

function filterReport(report) {
  if (state.space === "all") return report;
  return {
    ...report,
    days: report.days.map((day) => ({
      ...day,
      rows: day.rows.filter(matchesSpace),
    })),
  };
}

function paintRail() {
  const weeks = $("tr-weeks");
  const thisMonday = mondayOf(new Date());
  const items = [];
  for (let index = 0; index < 6; index++) {
    const monday = addDays(thisMonday, -7 * index);
    const key = weekKey(monday);
    const link = el("a", "it");
    link.href = `/time-report?week=${key}&view=${state.mode}`;
    link.dataset.week = key;
    link.setAttribute("role", "listitem");
    if (!state.custom && key === weekKey(state.weekStart))
      link.classList.add("sel");
    link.append(`Week ${isoWeek(monday).week}`);
    const hours = state.weekHours?.get(key);
    link.append(el("span", "n", hours == null ? "" : `${fn(hours)}h`));
    items.push(link);
  }
  weeks.replaceChildren(...items);
  const show = $("tr-show");
  const options = [
    ["all", "All"],
    ...state.products.map((name) => [slug(name), name]),
  ];
  show.replaceChildren(
    ...options.map(([key, name]) => {
      const item = el("button", `it${key === state.space ? " sel" : ""}`);
      item.type = "button";
      item.setAttribute("role", "radio");
      item.setAttribute("aria-checked", String(key === state.space));
      item.dataset.space = key;
      item.append(el("span", "radio"), name);
      return item;
    }),
  );
}

// Hours per rail week: two bounded requests cover the last six weeks.
async function loadWeekHours() {
  if (state.weekHoursLoaded || !state.csrf) return;
  state.weekHoursLoaded = true;
  state.weekHours = new Map();
  const thisMonday = mondayOf(new Date());
  for (const group of [0, 1]) {
    const newest = addDays(thisMonday, -21 * group);
    const oldest = addDays(newest, -14);
    const query = new URLSearchParams({
      from: iso(oldest),
      to: iso(addDays(newest, 6)),
      weekdays_only: "false",
      exclude_projects: "",
    });
    try {
      const report = await api(`/api/v2/time-report?${query}`);
      for (const day of report.days) {
        const key = weekKey(parseDate(day.date));
        state.weekHours.set(
          key,
          (state.weekHours.get(key) || 0) + hoursOf(sumRows(workRows(day))),
        );
      }
      for (let index = 0; index < 3; index++)
        state.weekHours.set(
          weekKey(addDays(oldest, 7 * index)),
          state.weekHours.get(weekKey(addDays(oldest, 7 * index))) || 0,
        );
    } catch {
      // the rail simply leaves the hours out
    }
    paintRail();
  }
}

async function loadProducts() {
  try {
    const nodes = (await api("/api/v2/space")).nodes || [];
    state.products = nodes
      .filter((node) => node.kind === "product")
      .map((node) => node.name)
      .sort((a, b) => a.localeCompare(b));
  } catch {
    state.products = [];
  }
  paintRail();
}

// Moving to another week is a new place: push it, then load.
async function goToWeek(monday, push = true) {
  state.weekStart = monday;
  state.custom = false;
  syncControlsToWeek();
  setPreset(null);
  state.opened = null;
  if (push) writeUrl(true);
  await load();
  paintRail();
}

async function applyUrl() {
  readUrl();
  state.opened = null;
  state.collapsed = new Set();
  await load();
  paintRail();
}

function bindEvents() {
  for (const item of document.querySelectorAll("[data-preset]"))
    item.addEventListener("click", () => {
      const [start, end] = preset(item.dataset.preset);
      $("tr-from").value = iso(start);
      $("tr-to").value = iso(end);
      setPreset(item.dataset.preset);
      state.custom = true;
      writeUrl(true);
      void load();
    });
  for (const id of ["tr-from", "tr-to"])
    $(id).addEventListener("input", () => {
      setPreset(null);
      markStale();
    });
  $("tr-weekdays").addEventListener("change", markStale);
  $("tr-exclude").addEventListener("input", markStale);
  $("tr-controls").addEventListener("submit", (event) => {
    state.custom = true;
    writeUrl(true);
    void load(event);
  });
  $("tr-copy").addEventListener("click", copyTable);
  $("tr-csv").addEventListener("click", downloadCsv);
  $("tr-export-open").addEventListener("click", () => {
    const menu = $("tr-export-menu");
    menu.hidden = !menu.hidden;
    $("tr-export-open").setAttribute("aria-expanded", String(!menu.hidden));
  });
  document.addEventListener("click", (event) => {
    if (!event.target.closest("#tr-export")) {
      $("tr-export-menu").hidden = true;
      $("tr-export-open").setAttribute("aria-expanded", "false");
    }
  });
  $("tr-mode-days").addEventListener("click", () => void setMode("days"));
  $("tr-mode-week").addEventListener("click", () => void setMode("week"));
  const step = (count) => void goToWeek(addDays(state.weekStart, 7 * count));
  $("tr-week-prev").addEventListener("click", () => step(-1));
  $("tr-week-next").addEventListener("click", () => step(1));
  $("tr-this-week").addEventListener(
    "click",
    () => void goToWeek(mondayOf(new Date())),
  );
  registerKeys({
    step,
    search: () => $("tr-show").querySelector("[aria-checked=true]")?.focus(),
  });
  addEventListener("popstate", () => void applyUrl());
  $("tr-weeks").addEventListener("click", (event) => {
    const link = event.target.closest("[data-week]");
    if (!link || event.ctrlKey || event.metaKey || event.shiftKey) return;
    event.preventDefault();
    void goToWeek(mondayOfWeekKey(link.dataset.week));
  });
  $("tr-show").addEventListener("click", (event) => {
    const option = event.target.closest("[data-space]");
    if (!option) return;
    state.space = option.dataset.space;
    writeUrl(false);
    if (state.fullReport) {
      state.report = filterReport(state.fullReport);
      render();
    }
    paintRail();
  });
  $("tr-body").addEventListener("click", (event) => {
    const day = event.target.closest("[data-day]");
    if (day) {
      const date = day.dataset.day;
      if (state.opened.has(date)) state.opened.delete(date);
      else state.opened.add(date);
      renderDays();
      document.querySelector(`[data-day="${date}"]`)?.focus();
      return;
    }
    const node = event.target.closest("[data-node]");
    if (node) {
      const id = node.dataset.node;
      if (state.collapsed.has(id)) state.collapsed.delete(id);
      else state.collapsed.add(id);
      if (state.mode === "week") renderWeek();
      else renderDays();
      document.querySelector(`[data-node="${CSS.escape(id)}"]`)?.focus();
      return;
    }
    const go = event.target.closest("[data-go]");
    if (go) void goToDay(go.dataset.go);
  });
}

let bound = false;

async function boot() {
  hideNotice("offline");
  hideNotice("signedout");
  readUrl();
  if (!bound) {
    bound = true;
    bindEvents();
  }
  paintRail();
  try {
    const session = await api("/api/v2/auth/session");
    state.csrf = session.csrf_token || null;
  } catch (error) {
    if (error.status === 401) return signedOut();
    showNotice("offline", { onRetry: () => void boot() });
    $("tr-custom").hidden = true;
    return;
  }
  $("tr-custom").hidden = state.mode !== "days";
  initQuickAdd();
  void loadProducts();
  await load();
  paintRail();
}

void boot();
