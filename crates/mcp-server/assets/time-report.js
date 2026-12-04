// Time report: rows of day × project with estimated hours the owner can adjust.
// Overrides are saved per row; the evidence itself is never changed.

const $ = (id) => document.getElementById(id);
const state = {
  csrf: null,
  report: null,
  loadedQuery: null,
  dirty: false,
  showSignals: false,
  aiWritten: new Set(),
};
const MAX_DAYS = 31;

// Rows with only session start/stop pings carry no work; hide them unless asked.
const sessionOnly = (row) =>
  row.flags.includes("lifecycle_only") && row.override_minutes == null;
const visibleRows = (day) =>
  state.showSignals ? day.rows : day.rows.filter((row) => !sessionOnly(row));
const reportRows = (day) => day.rows.filter((row) => !sessionOnly(row));
const rowId = (row) => `${row.date}\u001f${row.key}`;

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
const hours = (minutes) =>
  minutes == null ? "" : (Math.round(minutes / 15) / 4).toFixed(2);
const dayLabel = (date) =>
  new Date(`${date}T12:00:00`).toLocaleDateString(undefined, {
    weekday: "short",
    day: "numeric",
    month: "short",
  });

function rowSource(row) {
  if (row.manual) return ["owner", "added by you"];
  if (row.flags.includes("orphaned")) return ["owner", "your entry"];
  if (state.aiWritten.has(rowId(row)) && row.override_minutes == null)
    return ["ai", "AI-written text"];
  if (row.override_minutes != null || row.override_description != null)
    return ["owner", "edited by you"];
  if (row.flags.includes("lifecycle_only"))
    return ["signals", "session signals only"];
  if (row.flags.includes("no_span"))
    return ["estimate", "estimate · single update"];
  return ["estimate", "estimate"];
}

function markStale() {
  if (!state.report) return;
  state.dirty = controlsQuery() !== state.loadedQuery;
  $("tr-stale").hidden = !state.dirty;
  $("tr-copy").disabled = state.dirty;
  $("tr-csv").disabled = state.dirty;
}

function setPreset(name) {
  for (const item of document.querySelectorAll("[data-preset]"))
    item.setAttribute("aria-pressed", String(item.dataset.preset === name));
}

function renderTotals() {
  const totals = new Map();
  let rowCount = 0;
  for (const day of state.report.days)
    for (const row of reportRows(day)) {
      rowCount += 1;
      const minutes = rowMinutes(row) || 0;
      const total = totals.get(row.project) || { minutes: 0, days: new Set() };
      total.minutes += minutes;
      if (minutes > 0) total.days.add(row.date);
      totals.set(row.project, total);
    }
  let all = 0;
  const rows = [...totals]
    .sort((a, b) => b[1].minutes - a[1].minutes)
    .map(([project, total]) => {
      all += total.minutes;
      const tr = el("tr");
      tr.append(
        el("td", "", project),
        el("td", "num", hours(total.minutes)),
        el("td", "num", String(total.days.size)),
      );
      return tr;
    });
  const sum = el("tr", "tr-sum");
  sum.append(el("th", "", "Total"), el("td", "num", hours(all)), el("td"));
  $("tr-totals").replaceChildren(...rows, sum);
  $("tr-copy").textContent = `Copy ${rowCount} row${rowCount === 1 ? "" : "s"}`;
}

function flash(status, text, isError = false) {
  status.classList.toggle("is-error", isError);
  status.replaceChildren(text);
  if (!isError)
    setTimeout(() => {
      if (status.textContent === text) status.textContent = "";
    }, 3000);
}

async function saveRow(row, minutes, description, status) {
  status.classList.remove("is-error");
  status.textContent = "Saving…";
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
    status.classList.add("is-error");
    const retry = button("Retry", "link-button");
    retry.addEventListener("click", () =>
      saveRow(row, minutes, description, status).then(
        (ok) => ok && refreshRow(row, "Saved"),
      ),
    );
    status.replaceChildren(`Not saved: ${error.message}. `, retry);
    return false;
  }
}

// Replace one row in place so other rows keep their unsaved typing and focus.
function refreshRow(row, message, focusSelector) {
  const old = document.querySelector(`[data-row="${CSS.escape(rowId(row))}"]`);
  if (!old) return;
  const fresh = renderRow(row);
  old.replaceWith(fresh);
  renderTotals();
  renderDayTotal(row.date);
  if (message) flash(fresh.querySelector(".tr-saved"), message);
  if (focusSelector) fresh.querySelector(focusSelector)?.focus();
}

