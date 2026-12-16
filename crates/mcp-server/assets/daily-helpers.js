// Small, stateless DOM and display helpers shared by the views.
export const $ = (id) => document.getElementById(id);
// Let the browser own new-tab, new-window and non-primary link clicks.
export function isPlainLinkClick(event) {
  return (
    !event.button &&
    !event.ctrlKey &&
    !event.metaKey &&
    !event.shiftKey &&
    !event.altKey
  );
}
export function localDate(date = new Date()) {
  const year = date.getFullYear();
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}

export function validDate(value) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(value || "")) return false;
  const parsed = new Date(`${value}T00:00:00Z`);
  return (
    !Number.isNaN(parsed.valueOf()) &&
    parsed.toISOString().slice(0, 10) === value
  );
}

export function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

export function action(
  label,
  handler,
  { primary = false, disabled = false } = {},
) {
  const button = el("button", primary ? "primary" : "", label);
  button.type = "button";
  button.disabled = disabled;
  button.addEventListener("click", handler);
  return button;
}

export function identityLabel(field) {
  return (
    {
      product: "Product",
      project: "Project",
      repo: "Repository",
      app: "Application",
      service: "Service",
      module: "Module",
      work_item: "Work item",
      pull_request: "Pull request",
    }[field] || field.replaceAll("_", " ")
  );
}

export function noteTitle(path) {
  const name = (path || "").split("/").pop() || path || "Unknown note";
  return name.replace(/\.md$/i, "");
}

// Remove only the exact outer ownership pair returned by the writer. Embedded
// examples (including fenced examples) and unrelated comments remain untouched.
export function readableManagedBlock(text, blockId) {
  if (!text || !blockId) return text || "";
  const lines = text.split(/\r?\n/);
  if (lines.at(-1) === "") lines.pop();
  if (
    lines[0] !== `<!-- log-inbox:daily:${blockId}:begin -->` ||
    lines.at(-1) !== `<!-- log-inbox:daily:${blockId}:end -->`
  )
    return text;
  return lines.slice(1, -1).join(text.includes("\r\n") ? "\r\n" : "\n");
}

// A saved scheduler row is history, not necessarily executable work.
export function preparationRunLabel(run, settings, today) {
  if (run.state !== "pending")
    return (
      {
        completed: "Completed",
        failed: "Failed",
        dismissed: "Dismissed",
        claimed: "Claimed for preparation",
      }[run.state] || "Unknown status"
    );
  if (validDate(today) && validDate(run.local_date)) {
    const age =
      (Date.parse(`${today}T00:00:00Z`) -
        Date.parse(`${run.local_date}T00:00:00Z`)) /
      86400000;
    if (age < 1) return "Not scheduled — day has not ended";
    if (age > settings.catch_up_days)
      return "Not scheduled — outside catch-up window";
  }
  return settings.enabled
    ? "Waiting for automatic preparation"
    : "Paused — automatic preparation is off";
}

// Match the server's exact source-clause projection for reviewed facts.
export function reviewedFactText(fact, excluded) {
  const ids = fact.evidence_event_ids;
  if (!Array.isArray(ids) || !ids.length || typeof fact.text !== "string")
    return null;
  const clauses = fact.source_clauses;
  if (clauses === undefined || (Array.isArray(clauses) && !clauses.length))
    return ids.some((id) => excluded.has(id)) ? null : fact.text;
  if (
    !Array.isArray(clauses) ||
    clauses.length > 107 ||
    ids.length > 107 ||
    ids.some(
      (id) =>
        typeof id !== "string" ||
        !id.trim() ||
        id.trim() !== id ||
        new TextEncoder().encode(id).length > 256,
    ) ||
    new Set(ids).size !== ids.length ||
    [...fact.text].length > 2048
  )
    return null;
  const owners = new Set();
  for (const clause of clauses) {
    if (
      !clause ||
      Object.keys(clause).length !== 2 ||
      typeof clause.text !== "string" ||
      !clause.text.trim() ||
      [...clause.text].length > 2048 ||
      !ids.includes(clause.evidence_event_id) ||
      owners.has(clause.evidence_event_id)
    )
      return null;
    owners.add(clause.evidence_event_id);
  }
  if (
    owners.size !== ids.length ||
    clauses.map((clause) => clause.text).join("; ") !== fact.text
  )
    return null;
  const visible = clauses.filter(
    (clause) => !excluded.has(clause.evidence_event_id),
  );
  return visible.length
    ? visible.map((clause) => clause.text).join("; ")
    : null;
}

// A lifecycle signal says only that an agent session started, ended or
// finished a turn; it carries no work outcome to summarize.
export function isLifecycleSignal(event) {
  const type = event?.metadata?.event_type;
  if (type === "start" || type === "session_end") return true;
  return /^[\w .-]{1,40} (turn completed|session started|session ended)\.?$/i.test(
    (event?.message || "").trim(),
  );
}

// ISO 8601 week of a YYYY-MM-DD date, written like the Time report URL: 2026-W49.
export function isoWeekKey(date) {
  const day = new Date(`${date}T12:00:00Z`);
  day.setUTCDate(day.getUTCDate() - ((day.getUTCDay() + 6) % 7) + 3);
  const jan4 = new Date(Date.UTC(day.getUTCFullYear(), 0, 4, 12));
  const week =
    1 +
    Math.round(
      ((day - jan4) / 86400000 - 3 + ((jan4.getUTCDay() + 6) % 7)) / 7,
    );
  return `${day.getUTCFullYear()}-W${String(week).padStart(2, "0")}`;
}
