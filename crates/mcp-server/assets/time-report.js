// Time report: rows of day × project with estimated hours the owner can adjust.
// Overrides are saved per row; the evidence itself is never changed.

const $ = (id) => document.getElementById(id);
const state = { csrf: null, report: null, showSignals: false };
// Rows with only session start/stop pings carry no work; hide them unless asked.
const sessionOnly = (row) =>
  row.flags.includes("lifecycle_only") && row.override_minutes == null;
const visibleRows = (day) =>
  state.showSignals ? day.rows : day.rows.filter((row) => !sessionOnly(row));

function el(tag, className = "", text = "") {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  return node;
}

async function api(path, options = {}) {
  const headers = { "Content-Type": "application/json" };
  if (options.method && options.method !== "GET" && state.csrf)
    headers["X-CSRF-Token"] = state.csrf;
  const response = await fetch(path, { ...options, headers });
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
    end.setDate(monday.getDate() - 3);
    return [start, end];
  }
  if (name === "last-month")
    return [
      new Date(today.getFullYear(), today.getMonth() - 1, 1),
      new Date(today.getFullYear(), today.getMonth(), 0),
    ];
  return [new Date(today.getFullYear(), today.getMonth(), 1), today];
}

function query(format) {
  const params = new URLSearchParams({
    from: $("tr-from").value,
    to: $("tr-to").value,
    weekdays_only: String($("tr-weekdays").checked),
    exclude_projects: $("tr-exclude").value,
  });
  if (format) params.set("format", format);
  return `/api/v2/time-report?${params}`;
}

const rowMinutes = (row) => row.override_minutes ?? row.observed_minutes;
const rowText = (row) => row.override_description ?? row.description;
const hours = (minutes) =>
  minutes == null ? "" : (Math.round(minutes / 15) / 4).toFixed(2);

function renderTotals() {
  const totals = new Map();
  for (const day of state.report.days)
    for (const row of day.rows) {
      const total = totals.get(row.project) || { minutes: 0, days: new Set() };
      total.minutes += rowMinutes(row) || 0;
      total.days.add(row.date);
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
}

async function saveRow(row, minutes, description, status) {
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
    status.textContent = "Saved";
    renderTotals();
  } catch (error) {
    status.textContent = `Not saved: ${error.message}`;
  }
}

function renderRow(row) {
  const item = el("li", "tr-row");
  const head = el("div", "tr-row-head");
  const title = el("strong", "", row.project);
  head.append(title);
  if (row.work_item) head.append(el("span", "tr-tag", `#${row.work_item}`));
  const source =
    row.override_minutes != null
      ? "your hours"
      : row.observed_minutes == null
        ? "no work reported, only session signals"
        : row.flags.includes("no_span")
          ? "estimate: single update, no span"
          : "estimate";
  head.append(el("span", "subtle", source));
  const evidence = el(
    "a",
    "tr-evidence",
    `Show activity (${row.event_ids.length})`,
  );
  evidence.href = `/?date=${row.date}`;
  head.append(evidence);

  const fields = el("div", "tr-row-fields");
  const hoursLabel = el("label", "tr-hours", "Hours");
  const hoursInput = el("input");
  hoursInput.type = "number";
  hoursInput.min = "0";
  hoursInput.max = "24";
  hoursInput.step = "0.25";
  hoursInput.value = hours(rowMinutes(row));
  hoursInput.disabled = !state.csrf;
  hoursLabel.append(hoursInput);
  const textLabel = el("label", "tr-text", "Description");
  const text = el("textarea");
  text.rows = 2;
  text.value = rowText(row);
  text.disabled = !state.csrf;
  textLabel.append(text);
  const status = el("span", "subtle tr-saved");
  status.setAttribute("aria-live", "polite");
  const reset = el("button", "", "Use estimate");
  reset.type = "button";
  reset.hidden =
    row.override_minutes == null && row.override_description == null;
  reset.disabled = !state.csrf;
  fields.append(hoursLabel, textLabel);

  const commit = () => {
    const value = hoursInput.value.trim();
    const minutes = value === "" ? null : Math.round(Number(value) * 60);
    if (
      minutes != null &&
      (!Number.isFinite(minutes) || minutes < 0 || minutes > 1440)
    ) {
      status.textContent = "Hours must be between 0 and 24.";
      return;
    }
    const changedMinutes =
      minutes !== rowMinutes(row) ? minutes : row.override_minutes;
    const changedText =
      text.value.trim() !== rowText(row).trim()
        ? text.value
        : row.override_description;
    if (
      changedMinutes === row.override_minutes &&
      changedText === row.override_description
    )
      return;
    reset.hidden = changedMinutes == null && changedText == null;
    void saveRow(row, changedMinutes ?? null, changedText ?? null, status);
  };
  hoursInput.addEventListener("change", commit);
  text.addEventListener("change", commit);
  reset.addEventListener("click", async () => {
    await saveRow(row, null, null, status);
    hoursInput.value = hours(row.observed_minutes);
    text.value = row.description;
    reset.hidden = true;
  });
  const foot = el("div", "tr-row-foot");
  foot.append(reset, status);
  item.append(head, fields, foot);
  return item;
}