async function rewrite(date, keys, trigger, status, force = false) {
  const label = trigger.textContent;
  trigger.disabled = true;
  trigger.textContent = "Rewriting…";
  status.classList.remove("is-error");
  status.textContent = "";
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
    for (const row of changed) refreshRow(row);
    trigger.disabled = false;
    trigger.textContent = label;
    const kept = result.skipped_keys?.length || 0;
    const undo = button("Undo", "link-button");
    undo.addEventListener("click", async () => {
      for (const row of changed) {
        const previous = before.get(row.key) ?? null;
        if (await saveRow(row, row.override_minutes, previous, status)) {
          state.aiWritten.delete(rowId(row));
          refreshRow(row);
        }
      }
      flash(status, "Rewrite undone.");
    });
    status.replaceChildren(
      `Rewrote ${changed.length} with ${result.model}.${kept ? ` Kept ${kept} you wrote or beyond the limit.` : ""} `,
      undo,
    );
    setTimeout(() => undo.remove(), 30000);
  } catch (error) {
    trigger.disabled = false;
    trigger.textContent = label;
    status.classList.add("is-error");
    status.textContent = `Not rewritten: ${error.message}`;
  }
}

function renderRow(row) {
  const [source, sourceLabel] = rowSource(row);
  const item = el("li", "tr-row");
  item.dataset.row = rowId(row);
  item.dataset.source = source;
  const name = `${row.project}${row.work_item ? ` #${row.work_item}` : ""}, ${dayLabel(row.date)}`;

  const head = el("div", "tr-row-head");
  head.append(el("strong", "", row.project));
  if (row.work_item) head.append(el("span", "tr-tag", `#${row.work_item}`));
  head.append(el("span", "tr-source", sourceLabel));
  if (row.event_ids.length && !row.manual) {
    const evidence = el(
      "a",
      "tr-evidence",
      `Show activity (${row.event_ids.length})`,
    );
    evidence.href = `/?date=${row.date}`;
    evidence.target = "_blank";
    evidence.rel = "noopener";
    evidence.setAttribute(
      "aria-label",
      `Show ${row.event_ids.length} activity updates for ${name} in a new tab`,
    );
    head.append(evidence);
  }

  const fields = el("div", "tr-row-fields");
  const hoursLabel = el("label", "field tr-hours", "Hours");
  const hoursInput = el("input");
  hoursInput.type = "number";
  hoursInput.inputMode = "decimal";
  hoursInput.min = "0";
  hoursInput.max = "24";
  hoursInput.step = "0.25";
  hoursInput.value = hours(rowMinutes(row));
  hoursInput.disabled = !state.csrf;
  hoursInput.setAttribute("aria-label", `Hours for ${name}`);
  hoursLabel.append(hoursInput);
  if (row.override_minutes != null && row.observed_minutes != null)
    hoursLabel.append(
      el("span", "tr-estimate", `est. ${hours(row.observed_minutes)} h`),
    );
  const textLabel = el("label", "field tr-text", "Description");
  const text = el("textarea");
  text.rows = 2;
  text.value = rowText(row);
  text.disabled = !state.csrf;
  text.setAttribute("aria-label", `Description for ${name}`);
  textLabel.append(text);

  const actions = el("div", "tr-row-actions");
  const status = el("span", "subtle tr-saved");
  status.setAttribute("aria-live", "polite");
  const rewriteButton = button("Rewrite with AI", "quiet");
  rewriteButton.disabled =
    !state.csrf ||
    row.manual ||
    !row.event_ids.length ||
    row.flags.includes("lifecycle_only");
  rewriteButton.setAttribute(
    "aria-label",
    `Rewrite description for ${name} with AI`,
  );
  rewriteButton.addEventListener("click", () => {
    const own =
      row.override_description != null && !state.aiWritten.has(rowId(row));
    if (
      own &&
      !window.confirm("Replace the description you wrote with an AI rewrite?")
    )
      return;
    void rewrite(row.date, [row.key], rewriteButton, status, own);
  });
  actions.append(rewriteButton);
  if (row.manual) {
    const undo = button("Undo", "link-button");
    undo.disabled = !state.csrf;
    undo.setAttribute("aria-label", `Undo the entry added by you: ${name}`);
    undo.addEventListener("click", async () => {
      try {
        await removeManual(row.event_ids[0]);
        await load();
      } catch (error) {
        flash(status, `Not removed: ${error.message}`, true);
      }
    });
    actions.append(undo);
  }
  if (row.override_minutes != null && row.observed_minutes != null) {
    const resetHours = button("Use estimated hours", "link-button");
    resetHours.disabled = !state.csrf;
    resetHours.addEventListener("click", async () => {
      if (await saveRow(row, null, row.override_description, status))
        refreshRow(row, "Estimate restored.", "input");
    });
    actions.append(resetHours);
  }
  if (row.override_description != null && row.description) {
    const resetText = button("Restore original text", "link-button");
    resetText.disabled = !state.csrf;
    resetText.addEventListener("click", async () => {
      if (await saveRow(row, row.override_minutes, null, status)) {
        state.aiWritten.delete(rowId(row));
        refreshRow(row, "Original text restored.", "textarea");
      }
    });
    actions.append(resetText);
  }
  actions.append(status);
  fields.append(hoursLabel, textLabel, actions);

  const commitHours = async () => {
    const value = hoursInput.value.trim();
    const typed = value === "" ? 0 : Number(value);
    if (!Number.isFinite(typed) || typed < 0 || typed > 24) {
      hoursInput.setAttribute("aria-invalid", "true");
      flash(status, "Hours must be between 0 and 24.", true);
      return;
    }
    hoursInput.removeAttribute("aria-invalid");
    const minutes = Math.round((typed * 60) / 15) * 15;
    if (hours(minutes) === hours(rowMinutes(row))) {
      hoursInput.value = hours(rowMinutes(row));
      return;
    }
    const note =
      value === ""
        ? "Set to 0 h."
        : minutes / 60 !== typed
          ? `Rounded to ${hours(minutes)} h.`
          : "Saved";
    if (await saveRow(row, minutes, row.override_description, status))
      refreshRow(row, note, "input");
  };
  const commitText = async () => {
    const value = text.value.trim();
    if (value === rowText(row).trim()) return;
    if (await saveRow(row, row.override_minutes, value || null, status)) {
      state.aiWritten.delete(rowId(row));
      refreshRow(row, "Saved");
    }
  };
  hoursInput.addEventListener("change", commitHours);
  text.addEventListener("change", commitText);
  item.append(head, fields);
  return item;
}

