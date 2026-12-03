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
  if (row.event_ids.length) {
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
  await load();
}

void boot();