function render() {
  const report = state.report;
  $("tr-summary").hidden = false;
  $("tr-locked").hidden = Boolean(state.csrf);
  $("tr-csv").href = query("csv");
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
  const shownDays = report.days.filter((day) => visibleRows(day).length);
  const days = shownDays.map((day) => {
    const section = el("section", "card tr-day");
    const head = el("div", "tr-day-head");
    const label = new Date(`${day.date}T12:00:00`).toLocaleDateString(
      undefined,
      {
        weekday: "long",
        month: "short",
        day: "numeric",
      },
    );
    head.append(el("h2", "", label));
    head.append(
      el(
        "span",
        "subtle",
        `active about ${hours(day.observed_minutes)} h across all projects`,
      ),
    );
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
  $("tr-status").textContent = shownDays.length
    ? `${shownDays.length} days with activity. Hours count active time with gaps over ${report.idle_gap_minutes} minutes left out; parallel sessions count once.`
    : "No activity in this period.";
}

async function load(event) {
  event?.preventDefault();
  $("tr-status").textContent = "Loading…";
  try {
    state.report = await api(query());
    render();
  } catch (error) {
    if (error.status === 401) $("tr-signin").hidden = false;
    $("tr-status").textContent = `The report could not load: ${error.message}`;
  }
}

async function copyTable() {
  const lines = [
    ["Date", "Project", "Work item", "Hours", "Description"].join("\t"),
  ];
  for (const day of state.report.days)
    for (const row of visibleRows(day))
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
    $("tr-copy").textContent = "Copied";
    setTimeout(() => ($("tr-copy").textContent = "Copy as table"), 2000);
  } catch {
    $("tr-status").textContent =
      "Clipboard access is unavailable; use Download CSV instead.";
  }
}

async function boot() {
  const [from, to] = preset("this-month");
  $("tr-from").value = iso(from);
  $("tr-to").value = iso(to);
  for (const button of document.querySelectorAll("[data-preset]"))
    button.addEventListener("click", () => {
      const [start, end] = preset(button.dataset.preset);
      $("tr-from").value = iso(start);
      $("tr-to").value = iso(end);
      void load();
    });
  $("tr-controls").addEventListener("submit", load);
  $("tr-copy").addEventListener("click", copyTable);
  $("tr-daily").addEventListener("click", () => window.location.assign("/"));
  $("tr-signals").addEventListener("click", () => {
    state.showSignals = !state.showSignals;
    render();
  });
  try {
    const session = await api("/api/v2/auth/session");
    state.csrf = session.csrf_token || null;
  } catch {
    $("tr-signin").hidden = false;
    $("tr-controls").hidden = true;
    return;
  }
  await load();
}

void boot();