function renderDayTotal(date) {
  const day = state.report.days.find((item) => item.date === date);
  const node = document.querySelector(`[data-day-total="${date}"]`);
  if (!day || !node) return;
  const reported = reportRows(day).reduce(
    (sum, row) => sum + (rowMinutes(row) || 0),
    0,
  );
  node.textContent = `Reported ${hours(reported)} h · agents active about ${hours(day.observed_minutes)} h`;
}

function render() {
  const report = state.report;
  const shownDays = report.days.filter((day) => visibleRows(day).length);
  $("tr-locked").hidden = Boolean(state.csrf) || !shownDays.length;
  $("tr-summary").hidden = !shownDays.length;
  state.dirty = false;
  $("tr-stale").hidden = true;
  $("tr-copy").disabled = false;
  $("tr-csv").disabled = false;
  renderTotals();
  const hidden = report.days.reduce(
    (count, day) => count + day.rows.filter(sessionOnly).length,
    0,
  );
  const toggle = $("tr-signals");
  toggle.hidden = hidden === 0;
  toggle.textContent = state.showSignals
    ? "Hide session-only rows"
    : `Show ${hidden} session-only row${hidden === 1 ? "" : "s"}`;
  const days = shownDays.map((day) => {
    const section = el("section", "card tr-day");
    const head = el("div", "tr-day-head");
    const titles = el("div", "tr-day-title");
    titles.append(
      el(
        "h3",
        "",
        new Date(`${day.date}T12:00:00`).toLocaleDateString(undefined, {
          weekday: "long",
          month: "short",
          day: "numeric",
        }),
      ),
    );
    const total = el("span", "subtle");
    total.dataset.dayTotal = day.date;
    titles.append(total);
    const dayStatus = el("span", "subtle tr-saved");
    dayStatus.setAttribute("aria-live", "polite");
    const rewriteDay = button("Rewrite day with AI", "quiet");
    rewriteDay.disabled = !state.csrf;
    rewriteDay.setAttribute(
      "aria-label",
      `Rewrite descriptions for ${dayLabel(day.date)} with AI`,
    );
    rewriteDay.addEventListener("click", () =>
      rewrite(day.date, [], rewriteDay, dayStatus),
    );
    const dayActions = el("div", "tr-day-actions");
    dayActions.append(rewriteDay, dayStatus);
    head.append(titles, dayActions);
    const list = el("ul", "tr-rows");
    list.append(...visibleRows(day).map(renderRow));
    section.append(head, list);
    if (day.excluded_events)
      section.append(
        el(
          "p",
          "subtle",
          `${day.excluded_events} updates left out by your filter.`,
        ),
      );
    if (day.truncated)
      section.append(
        el(
          "p",
          "notice",
          "This day has more activity than one report reads; hours may be low.",
        ),
      );
    return section;
  });
  $("tr-days").replaceChildren(...days);
  for (const day of shownDays) renderDayTotal(day.date);
  $("tr-status").textContent = shownDays.length
    ? `${shownDays.length} days with work. Hours leave out gaps over ${report.idle_gap_minutes} minutes and count parallel sessions once.`
    : `No recorded work between ${report.from} and ${report.to}. Try another period or check Leave out projects.`;
}

function validate() {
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
  const query = controlsQuery();
  $("tr-status").textContent = "Loading…";
  try {
    state.report = await api(`/api/v2/time-report?${query}`);
    state.loadedQuery = query;
    render();
  } catch (error) {
    if (error.status === 401) return signedOut();
    $("tr-status").textContent = `The report could not load: ${error.message}`;
  }
}

function signedOut() {
  $("qa-card").hidden = true;
  $("tr-signin").hidden = false;
  $("tr-controls").hidden = true;
  $("tr-summary").hidden = true;
  $("tr-locked").hidden = true;
  $("tr-days").replaceChildren();
  $("tr-status").textContent = "";
}

async function copyTable() {
  const lines = [
    ["Date", "Project", "Work item", "Hours", "Description"].join("\t"),
  ];
  for (const day of state.report.days)
    for (const row of reportRows(day))
      lines.push(
        [
          row.date,
          row.project,
          row.work_item || "",
          hours(rowMinutes(row)),
          rowText(row).replace(/\s+/g, " "),
        ].join("\t"),
      );
  try {
    await navigator.clipboard.writeText(lines.join("\n"));
    $("tr-status").textContent =
      `Copied ${lines.length - 1} rows. Paste them into your sheet.`;
  } catch {
    $("tr-status").textContent =
      "Clipboard access is unavailable; use Download CSV instead.";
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

async function boot() {
  const [from, to] = preset("this-month");
  $("tr-from").value = iso(from);
  $("tr-to").value = iso(to);
  setPreset("this-month");
  for (const item of document.querySelectorAll("[data-preset]"))
    item.addEventListener("click", () => {
      const [start, end] = preset(item.dataset.preset);
      $("tr-from").value = iso(start);
      $("tr-to").value = iso(end);
      setPreset(item.dataset.preset);
      void load();
    });
  for (const id of ["tr-from", "tr-to"])
    $(id).addEventListener("input", () => {
      setPreset(null);
      markStale();
    });
  $("tr-weekdays").addEventListener("change", markStale);
  $("tr-exclude").addEventListener("input", markStale);
  $("tr-controls").addEventListener("submit", load);
  $("tr-copy").addEventListener("click", copyTable);
  $("tr-csv").addEventListener("click", downloadCsv);
  $("tr-retry").addEventListener("click", () => {
    $("tr-offline").hidden = true;
    void boot();
  });
  $("tr-signals").addEventListener("click", () => {
    state.showSignals = !state.showSignals;
    render();
  });
  try {
    const session = await api("/api/v2/auth/session");
    state.csrf = session.csrf_token || null;
  } catch (error) {
    if (error.status === 401) return signedOut();
    $("tr-offline").hidden = false;
    $("tr-controls").hidden = true;
    return;
  }
  $("tr-controls").hidden = false;
  initQuickAdd();
  await load();
}

void boot();
