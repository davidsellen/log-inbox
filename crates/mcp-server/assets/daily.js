import {
  $,
  localDate,
  validDate,
  el,
  action,
  identityLabel,
  reviewedFactText,
  isLifecycleSignal,
  isoWeekKey,
} from "./daily-helpers.js";
import { createNavigation, canonicalSection } from "./daily-navigation.js";
import { createReferenceNotes } from "./daily-references.js";
import { readableManagedBlock } from "./daily-helpers.js";
import { createGenerationModels } from "./daily-generation.js";
import { createSettings } from "./daily-settings.js";
import { createHistory } from "./daily-history.js";
import { createDashboard } from "./daily-dashboard.js";
import { createDailyRail } from "./daily-rail.js";
import {
  showNotice,
  hideNotice,
  setLocked,
  registerKeys,
  interceptLinks,
} from "./shell.js";
import { createQuickAdd, formatDuration } from "./quick-add.js";
import {
  renderRecapEditor,
  readRecapEditor,
  renderRecapView,
  renderRecapCoverage,
} from "./daily-recap.js";
// Daily owns the selected day, draft edits, generation, and polling.
const state = {
  csrf: null,
  authenticated: false,
  data: null,
  overview: null,
  contextDetails: null,
  contextDraft: null,
  comparison: null,
  comparisonDecision: null,
  comparisonRevisionId: null,
  date: "",
  view: "daily",
  saving: false,
  applyPreview: null,
  spaceNodes: [],
};
const agentMetadataFields = [
  "task_id",
  "session_id",
  "sequence",
  "event_type",
  "status",
  "agent",
  "host",
  "repo",
  "project",
  "branch",
  "base_branch",
  "target_branch",
  "product",
  "modules",
  "changed_paths",
  "commit",
  "commit_message",
  "tests",
  "validation",
  "work_item",
  "pull_request",
  "canonical_note_candidates",
];
let dayLoadVersion = 0;
let quickAdd = null;
const notice = (message, error = false) => {
  const el = $("notice");
  el.textContent = message || "";
  el.className = `notice${error ? " error" : ""}`;
  el.hidden = !message;
};

// Session and requests: every mutation passes through this CSRF boundary.
async function api(path, options = {}) {
  const mutation = options.method && options.method !== "GET";
  if (
    mutation &&
    /^\/api\/v2\/daily\//.test(path) &&
    (state.loadingDay || state.dayLoadError)
  )
    throw new Error("Wait until this day has loaded before making changes.");
  const headers = {
    "Content-Type": "application/json",
    ...(options.headers || {}),
  };
  if (mutation && state.csrf) headers["X-CSRF-Token"] = state.csrf;
  if (mutation) state.pendingWrites = (state.pendingWrites || 0) + 1;
  try {
    let response;
    try {
      response = await fetch(path, { ...options, headers });
    } catch (error) {
      showNotice("offline", { onRetry: retryConnection });
      throw error;
    }
    if (response.status < 500) hideNotice("offline");
    else showNotice("offline", { onRetry: retryConnection });
    const body =
      response.status === 204
        ? null
        : await response
            .json()
            .catch(() => ({ error: `Request failed (${response.status})` }));
    if (!response.ok) {
      const error = new Error(
        body?.error || `Request failed (${response.status})`,
      );
      error.status = response.status;
      throw error;
    }
    return body;
  } finally {
    if (mutation) state.pendingWrites--;
  }
}

function shiftDay(amount) {
  const date = new Date(`${state.date}T00:00:00Z`);
  date.setUTCDate(date.getUTCDate() + amount);
  selectDay(date.toISOString().slice(0, 10));
}

async function boot() {
  // Old /?view=settings and /?view=dashboard links land on /settings.
  const legacy = new URL(location.href);
  if (
    legacy.pathname === "/" &&
    ["settings", "dashboard"].includes(legacy.searchParams.get("view"))
  ) {
    const section =
      legacy.searchParams.get("view") === "dashboard"
        ? "overview"
        : canonicalSection(legacy.searchParams.get("section"));
    history.replaceState(null, "", `/settings?section=${section}`);
  }
  const url = new URL(location.href);
  const requested = url.searchParams.get("date");
  const requestedDate = validDate(requested) ? requested : null;
  const oldView = url.searchParams.get("view");
  // /?view=settings and /?view=dashboard now live at /settings.
  const requestedView =
    url.pathname === "/settings" || ["settings", "dashboard"].includes(oldView)
      ? "settings"
      : oldView === "knowledge"
        ? "knowledge"
        : "daily";
  const requestedSection = canonicalSection(
    oldView === "dashboard" ? "overview" : url.searchParams.get("section"),
  );
  try {
    const session = await api("/api/v2/auth/session");
    state.authenticated = true;
    state.csrf = session.csrf_token;
    hideNotice("signedout");
    setLocked(!state.csrf, { onSignedIn: signedIn });
    await settings.loadWorkspaceSettings();
    if (
      !settings.workspaceSettings.active_profile ||
      !settings.workspaceSettings.binding_matches
    ) {
      state.date = requestedDate || localDate();
      $("day").value = state.date;
      await selectView(requestedView, false, requestedSection);
      $("daily-app").hidden = false;
      const message = settings.workspaceSettings.active_profile
        ? "The mounted workspace changed. Review workspace settings before choosing Knowledge folders."
        : "Review and save workspace settings before choosing Knowledge folders.";
      referenceNotes.knowledgeNotice(message, true);
      notice(
        settings.workspaceSettings.active_profile
          ? "The mounted workspace changed. Review Daily settings before continuing."
          : "Confirm your local setup in Settings → Agents to open Daily.",
        true,
      );
      if (settings.workspaceSettings.active_profile) {
        settings.requestSync();
        await settings.openSettings("sync");
      } else {
        await settings.openSettings("agents");
      }
      return;
    }
    await settings.loadAutomation();
    await settings.loadAgentGuidance();
    state.overview = await api("/api/v2/daily/overview");
    state.date = requestedDate || state.overview.today;
    $("day").value = state.date;
    await settings.loadMigration();
    await loadDay();
    void generationModels.load();
    await selectView(requestedView, false, requestedSection);
    $("daily-app").hidden = false;
    if (url.searchParams.get("focus") === "note" && requestedView === "daily") {
      history.replaceState(history.state, "", `/?date=${state.date}`);
      ensureQuickAdd().focus();
    }
    if (
      settings.migration?.cutover_status !== "completed" &&
      settings.migration?.items?.length
    ) {
      notice(
        "Older Log Inbox data still needs migration review in Settings. Applying Daily records does not complete that migration.",
        true,
      );
    }
  } catch (error) {
    if (error.status === 401) await showLogin();
    else {
      $("daily-app").hidden = false;
      notice(error.message, true);
    }
  }
}

// Signed out (or unlocking): the shared notice signs in without leaving the URL.
async function signedIn(result) {
  state.csrf = result.csrf_token;
  hideNotice("signedout");
  setLocked(false);
  await boot();
}

async function showLogin() {
  state.authenticated = false;
  state.csrf = null;
  clearTimeout(refreshTimer);
  const url = new URL(location.href);
  state.date = validDate(url.searchParams.get("date"))
    ? url.searchParams.get("date")
    : state.date || localDate();
  await selectView(
    url.pathname === "/settings" ? "settings" : url.searchParams.get("view"),
    false,
    canonicalSection(url.searchParams.get("section")),
    true,
  );
  $("daily-app").hidden = true;
  setLocked(false);
  showNotice("signedout", { onSignedIn: signedIn });
  document.getElementById("owner-secret")?.focus();
}

async function retryConnection() {
  try {
    await api("/api/v2/auth/session");
  } catch (error) {
    if (error.status === 401) await showLogin();
  }
}

// Loading and rendering the selected day. Polling uses the same load version below.
async function loadDay() {
  const date = state.date;
  const version = ++dayLoadVersion;
  notice("");
  clearTimeout(refreshTimer);
  setDayLoadState(true);
  try {
    const [data, overview, contextDetails] = await Promise.all([
      api(`/api/v2/daily/${date}`),
      api("/api/v2/daily/overview"),
      api(`/api/v2/daily/${date}/context`).catch((error) => ({
        status: "unavailable",
        message: error.message,
        workstreams: [],
      })),
    ]);
    if (version !== dayLoadVersion || date !== state.date) return false;
    if (
      state.rebuildComparison &&
      (state.rebuildComparison.identity.date !== date ||
        state.rebuildComparison.identity.id !== data.current_revision?.id)
    )
      state.rebuildComparison = null;
    state.data = data;
    state.overview = overview;
    state.contextDetails = contextDetails;
    state.applyPreview = null;
    state.contextDraft = null;
    setDayLoadState(false);
    render();
    if (state.openUpdatesFor === date) {
      state.openUpdatesFor = null;
      openUpdates();
    }
    return true;
  } catch (error) {
    if (version === dayLoadVersion && date === state.date)
      setDayLoadState(false, error.message);
    return false;
  } finally {
    if (version === dayLoadVersion) scheduleRefresh();
  }
}

function renderDaily() {
  const data = state.data;
  renderAttentionDays();
  const applied = data.day?.review_status === "applied";
  $("day-title").textContent = new Date(
    `${data.local_date}T12:00:00`,
  ).toLocaleDateString(undefined, {
    weekday: "long",
    year: "numeric",
    month: "long",
    day: "numeric",
  });
  $("destination").textContent = data.destination_path || "";
  const newCount = newUpdates(data).length;
  const notesChanged =
    data.candidate_freshness === "update_available" && !newCount;
  const freshness = newCount
    ? ` · ${updatesLabel(newCount)}`
    : notesChanged
      ? " · Notes changed since this summary"
      : "";
  const expiry = data.expired_evidence_count
    ? ` · ${data.expired_evidence_count} source event${data.expired_evidence_count === 1 ? " has" : "s have"} expired`
    : "";
  const dismissed = data.day?.review_status === "dismissed";
  $("status").textContent = data.current_revision
    ? `${data.current_revision_reviewed ? "Reviewed · " : "Not reviewed · "}${applied ? "Applied to Markdown · " : ""}Revision ${data.current_revision.revision_number}${dismissed ? " · Dismissed" : ""}${freshness}${expiry}`
    : "";
  $("review-badge").hidden = !data.current_revision;
  $("review-badge").textContent = data.current_revision_reviewed
    ? "Reviewed"
    : "Not reviewed";
  $("applied-badge").hidden = !applied;
  $("revision-technical").textContent = data.current_revision
    ? `Revision ${data.current_revision.revision_number} · ${data.current_revision.content_hash || ""}`
    : "";
  document.querySelector(".draft-safety").textContent = settings.syncOn
    ? "Markdown changes only after you confirm Apply for this day."
    : "Markdown sync is off. Review and export this saved summary here.";
  const coverageEvents = data.automated_evidence?.events || [];
  const hasRecap = Boolean(data.current_revision?.content?.recap);
  for (const id of ["recap-coverage", "export-recap-coverage"])
    renderRecapCoverage($(id), data.recap_coverage, coverageEvents, {
      active: hasRecap,
      compact: id === "export-recap-coverage",
    });
  renderRecapCoverage(
    $("reviewed-recap-coverage"),
    data.reviewed_recap_coverage,
    coverageEvents,
    {
      active: Boolean(data.reviewed_recap_coverage),
      historical: true,
    },
  );
  const reviewed = data.reviewed_revision;
  $("previous-review").hidden = !reviewed || data.current_revision_reviewed;
  if (reviewed) {
    $("previous-review-label").textContent =
      `Previously reviewed revision ${reviewed.revision_number} · ${reviewed.reviewed_at}`;
    $("previous-review-markdown").textContent =
      data.reviewed_preview_markdown ||
      reviewed.reviewed_preview_markdown ||
      "";
  }
  $("mark-reviewed").hidden = !data.current_revision;
  $("mark-reviewed").disabled =
    !state.csrf ||
    state.saving ||
    (data.current_revision_reviewed && !pendingUpdateChoice());
  $("mark-reviewed").textContent =
    data.current_revision_reviewed && !pendingUpdateChoice()
      ? "Reviewed"
      : "Mark as reviewed";
  $("download-markdown").hidden = !data.current_revision;
  $("dismiss").hidden =
    !data.current_revision || Boolean(data.current_revision_reviewed);
  $("dismiss").textContent = dismissed ? "Reopen" : "Dismiss";
  $("dismiss").disabled = !state.csrf || state.saving;
  $("generate").classList.toggle("primary", !data.current_revision);
  renderDayCount(data);
  renderManual(data);
  renderCandidate(data.current_revision?.content);
  renderEvidence(
    data.automated_evidence?.events || [],
    data.current_snapshot_evidence || [],
    data.active_late_evidence_deferrals || [],
  );
  renderContext();
  $("preview").textContent =
    data.preview_markdown ||
    "Generate a candidate to see the exact Markdown preview.";
  $("preview").hidden = !data.current_revision;
  $("draft-save").hidden = !data.current_revision;
  $("file-details").hidden = !data.current_revision;
  $("file-details-label").textContent = "Preview Markdown";
  $("draft-intro").hidden = Boolean(data.current_revision);
  const apply = data.apply_status;
  const pending = apply && apply.state !== "finalized";
  const invalidContext = state.contextDetails?.status === "invalid";
  $("write-status").textContent = !settings.syncOn
    ? "Markdown sync is off. Review or export this saved summary."
    : applied
      ? "Applied to Markdown"
      : pending
        ? "Apply needs attention"
        : dismissed
          ? "Dismissed — nothing will be written"
          : "Nothing is written yet";
  $("apply-attention").hidden = !pending;
  if (pending) {
    $("apply-attention-message").textContent =
      apply.state === "failed"
        ? "The write stopped before Log Inbox could replace the note."
        : apply.state === "reconciliation_required"
          ? "The note no longer matches the exact state approved for Apply."
          : "An interrupted Apply is waiting to be verified.";
    $("apply-attention-detail").textContent =
      apply.failure_reason ||
      "Log Inbox will verify the journal, destination, and owned temporary file before doing anything.";
    if (apply.can_preview_again === true)
      $("apply-attention-detail").textContent +=
        " The file conflict was verified. Use Review & save for a fresh preview, inspect the replacement, then Confirm Apply. If the file changes again, Verify and retry before proceeding.";
    $("retry-apply").hidden = !apply.can_retry;
    $("retry-apply").disabled = !state.csrf || state.saving;
  }
  $("review-apply").hidden =
    !data.current_revision || dismissed || !settings.syncOn;
  $("review-apply").textContent = newCount
    ? `Review ${updatesLabel(newCount)}`
    : applied
      ? "Review & reapply"
      : "Review & save";
  const showUpdates =
    Boolean(data.current_revision) &&
    !dismissed &&
    (!pending || apply.can_preview_again === true) &&
    (newCount > 0 || notesChanged) &&
    !activeAttempt();
  $("updates-notice").hidden = !showUpdates;
  if (showUpdates) {
    $("updates-notice-text").textContent = newCount
      ? `${newCount === 1 ? "1 update" : `${newCount} updates`} arrived after this summary was ${applied ? "saved" : "drafted"}.`
      : "Your notes changed since this summary.";
    $("updates-review").textContent = newCount
      ? `Review ${updatesLabel(newCount)}`
      : "Update summary";
    $("updates-review").disabled = !state.csrf || state.saving;
  }
  $("review-apply").disabled =
    !state.csrf ||
    state.saving ||
    (pending && apply.can_preview_again !== true) ||
    invalidContext;
}

function renderAttentionDays() {
  const days = (state.overview?.days || []).filter(
    (day) =>
      (day.local_date !== state.overview?.today ||
        ["apply_attention", "generation_failed"].includes(day.status)) &&
      [
        "apply_attention",
        "generation_failed",
        "generating",
        "in_review",
        "missed",
        "notes_unreviewed",
        "scheduled",
        "update_available",
      ].includes(day.status),
  );
  const panel = $("attention-panel");
  panel.hidden = !days.length;
  if (!days.length) return;
  const labels = {
    apply_attention: "Apply needs attention",
    generation_failed: "Generation failed",
    generating: "Generating",
    in_review: "Ready for review",
    missed: "Not prepared",
    notes_unreviewed: "Notes not drafted",
    scheduled: "Scheduled",
    update_available: "New activity available",
  };
  const labelFor = (day) =>
    day.status === "update_available"
      ? day.new_evidence_count
        ? `${updatesLabel(day.new_evidence_count)} · Review`
        : "Notes changed · Review"
      : labels[day.status] || "Needs attention";
  $("attention-summary").textContent = `Needs attention (${days.length})`;
  const list = $("attention-list");
  list.className = "attention-list";
  list.replaceChildren();
  for (const day of days) {
    const button = el("button", "attention-item");
    button.type = "button";
    button.append(
      el(
        "span",
        "",
        new Date(`${day.local_date}T12:00:00`).toLocaleDateString(undefined, {
          weekday: "short",
          month: "short",
          day: "numeric",
        }),
      ),
      el("small", "", labelFor(day)),
    );
    button.addEventListener("click", () =>
      day.status === "update_available"
        ? openDayUpdates(day.local_date)
        : selectDay(day.local_date),
    );
    list.append(button);
  }
}

function isEmptyDay(data = state.data) {
  return !(
    data.owner_notes?.length ||
    data.manual_entries?.length ||
    data.automated_evidence?.events?.length ||
    data.current_revision ||
    data.current_snapshot_evidence?.length ||
    data.expired_evidence_count ||
    data.active_late_evidence_deferrals?.length ||
    data.apply_status ||
    data.generation_attempt ||
    data.day?.generation_status === "failed" ||
    activeAttempt()
  );
}

// The note line, Activity and the draft always show; an empty day just says so.
function renderDayAvailability() {
  const data = state.data;
  const empty = isEmptyDay(data);
  $("empty-day").hidden = !empty;
  $("notes-card").hidden = false;
  $("draft-card").hidden = false;
  $("activity-card").hidden = false;
  $("draft-intro").textContent = empty
    ? "Nothing to summarize yet."
    : "Turn today's notes and activity into a draft you can edit.";
  if (!empty) return;
  const today = state.overview?.today || localDate();
  const isToday = state.date === today;
  const future = state.date > today;
  $("empty-day-title").textContent = isToday
    ? "Your day starts here."
    : future
      ? "Nothing recorded yet."
      : "Nothing recorded for this day.";
  $("empty-day-message").textContent = isToday
    ? "Add a note below whenever you're ready. Connected activity appears here automatically."
    : future
      ? "This date is in the future. You can add a note ahead of time."
      : "You can add a note below or use Search history to find earlier work.";
}

// Frozen reference context belongs to the Daily revision, not reference setup.
function contextReason(note) {
  if (note.attached === false) return "Removed from the current candidate";
  const fields = (note.matched_fields || []).map(identityLabel).join(", ");
  if (note.reason === "saved_mapping" || note.reason === "mapping")
    return fields ? `Saved link for ${fields}` : "Saved link";
  return fields ? `Exact note match for ${fields}` : "Exact note match";
}

function contextKey(workstreamId, notePath) {
  return JSON.stringify([workstreamId, notePath]);
}

function initContextDraft() {
  const revisionId = state.data?.current_revision?.id;
  if (state.contextDraft?.revisionId === revisionId) return;
  const excluded = new Set();
  for (const workstream of state.contextDetails?.workstreams || [])
    for (const note of workstream.notes || [])
      if (note.excluded) excluded.add(contextKey(workstream.id, note.path));
  state.contextDraft = { revisionId, baseline: new Set(excluded), excluded };
}

function contextDraftChanged() {
  const draft = state.contextDraft;
  if (!draft || draft.baseline.size !== draft.excluded.size)
    return Boolean(draft);
  for (const key of draft.baseline) if (!draft.excluded.has(key)) return true;
  return false;
}

function contextComparisonEligible() {
  const revision = state.data?.current_revision;
  const status = state.contextDetails?.status;
  return Boolean(
    state.csrf &&
    revision &&
    ["generated", "regenerated"].includes(revision.origin) &&
    state.data?.current_context_snapshot?.used_note_count &&
    ["current", "changed"].includes(status) &&
    state.data?.day?.review_status === "in_review" &&
    !state.data?.apply_status &&
    !contextDraftChanged() &&
    $("save-candidate").hidden,
  );
}

function updateContextAdjustmentControls() {
  const changed = contextDraftChanged();
  const button = $("regenerate-context");
  button.hidden = !changed;
  button.disabled = !state.csrf || state.saving;
  const dismissed = state.data?.day?.review_status === "dismissed";
  $("generate").disabled = !state.csrf || state.saving || dismissed || changed;
  const status = $("context-adjustment-status");
  status.hidden = !changed;
  status.textContent = changed
    ? "Pending choices are not saved yet. Regenerate to create a new candidate with them."
    : "";
  const compare = $("compare-context");
  compare.hidden = !contextComparisonEligible();
  compare.disabled = state.saving;
}

function toggleContextExcerpt(workstreamId, notePath, include) {
  const key = contextKey(workstreamId, notePath);
  if (include) state.contextDraft.excluded.delete(key);
  else state.contextDraft.excluded.add(key);
  updateContextAdjustmentControls();
}

function renderContext() {
  const card = $("context-card");
  const details = state.contextDetails;
  const snapshot = state.data?.current_context_snapshot;
  if (!state.data?.current_revision) {
    card.hidden = true;
    return;
  }
  card.hidden = false;
  initContextDraft();
  const status = details?.status || "unavailable";
  const badge = $("context-status");
  badge.textContent =
    status === "current"
      ? "Up to date"
      : status === "changed"
        ? "Setup changed"
        : status === "invalid"
          ? "Source unavailable"
          : status === "none"
            ? "No Knowledge"
            : "Check unavailable";
  badge.className = `pill${status === "current" || status === "none" ? "" : " paused"}`;
  $("context-kind").textContent =
    details?.mode === "bounded_knowledge"
      ? "Canonical links and bounded note excerpts informed this revision."
      : "Canonical links only · no note text was used.";
  $("context-message").textContent =
    details?.message ||
    "Current Knowledge could not be checked; the candidate keeps its frozen context.";
  const root = $("context-list");
  root.replaceChildren();
  for (const workstream of details?.workstreams || []) {
    const section = el("div", "context-workstream");
    const title =
      state.data.current_revision.content?.workstreams?.find(
        (item) => item.id === workstream.id,
      )?.title || "Workstream";
    section.append(el("strong", "", title));
    for (const note of workstream.notes || []) {
      section.append(
        el("div", "", note.title),
        el("div", "subtle", `${note.path} · ${contextReason(note)}`),
      );
      if (details.mode === "bounded_knowledge") {
        const choice = el("label", "check-field");
        const input = document.createElement("input");
        input.type = "checkbox";
        input.checked = !state.contextDraft.excluded.has(
          contextKey(workstream.id, note.path),
        );
        input.disabled = !state.csrf || state.saving;
        input.addEventListener("change", () =>
          toggleContextExcerpt(workstream.id, note.path, input.checked),
        );
        choice.append(
          input,
          el("span", "", "Use this note in the next generation"),
        );
        section.append(choice);
      }
      if (note.excerpt?.text) {
        const excerpt = document.createElement("details");
        const summary = document.createElement("summary");
        summary.textContent = "Excerpt sent to the model";
        excerpt.append(
          summary,
          el("div", "context-excerpt", note.excerpt.text),
        );
        section.append(excerpt);
      } else if (note.excluded)
        section.append(el("div", "subtle", "Not sent for this revision."));
    }
    root.append(section);
  }
  if (!root.children.length)
    root.append(
      el(
        "div",
        "empty",
        snapshot?.diagnostics?.resolution_failed
          ? "Knowledge matching was unavailable; Daily evidence still produced this candidate."
          : "This revision used Daily evidence and your notes only.",
      ),
    );
  updateContextAdjustmentControls();
  $("context-technical").hidden = !snapshot;
  $("context-technical-text").textContent = snapshot
    ? `Frozen with revision ${state.data.current_revision.revision_number} · resolver ${snapshot.resolver_version || "unknown"} · ${snapshot.excerpt_count || 0} excerpt${snapshot.excerpt_count === 1 ? "" : "s"} · snapshot ${snapshot.snapshot_digest.slice(0, 12)}`
    : "";
}

// Manual notes and the structured draft editor.
const plural = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;

// "12 agent reports · 2 notes" under the date.
function renderDayCount(data) {
  const reports = (data.automated_evidence?.events || []).filter(
    (event) => !isLifecycleSignal(event),
  ).length;
  const notes =
    (data.owner_notes?.length || 0) + (data.manual_entries?.length || 0);
  $("day-count").textContent =
    `${reports ? plural(reports, "agent report") : "No agent reports"} · ${notes ? plural(notes, "note") : "no notes"}`;
}

async function loadSpaceNodes() {
  try {
    const response = await fetch("/api/v2/space");
    state.spaceNodes = response.ok ? (await response.json()).nodes || [] : [];
  } catch {
    // Suggestions are a convenience; typing a full line still works.
    state.spaceNodes = [];
  }
}

// "[Sweet CRM › Onboarding] text 45m", the line that would recreate a note.
function noteLine(note) {
  const path = Array.isArray(note.path) ? note.path : [];
  const text = ["Note", "Manual time entry"].includes(note.text)
    ? ""
    : note.text;
  return `${path.length ? `[${path.join(" › ")}] ` : ""}${text}${note.minutes ? ` ${formatDuration(note.minutes)}` : ""}`;
}

function ensureQuickAdd() {
  if (quickAdd) return quickAdd;
  quickAdd = createQuickAdd({
    host: $("note-quick-add"),
    label: "Note for this day",
    placeholder: "[Sweet CRM › Onboarding] customer call 45m",
    requireDuration: false,
    getNodes: () => state.spaceNodes,
    submit: async (line, editing) => {
      // Editing saves in place: the server replaces the note atomically.
      await api(
        editing
          ? `/api/v2/manual-entries/${encodeURIComponent(editing)}`
          : "/api/v2/manual-entries",
        {
          method: editing ? "PUT" : "POST",
          body: JSON.stringify({ line, date: state.date, note: true }),
        },
      );
      void loadSpaceNodes();
      await loadDay();
      notice(
        editing
          ? "Note updated."
          : "Note added. It is also on your time report.",
      );
    },
  });
  void loadSpaceNodes();
  return quickAdd;
}

function noteRow(kind, note) {
  const row = el("div", "manual-item note-row");
  row.dataset.noteId = note.id;
  row.dataset.kind = kind;
  const hours = el(
    "span",
    `note-hours${note.minutes ? "" : " none"}`,
    note.minutes ? formatDuration(note.minutes) : "note",
  );
  const body = el("div", "note-body");
  const path = (note.space_path || []).map((step) => step.name).join(" › ");
  if (path) body.append(el("span", "note-path", path));
  body.append(el("div", "note-text", note.text));
  if (kind === "older") {
    body.append(el("span", "note-path", "older note"));
    for (const url of note.references || []) {
      const refs = el("div", "references");
      const a = el("a", "", url);
      a.href = url;
      a.target = "_blank";
      a.rel = "noreferrer";
      refs.append(a);
      body.append(refs);
    }
  }
  const actions = el("div", "note-actions");
  if (kind === "note")
    actions.append(
      action("Edit", () => editNote(note), {
        disabled: !state.csrf || state.saving,
      }),
    );
  actions.append(
    action(
      "Delete",
      () => (kind === "note" ? deleteNote(note) : deleteManual(note)),
      { disabled: !state.csrf || state.saving },
    ),
  );
  row.append(hours, body, actions);
  return row;
}

function renderManual(data) {
  const root = $("manual-list");
  root.replaceChildren();
  const quick = ensureQuickAdd();
  quick.setDisabled(!state.csrf || state.saving);
  const notes = data.owner_notes || [];
  const older = data.manual_entries || [];
  if (!notes.length && !older.length) {
    root.append(
      el(
        "p",
        "empty",
        "No notes for this day yet. Type one above, or press n.",
      ),
    );
    return;
  }
  const list = el("div", "note-list");
  for (const note of notes) list.append(noteRow("note", note));
  for (const entry of older) list.append(noteRow("older", entry));
  root.append(list);
  const also = el("p", "also subtle");
  const link = el("a", "", "On your time report");
  link.href = `/time-report?week=${isoWeekKey(state.date)}`;
  also.append(link);
  root.append(also);
}

function editNote(note) {
  ensureQuickAdd().startEdit(noteLine(note), note.id);
}

async function deleteNote(note) {
  state.saving = true;
  render();
  try {
    await api(`/api/v2/manual-entries/${encodeURIComponent(note.id)}`, {
      method: "DELETE",
    });
    await loadDay();
    notice("Note deleted. Regenerate the draft if it included this note.");
  } catch (error) {
    notice(error.message, true);
  } finally {
    state.saving = false;
    if (state.data) render();
  }
}

async function deleteManual(entry) {
  if (
    !confirm(
      "Delete this manual note? Existing candidate history is preserved, and a candidate using it will need to be regenerated.",
    )
  )
    return;
  state.saving = true;
  render();
  try {
    await api(
      `/api/v2/daily/${state.date}/manual/${encodeURIComponent(entry.id)}`,
      { method: "DELETE" },
    );
    await loadDay();
    notice(
      "Manual note deleted. Regenerate the candidate if it included this note.",
    );
  } catch (error) {
    notice(error.message, true);
  } finally {
    state.saving = false;
    if (state.data) render();
  }
}

const fieldLabels = {
  outcome: "Outcome",
  decision: "Decision",
  trade_off: "Trade-off",
  validation: "Validation",
  blocker: "Blocker",
  follow_up: "Follow-up",
  activity: "Activity",
};

function renderCandidateEditor(content) {
  const root = $("candidate");
  root.replaceChildren();
  $("save-candidate").hidden = true;
  if (!content) {
    const p = document.createElement("div");
    p.className = "empty";
    root.append(p);
    p.hidden = true;
    return;
  }
  if (!content.workstreams.length) {
    const p = document.createElement("div");
    p.className = "empty";
    p.textContent = "This candidate contains only your notes.";
    root.append(p);
    return;
  }
  renderRecapEditor(
    root,
    content,
    state.data.automated_evidence?.events || [],
    Boolean(state.csrf),
    () => {
      $("save-candidate").hidden = false;
      syncSupportingEditor();
      updateContextAdjustmentControls();
    },
  );
  content.workstreams.forEach((workstream, index) => {
    const section = document.createElement("section");
    section.className = "workstream";
    const title = document.createElement("input");
    title.className = "title-input";
    title.value = workstream.title;
    title.disabled = !state.csrf;
    title.setAttribute("aria-label", `Workstream ${index + 1} title`);
    title.addEventListener("input", () => {
      $("save-candidate").hidden = false;
      updateContextAdjustmentControls();
    });
    section.append(title);
    for (const [key, label] of Object.entries(fieldLabels)) {
      for (const fact of workstream[key] || []) {
        const row = document.createElement("div");
        row.className = "fact";
        const lab = document.createElement("label");
        lab.textContent = label;
        const input = document.createElement("textarea");
        input.rows = 2;
        input.value = fact.text;
        input.disabled = !state.csrf;
        input.dataset.workstream = String(index);
        input.dataset.field = key;
        input.dataset.fact = String((workstream[key] || []).indexOf(fact));
        input.addEventListener("input", () => {
          $("save-candidate").hidden = false;
          updateContextAdjustmentControls();
        });
        row.append(lab, input);
        section.append(row);
      }
    }
    root.append(section);
  });
  syncSupportingEditor();
}

function syncSupportingEditor() {
  const locked = Boolean(readRecapEditor()) || !state.csrf;
  for (const input of document.querySelectorAll(
    "#candidate .title-input, #candidate textarea[data-workstream]",
  ))
    input.disabled = locked;
}

// A collapsible group of reports for one Space page, with a link to it.
function newGroup(key, path) {
  const node = el("section", "evidence-group");
  node.dataset.group = key;
  const head = el("div", "evidence-group-head");
  const toggle = el("button", "evidence-group-toggle");
  toggle.type = "button";
  toggle.setAttribute("aria-expanded", String(!collapsedGroups.has(key)));
  const title = el(
    "span",
    "evidence-group-title",
    path.length
      ? path.map((step) => step.name).join(" › ")
      : "Other · not placed yet",
  );
  const count = el("span", "subtle evidence-group-count");
  toggle.append(el("span", "chevron"), title, count);
  head.append(toggle);
  if (path.length) {
    const link = el("a", "evidence-group-link", "Open in Space ›");
    link.href = `/space?node=${encodeURIComponent(path.at(-1).id)}`;
    head.append(link);
  }
  const body = el("div", "evidence-group-body");
  body.hidden = collapsedGroups.has(key);
  toggle.addEventListener("click", () => {
    const open = toggle.getAttribute("aria-expanded") !== "true";
    toggle.setAttribute("aria-expanded", String(open));
    body.hidden = !open;
    if (open) collapsedGroups.delete(key);
    else collapsedGroups.add(key);
  });
  node.append(head, body);
  return { key, path, node, body, count };
}

const collapsedGroups = new Set();
const compareGroups = (a, b) =>
  (a.key === "other") - (b.key === "other") ||
  a.path
    .map((step) => step.name)
    .join(" › ")
    .localeCompare(b.path.map((step) => step.name).join(" › "));

function updateGroupCounts() {
  for (const group of document.querySelectorAll("#evidence .evidence-group")) {
    const rows = group.querySelectorAll(".evidence-item");
    const shown = [...rows].filter((row) => !row.hidden).length;
    group.hidden = shown === 0;
    group.querySelector(".evidence-group-count").textContent =
      ` · ${plural(shown, "report")}`;
  }
}

// Activity browsing and optional include/omit decisions.
function renderEvidence(events, decisions, deferrals) {
  renderDayAvailability();
  const root = $("evidence");
  root.replaceChildren();
  const decisionsById = new Map(decisions.map((item) => [item.event_id, item]));
  const deferralsById = new Map(deferrals.map((item) => [item.event_id, item]));
  const deferredCount = deferrals.length;
  const signalCount = events.filter(isLifecycleSignal).length;
  const workCount = events.length - signalCount;
  $("evidence-count").textContent =
    `${workCount} work update${workCount === 1 ? "" : "s"}${signalCount ? ` · ${signalCount} session signal${signalCount === 1 ? "" : "s"}` : ""}${deferredCount ? ` · ${deferredCount} skipped` : ""}`;
  // Session start/stop pings fold into one group so reported work comes first.
  const signals = document.createElement("details");
  signals.className = "signal-group";
  signals.append(
    el(
      "summary",
      "subtle",
      `${signalCount} session signal${signalCount === 1 ? "" : "s"} (started · turn ended · ended)`,
    ),
  );
  if (!events.length) {
    root.append(el("div", "empty", "No agent reports for this day."));
    filterActivity();
    return;
  }
  if (decisions.length) {
    const toolbar = el("div", "evidence-toolbar");
    const status = el("span", "subtle");
    status.dataset.evidencePending = "";
    const includeAll = action(
      "Include all",
      () => stageAllEvidence("include"),
      { disabled: !state.csrf },
    );
    const omitAll = action("Omit all", () => stageAllEvidence("omit"), {
      disabled: !state.csrf,
    });
    const applyAll = action("Apply all", applyAllEvidence, {
      primary: true,
      disabled: !state.csrf,
    });
    applyAll.dataset.applyAllEvidence = "";
    toolbar.append(status, includeAll, omitAll, applyAll);
    root.append(toolbar);
  }
  // Reports sit under the Space page they belong to; unplaced ones come last.
  const groups = new Map();
  const groupFor = (event) => {
    const path = event.space_path || [];
    const key = path.map((step) => step.id).join("/") || "other";
    if (!groups.has(key)) groups.set(key, newGroup(key, path));
    return groups.get(key);
  };
  for (const event of events) {
    const row = el("div", "evidence-item");
    row.dataset.eventId = event.id;
    row.tabIndex = -1;
    row.dataset.activitySearch =
      `${event.message} ${event.source}`.toLowerCase();
    const message = el("div", "evidence-message", event.message);
    const metadata = event.metadata || {};
    const effective = event.effective_metadata || metadata;
    const context = [
      "product",
      "repo",
      "project",
      "modules",
      "work_item",
      "pull_request",
      "branch",
    ]
      .filter((field) => effective[field] != null && effective[field] !== "")
      .map(
        (field) =>
          `${field.replaceAll("_", " ")}: ${Array.isArray(effective[field]) ? effective[field].join(", ") : effective[field]}`,
      )
      .join(" · ");
    const meta = el(
      "div",
      "evidence-meta",
      `${event.source} · ${new Date(event.timestamp).toLocaleTimeString()}`,
    );
    row.append(message, meta);
    if (context) row.append(el("div", "evidence-meta", context));
    const details = document.createElement("details");
    details.className = "evidence-details";
    const summary = document.createElement("summary");
    summary.textContent = "Details";
    details.append(summary);
    const received = el("div", "subtle", "Received from agent");
    const receivedData = document.createElement("pre");
    receivedData.textContent = JSON.stringify(metadata, null, 2);
    received.append(receivedData);
    details.append(received);
    const overrides = Object.fromEntries(
      Object.entries(effective).filter(
        ([key, value]) =>
          JSON.stringify(metadata[key]) !== JSON.stringify(value),
      ),
    );
    if (Object.keys(overrides).length) {
      const corrected = el(
        "div",
        "subtle",
        "Owner-reviewed corrections (used for future grouping and drafts)",
      );
      const correctedData = document.createElement("pre");
      correctedData.textContent = JSON.stringify(overrides, null, 2);
      corrected.append(correctedData);
      for (const field of Object.keys(overrides))
        corrected.append(
          action(`Undo ${field}`, () =>
            removeMetadataCorrection(event.id, field),
          ),
        );
      details.append(corrected);
    }
    const edit = document.createElement("details");
    edit.className = "metadata-correction-details";
    const editSummary = document.createElement("summary");
    editSummary.textContent = "Correct metadata for this task";
    edit.append(editSummary);
    const form = el("div", "metadata-correction");
    const select = document.createElement("select");
    select.setAttribute("aria-label", "Metadata field to correct");
    for (const field of agentMetadataFields) {
      const option = document.createElement("option");
      option.value = field;
      option.textContent = field.replaceAll("_", " ");
      select.append(option);
    }
    const value = document.createElement("input");
    value.type = "text";
    value.maxLength = 2000;
    value.placeholder = "Enter the correct value";
    value.setAttribute("aria-label", "Correct value");
    const fieldLabel = document.createElement("label");
    fieldLabel.className = "field";
    fieldLabel.append("Field", select);
    const valueLabel = document.createElement("label");
    valueLabel.className = "field";
    valueLabel.append("Value", value);
    const save = action(
      "Save for task",
      async () => {
        const correlation = metadata.task_id
          ? `task ${metadata.task_id}`
          : metadata.session_id
            ? `session ${metadata.session_id}`
            : "this event only";
        const matched = events.filter((candidate) =>
          metadata.task_id
            ? candidate.metadata?.task_id === metadata.task_id
            : metadata.session_id
              ? candidate.metadata?.session_id === metadata.session_id
              : candidate.id === event.id,
        ).length;
        if (!value.value.trim()) {
          notice("Enter a value first.", true);
          return;
        }
        if (
          !confirm(
            `Apply ${select.value} to ${matched} matching event(s) on this day in ${correlation}. Future matching events and regenerated drafts will use it too. Original evidence and existing revisions stay unchanged.`,
          )
        )
          return;
        try {
          await api(
            `/api/v2/daily/${encodeURIComponent(state.date)}/evidence/${encodeURIComponent(event.id)}/metadata`,
            {
              method: "PUT",
              body: JSON.stringify({
                field: select.value,
                value: value.value.trim(),
              }),
            },
          );
          await loadDay();
          notice(
            "Metadata correction saved. The original incoming event is unchanged.",
          );
        } catch (error) {
          notice(error.message, true);
        }
      },
      { primary: true, disabled: !state.csrf },
    );
    const recommend = action(
      "Recommend for future reports",
      async () => {
        const field = select.value;
        await settings.openSettings("agents");
        settings.recommendAgentField(field);
      },
      { disabled: !state.csrf },
    );
    form.append(fieldLabel, valueLabel, save, recommend);
    edit.append(
      form,
      el(
        "p",
        "subtle",
        metadata.task_id
          ? `This applies to events sharing task_id ${metadata.task_id}.`
          : metadata.session_id
            ? `This applies to events sharing session_id ${metadata.session_id}.`
            : "No task/session ID is available, so this applies to this event only.",
      ),
    );
    details.append(edit);
    row.append(details);
    const controls = el("div", "evidence-controls");
    if (deferralsById.has(event.id)) {
      const reopen = action(
        "Undo skip",
        () => toggleLateEvidence(event.id, true),
        { disabled: !state.csrf },
      );
      controls.append(
        el("span", "subtle", "Skipped — not part of this summary"),
        reopen,
      );
      row.append(controls);
    } else if (decisionsById.has(event.id)) {
      const decision = decisionsById.get(event.id);
      const select = document.createElement("select");
      select.disabled = !state.csrf;
      select.dataset.evidenceId = event.id;
      select.dataset.savedDisposition = decision?.disposition || "include";
      select.setAttribute(
        "aria-label",
        `Evidence decision: ${event.message.slice(0, 80)}`,
      );
      for (const [value, label] of [
        ["include", "Include"],
        ["omit", "Omit"],
      ]) {
        const option = document.createElement("option");
        option.value = value;
        option.textContent = label;
        select.append(option);
      }
      if (
        decision?.disposition &&
        !["include", "omit"].includes(decision.disposition)
      ) {
        const option = document.createElement("option");
        option.value = decision.disposition;
        option.textContent = `${decision.disposition.replaceAll("_", " ")} (saved)`;
        select.append(option);
      }
      select.value = decision?.disposition || "include";
      const apply = action(
        "Update",
        () => decideEvidence(event.id, select.value),
        { disabled: true },
      );
      select.addEventListener("change", () => {
        apply.disabled =
          !state.csrf || select.value === select.dataset.savedDisposition;
        refreshEvidenceToolbar();
      });
      controls.append(select, apply);
      row.append(controls);
    } else if (state.data.current_revision) {
      const defer = action("Skip", () => toggleLateEvidence(event.id, false), {
        disabled: !state.csrf,
      });
      controls.append(el("span", "subtle", "New since this summary"), defer);
      row.append(controls);
    }
    if (isLifecycleSignal(event)) signals.append(row);
    else groupFor(event).body.append(row);
  }
  for (const group of [...groups.values()].sort(compareGroups))
    root.append(group.node);
  if (signalCount) root.append(signals);
  refreshEvidenceToolbar();
  filterActivity();
}

async function removeMetadataCorrection(eventId, field) {
  try {
    await api(
      `/api/v2/daily/${encodeURIComponent(state.date)}/evidence/${encodeURIComponent(eventId)}/metadata`,
      {
        method: "DELETE",
        body: JSON.stringify({ field }),
      },
    );
    await loadDay();
    notice(
      `Correction to ${field.replaceAll("_", " ")} removed; received evidence is unchanged.`,
    );
  } catch (error) {
    notice(error.message, true);
  }
}

function activityRows() {
  return [...document.querySelectorAll("#evidence .evidence-item")].filter(
    (row) => !row.hidden,
  );
}

function filterActivity() {
  const query = $("activity-search").value.trim().toLowerCase();
  for (const row of document.querySelectorAll("#evidence .evidence-item")) {
    row.hidden = !row.dataset.activitySearch.includes(query);
    row.removeAttribute("aria-current");
  }
  const rows = activityRows();
  updateGroupCounts();
  const signals = document.querySelector("#evidence .signal-group");
  if (query)
    for (const body of document.querySelectorAll(
      "#evidence .evidence-group-body[hidden]",
    ))
      if (body.querySelector(".evidence-item:not([hidden])")) {
        body.hidden = false;
        body
          .closest(".evidence-group")
          .querySelector(".evidence-group-toggle")
          .setAttribute("aria-expanded", "true");
      }
  if (signals && query)
    signals.open = [...signals.querySelectorAll(".evidence-item")].some(
      (row) => !row.hidden,
    );
  $("activity-position").textContent = `${rows.length} matching items`;
  $("activity-empty").hidden = rows.length > 0 || !query;
  $("activity-previous").disabled = !rows.length;
  $("activity-next").disabled = !rows.length;
  $("evidence").scrollTop = 0;
}

function moveActivity(direction) {
  const rows = activityRows();
  if (!rows.length) return;
  const current = rows.findIndex(
    (row) => row.getAttribute("aria-current") === "true",
  );
  const index =
    current < 0
      ? direction > 0
        ? 0
        : rows.length - 1
      : Math.max(0, Math.min(rows.length - 1, current + direction));
  rows.forEach((row) => row.removeAttribute("aria-current"));
  const row = rows[index];
  const group = row.closest("details.signal-group");
  if (group) group.open = true;
  const space = row.closest(".evidence-group");
  if (space && row.closest(".evidence-group-body").hidden)
    space.querySelector(".evidence-group-toggle").click();
  row.setAttribute("aria-current", "true");
  const panel = $("evidence");
  panel.scrollTop +=
    row.getBoundingClientRect().top - panel.getBoundingClientRect().top - 5;
  row.focus({ preventScroll: true });
  $("activity-position").textContent = `Item ${index + 1} of ${rows.length}`;
}

function evidenceDecisionSelects() {
  return [...document.querySelectorAll("#evidence select[data-evidence-id]")];
}

function refreshEvidenceToolbar() {
  const status = document.querySelector("[data-evidence-pending]");
  const apply = document.querySelector("[data-apply-all-evidence]");
  if (!status || !apply) return;
  const pending = evidenceDecisionSelects().filter(
    (select) => select.value !== select.dataset.savedDisposition,
  ).length;
  status.textContent = pending
    ? `${pending} change${pending === 1 ? "" : "s"} will be used when saving`
    : "All activity is included unless you omit it. No item-by-item review required.";
  apply.disabled = !state.csrf || state.saving || pending === 0;
}

function stageAllEvidence(disposition) {
  for (const select of evidenceDecisionSelects()) {
    select.value = disposition;
    select.dispatchEvent(new Event("change"));
  }
  refreshEvidenceToolbar();
}

async function saveEvidenceChanges() {
  const decisions = evidenceDecisionSelects()
    .filter((select) => select.value !== select.dataset.savedDisposition)
    .map((select) => ({
      event_id: select.dataset.evidenceId,
      disposition: select.value,
    }));
  if (!decisions.length) return 0;
  await api(`/api/v2/daily/${state.date}/evidence`, {
    method: "PUT",
    body: JSON.stringify({
      expected_revision_id: state.data.current_revision.id,
      decisions,
    }),
  });
  await loadDay();
  return decisions.length;
}

async function applyAllEvidence() {
  state.saving = true;
  refreshEvidenceToolbar();
  try {
    const count = await saveEvidenceChanges();
    if (count)
      notice(`Applied ${count} evidence decision${count === 1 ? "" : "s"}.`);
  } catch (error) {
    notice(error.message, true);
  } finally {
    state.saving = false;
    refreshEvidenceToolbar();
    renderDaily();
  }
}

async function decideEvidence(eventId, disposition) {
  if (!disposition) return reopenEvidence(eventId);
  try {
    await api(
      `/api/v2/daily/${state.date}/evidence/${encodeURIComponent(eventId)}`,
      {
        method: "PUT",
        body: JSON.stringify({
          expected_revision_id: state.data.current_revision.id,
          disposition,
        }),
      },
    );
    await loadDay();
  } catch (error) {
    notice(error.message, true);
  }
}

async function reopenEvidence(eventId) {
  try {
    await api(
      `/api/v2/daily/${state.date}/evidence/${encodeURIComponent(eventId)}`,
      {
        method: "DELETE",
        body: JSON.stringify({
          expected_revision_id: state.data.current_revision.id,
        }),
      },
    );
    await loadDay();
  } catch (error) {
    notice(error.message, true);
  }
}

async function toggleLateEvidence(eventId, reopen) {
  try {
    await api(
      `/api/v2/daily/${state.date}/late-evidence/${encodeURIComponent(eventId)}`,
      {
        method: reopen ? "DELETE" : "POST",
        body: JSON.stringify({
          expected_revision_id: state.data.current_revision.id,
        }),
      },
    );
    await loadDay();
    notice(
      reopen
        ? "Update brought back. Review it to add it to the summary."
        : "Update skipped. The summary stays as it is and can be saved.",
    );
  } catch (error) {
    notice(error.message, true);
  }
}

// Generation and comparison commands. These never Apply Markdown automatically.
async function generate(referenceMode, contextAdjustments, retry = false) {
  if (state.saving) return;
  if (hasPendingChanges()) {
    notice(
      "Save or cancel your pending edits and choices before preparing a new draft.",
      true,
    );
    return;
  }
  const withoutReferences = referenceMode === "none";
  const editedWithNewEvidence =
    state.data?.current_revision?.origin === "structured_edit";
  if (
    editedWithNewEvidence &&
    !confirm(
      "Regenerating will replace your structured edits with a new draft. Continue?",
    )
  )
    return;
  const date = state.date;
  state.retryError = null;
  state.saving = true;
  render();
  notice("");
  $("generation-status").hidden = false;
  $("generation-message").textContent = "Starting…";
  try {
    const result = await api(`/api/v2/daily/${date}/generate`, {
      method: "POST",
      body: JSON.stringify({
        replace_edited: editedWithNewEvidence,
        ...generationModels.requestSelection({
          retry,
          preserveRevision: Boolean(contextAdjustments),
        }),
        ...(withoutReferences ? { reference_mode: "none" } : {}),
        ...(contextAdjustments || {}),
      }),
    });
    if (state.date !== date) return;
    if (result.attempt) {
      generationModels.started(date, result.attempt);
      state.data.generation_attempt = result.attempt;
      state.overview.active_generation = result.attempt;
      renderGeneration();
    }
    await loadDay();
    if (!result.attempt) notice("Draft ready. Review it before saving.");
  } catch (error) {
    if (state.date === date) {
      state.retryError = {
        date,
        message: `New attempt could not start: ${error.message}`,
      };
    }
  } finally {
    state.saving = false;
    if (state.data) render();
  }
}

async function regenerateWithContext() {
  if (!contextDraftChanged()) return;
  const replacesEdits =
    state.data?.current_revision?.origin === "structured_edit";
  if (
    replacesEdits &&
    !confirm(
      "Regenerating with these context choices will replace your structured edits with a new candidate. Continue?",
    )
  )
    return;
  const context_exclusions = [...state.contextDraft.excluded].map((key) => {
    const [workstream_id, note_path] = JSON.parse(key);
    return { workstream_id, note_path };
  });
  state.saving = true;
  render();
  notice("");
  try {
    const result = await api(`/api/v2/daily/${state.date}/generate`, {
      method: "POST",
      body: JSON.stringify({
        replace_edited: replacesEdits,
        ...generationModels.requestSelection({ preserveRevision: true }),
        expected_revision_id: state.contextDraft.revisionId,
        context_exclusions,
      }),
    });
    if (result.attempt) generationModels.started(state.date, result.attempt);
    await loadDay();
  } catch (error) {
    notice(error.message, true);
  } finally {
    state.saving = false;
    if (state.data) render();
  }
}

function resetComparisonDialog() {
  state.comparison = null;
  state.comparisonDecision = null;
  $("comparison-form").reset();
  $("comparison-note").value = "";
  $("comparison-progress").textContent =
    "Creating two private comparison drafts…";
  $("comparison-progress").className = "notice";
  $("comparison-progress").hidden = false;
  $("comparison-arms").hidden = true;
  $("comparison-form").hidden = true;
  $("comparison-result").hidden = true;
  $("comparison-finished-actions").hidden = true;
  $("comparison-retry-actions").hidden = true;
}

function comparisonArm(id) {
  return (state.comparison?.arms || []).find(
    (arm) => String(arm.id || arm.label || "").toLowerCase() === id,
  );
}

function renderComparison() {
  const a = comparisonArm("a");
  const b = comparisonArm("b");
  if (!state.comparison?.id || !a || !b)
    throw new Error("The comparison response is incomplete.");
  $("draft-a-preview").textContent =
    a.preview_markdown || "No preview was returned.";
  $("draft-b-preview").textContent =
    b.preview_markdown || "No preview was returned.";
  $("comparison-progress").hidden = true;
  $("comparison-arms").hidden = false;
  $("comparison-form").hidden = false;
  $("comparison-form").querySelector("input").focus();
}

async function startComparison() {
  if (!contextComparisonEligible()) return;
  const revisionId = state.data.current_revision.id;
  resetComparisonDialog();
  state.comparisonRevisionId = revisionId;
  if (!$("comparison-dialog").open) openDialog($("comparison-dialog"));
  $("compare-context").disabled = true;
  try {
    const result = await api(
      `/api/v2/daily/${state.date}/context-comparisons`,
      {
        method: "POST",
        body: JSON.stringify({
          expected_revision_id: revisionId,
          ...generationModels.requestSelection({
            preserveRevision: true,
            includeMode: false,
          }),
        }),
      },
    );
    state.comparison = result.comparison || result;
    renderComparison();
  } catch (error) {
    $("comparison-progress").textContent =
      `Comparison could not be created: ${error.message}`;
    $("comparison-progress").className = "notice error";
    $("comparison-retry-actions").hidden = false;
  } finally {
    $("compare-context").disabled = false;
  }
}

function comparisonAssignment(result) {
  return (
    result.assignment ||
    result.arm_assignment ||
    state.comparison?.assignment ||
    {}
  );
}

async function submitComparison(event) {
  event.preventDefault();
  if (!state.comparison || !$("comparison-form").reportValidity()) return;
  const form = new FormData($("comparison-form"));
  const body = {
    expected_revision_id: state.comparisonRevisionId,
    usefulness: form.get("usefulness"),
    less_editing: form.get("less_editing"),
    continue_with: form.get("continue_with"),
    note: $("comparison-note").value.trim(),
  };
  $("save-comparison").disabled = true;
  $("comparison-result").hidden = true;
  try {
    const result = await api(
      `/api/v2/daily/${state.date}/context-comparisons/${encodeURIComponent(state.comparison.id)}/decision`,
      { method: "POST", body: JSON.stringify(body) },
    );
    state.comparisonDecision = result;
    const assignment = comparisonAssignment(result);
    const withContext = ["a", "b"].find(
      (id) =>
        assignment[id] === "with_context" || assignment[id] === "knowledge",
    );
    const withoutContext = ["a", "b"].find(
      (id) =>
        assignment[id] === "without_context" ||
        assignment[id] === "no_knowledge",
    );
    const reveal =
      withContext && withoutContext
        ? `Draft ${withContext.toUpperCase()} used Knowledge; Draft ${withoutContext.toUpperCase()} did not. `
        : "";
    $("comparison-result").textContent =
      `${reveal}Draft ${String(body.continue_with).toUpperCase()} is now your current candidate.`;
    $("comparison-result").className = "notice";
    $("comparison-result").hidden = false;
    $("comparison-form").hidden = true;
    $("comparison-finished-actions").hidden = false;
    await loadDay();
  } catch (error) {
    $("comparison-result").textContent =
      `Your choice could not be saved: ${error.message}`;
    $("comparison-result").className = "notice error";
    $("comparison-result").hidden = false;
  } finally {
    $("save-comparison").disabled = false;
  }
}

function closeComparison() {
  if ($("comparison-dialog").open) closeDialog($("comparison-dialog"));
  if (state.comparisonDecision)
    notice("Comparison saved. Review the selected candidate before Apply.");
}

// Saving a revision is separate from reviewing and applying its Markdown block.
async function saveCandidate() {
  const content = structuredClone(state.data.current_revision.content);
  document
    .querySelectorAll("#candidate .title-input")
    .forEach((input, index) => {
      content.workstreams[index].title = input.value;
    });
  document
    .querySelectorAll("#candidate textarea[data-workstream]")
    .forEach((input) => {
      const fact =
        content.workstreams[Number(input.dataset.workstream)][
          input.dataset.field
        ][Number(input.dataset.fact)];
      if (fact.text.replace(/\r\n?/g, "\n") !== input.value) {
        fact.text = input.value;
        delete fact.source_clauses;
      }
    });
  const recap = readRecapEditor();
  if (recap) content.recap = recap;
  else delete content.recap;
  try {
    await api(`/api/v2/daily/${state.date}/candidate`, {
      method: "PUT",
      body: JSON.stringify({
        expected_revision_id: state.data.current_revision.id,
        content,
      }),
    });
    state.editingDraft = false;
    await loadDay();
    notice("Edits saved as a new revision.");
  } catch (error) {
    notice(error.message, true);
  }
}

// New updates since the summary: choose which to add (rebuild, then review
// before/after) and which to skip. Owner notes never appear here.
function newUpdates(data = state.data) {
  const ids = new Set(data?.new_event_ids || []);
  return (data?.automated_evidence?.events || []).filter((event) =>
    ids.has(event.id),
  );
}

function updatesLabel(count) {
  return `${count} new update${count === 1 ? "" : "s"}`;
}

function pendingUpdateChoice(data = state.data) {
  return (
    Boolean(data?.current_revision) &&
    data.day?.review_status !== "dismissed" &&
    (newUpdates(data).length > 0 ||
      data.candidate_freshness === "update_available")
  );
}

function openDayUpdates(date) {
  if (date === state.date && state.data && !state.loadingDay) {
    if (pendingUpdateChoice()) openUpdates();
    else $("draft-card").scrollIntoView({ block: "start" });
    return;
  }
  state.openUpdatesFor = date;
  selectDay(date);
}

function updateTime(event) {
  const time = new Date(event.timestamp).toLocaleTimeString(undefined, {
    hour: "2-digit",
    minute: "2-digit",
  });
  const who = String(event.source || "").split("/")[0];
  return `${time} ${who}`.trim();
}

function openUpdates() {
  if (!pendingUpdateChoice()) return;
  if (hasPendingChanges()) {
    notice(
      "Save or cancel your pending edits before updating the summary.",
      true,
    );
    return;
  }
  const updates = newUpdates();
  const day = new Date(`${state.date}T12:00:00`).toLocaleDateString(undefined, {
    weekday: "short",
    month: "short",
    day: "numeric",
  });
  $("updates-title").textContent = `Update ${day}`;
  $("updates-intro").textContent = updates.length
    ? `${updates.length === 1 ? "1 update" : `${updates.length} updates`} arrived after this summary was saved. Ticked ones go into the summary; unticked ones are skipped.`
    : "Your notes changed since this summary. Update it to include them.";
  const list = $("updates-list");
  list.replaceChildren();
  for (const event of updates) {
    const row = el("label", "updates-row");
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = true;
    box.value = event.id;
    box.addEventListener("change", renderUpdateChoice);
    row.append(
      box,
      el("span", "updates-meta", updateTime(event)),
      el("span", "updates-text", event.message || ""),
    );
    list.append(row);
  }
  list.hidden = !updates.length;
  $("updates-skip-all").hidden = !updates.length;
  $("updates-edit-warning").hidden =
    state.data.current_revision?.origin !== "structured_edit";
  $("updates-step").hidden = !settings.syncOn;
  $("updates-status").textContent = "";
  renderUpdateChoice();
  openDialog($("updates-dialog"));
}

function updateChoice() {
  const boxes = [...$("updates-list").querySelectorAll("input")];
  return {
    include: boxes.filter((box) => box.checked).map((box) => box.value),
    skip: boxes.filter((box) => !box.checked).map((box) => box.value),
  };
}

function renderUpdateChoice() {
  const { include, skip } = updateChoice();
  const notesOnly = !include.length && !skip.length;
  const busy = state.saving || Boolean(state.updateFlow);
  $("updates-confirm").textContent = notesOnly
    ? "Update summary"
    : include.length
      ? `Update summary with ${include.length}`
      : skip.length === 1
        ? "Skip this update"
        : "Skip these updates";
  $("updates-confirm").disabled = !state.csrf || busy;
  $("updates-skip-all").disabled = !state.csrf || busy;
}

async function skipUpdates(ids) {
  const revisionId = state.data.current_revision.id;
  await api(`/api/v2/daily/${state.date}/late-evidence`, {
    method: "POST",
    body: JSON.stringify({ expected_revision_id: revisionId, event_ids: ids }),
  });
  return { date: state.date, revisionId, ids };
}

async function finishSkip(skipped) {
  closeDialog($("updates-dialog"), true);
  await loadDay();
  const count = skipped.ids.length;
  noticeWithUndo(
    `${count === 1 ? "1 update" : `${count} updates`} skipped. Your summary is unchanged.`,
    () => undoSkip(skipped),
  );
}

function noticeWithUndo(message, undo) {
  notice(message);
  const button = el("button", "notice-action", "Undo");
  button.type = "button";
  button.addEventListener("click", undo, { once: true });
  $("notice").append(button);
}

async function undoSkip(skipped) {
  try {
    await api(`/api/v2/daily/${skipped.date}/late-evidence`, {
      method: "DELETE",
      body: JSON.stringify({
        expected_revision_id: skipped.revisionId,
        event_ids: skipped.ids,
      }),
    });
    if (state.date === skipped.date) await loadDay();
    notice("Skipped updates are back.");
  } catch (error) {
    notice(error.message, true);
  }
}

async function skipAllUpdates() {
  const ids = newUpdates().map((event) => event.id);
  if (!ids.length) return;
  await runUpdateStep(async () => finishSkip(await skipUpdates(ids)));
}

async function confirmUpdates() {
  const { include, skip } = updateChoice();
  await runUpdateStep(async () => {
    const skipped = skip.length ? await skipUpdates(skip) : null;
    const notesChanged =
      state.data.candidate_freshness === "update_available" &&
      !newUpdates().length;
    if (!include.length && !notesChanged && skipped) {
      await finishSkip(skipped);
      return;
    }
    if (skipped) await loadDay();
    // Rebuild the draft with the ticked updates, then show before/after.
    state.updateFlow = {
      date: state.date,
      previousRevisionId: state.data.current_revision?.id,
      priorAttemptId: state.data.generation_attempt?.id || null,
      previousMarkdown: state.data.preview_markdown || "",
    };
    $("updates-status").textContent = "Updating the summary…";
    // generate() owns state.saving from here; updateFlow keeps buttons busy.
    state.saving = false;
    renderUpdateChoice();
    await generate();
  });
  continueUpdateFlow();
}

async function runUpdateStep(step) {
  $("updates-status").textContent = "";
  state.saving = true;
  renderUpdateChoice();
  try {
    await step();
  } catch (error) {
    state.updateFlow = null;
    $("updates-status").textContent = error.message;
  } finally {
    state.saving = false;
    renderUpdateChoice();
  }
}

function failUpdateFlow(message) {
  state.updateFlow = null;
  $("updates-status").textContent =
    message ||
    "The summary could not be updated. Your saved summary is unchanged.";
  renderUpdateChoice();
}

// Called on every render: once the rebuilt draft is in, move to step 2.
function continueUpdateFlow() {
  const flow = state.updateFlow;
  if (!flow || state.saving) return;
  if (flow.date !== state.date) {
    state.updateFlow = null;
    return;
  }
  if (state.retryError) {
    failUpdateFlow(state.retryError.message);
    return;
  }
  const attempt = state.data?.generation_attempt;
  if (activeAttempt()) return;
  if (state.data?.current_revision?.id === flow.previousRevisionId) {
    const ended =
      attempt &&
      attempt.id !== flow.priorAttemptId &&
      attempt.state !== "succeeded";
    if (ended) failUpdateFlow();
    return;
  }
  state.updateFlow = null;
  closeDialog($("updates-dialog"), true);
  state.rebuildComparison = {
    identity: savedIdentity(),
    before: flow.previousMarkdown,
    after: state.data.preview_markdown || "",
  };
  showRebuildComparison();
}

async function reviewApply(options = {}) {
  if (state.saving) return;
  const operation = state.data?.apply_status;
  if (
    operation &&
    operation.state !== "finalized" &&
    operation.can_preview_again !== true
  ) {
    notice("Apply must be verified before a fresh preview is available.", true);
    return;
  }
  if (state.rebuildComparison) {
    showRebuildComparison();
    return;
  }
  if (!options.afterUpdate && pendingUpdateChoice()) {
    openUpdates();
    return;
  }
  if (
    state.editingDraft ||
    !$("save-candidate").hidden ||
    contextDraftChanged()
  ) {
    notice("Save or cancel your pending edits before reviewing Apply.", true);
    return;
  }
  state.saving = true;
  $("review-apply").disabled = true;
  try {
    const startingDate = state.date;
    await saveEvidenceChanges();
    if (state.date !== startingDate) return;
    const identity = savedIdentity();
    const preview = await api(`/api/v2/daily/${identity.date}/apply-preview`);
    if (!sameIdentity(identity) || hasPendingChanges()) return;
    const fresh = await api(`/api/v2/daily/${identity.date}`);
    if (!sameIdentity(identity) || hasPendingChanges()) return;
    if (
      preview.revision_id !== identity.id ||
      (preview.review_projection_hash &&
        preview.review_projection_hash !== identity.projection) ||
      (identity.hash && preview.revision_content_hash !== identity.hash) ||
      fresh.current_revision?.id !== identity.id ||
      fresh.review_projection_hash !== identity.projection
    ) {
      await loadDay();
      notice(
        "The saved summary or evidence changed. Inspect it again before Apply.",
        true,
      );
      return;
    }
    state.applyPreview = { ...preview, date: identity.date };
    $("apply-review-consequence").textContent =
      `Confirm Apply writes only this day’s managed block and marks revision ${state.data.current_revision.revision_number} reviewed. It becomes preferred on the time report; hours, attribution and manual description overrides are preserved.`;
    $("apply-target").textContent =
      `Destination: ${state.applyPreview.destination_path}${state.applyPreview.will_create_note ? " · new note" : ""}`;
    const { previous_block, next_block, block_id } = state.applyPreview;
    $("apply-before").textContent = previous_block
      ? readableManagedBlock(previous_block, block_id)
      : "(No managed block yet)";
    $("apply-after").textContent = readableManagedBlock(next_block, block_id);
    $("apply-before-raw").textContent =
      previous_block || "(No managed block yet)";
    $("apply-after-raw").textContent = next_block;
    $("apply-technical-details").open = false;
    $("apply-step").hidden = !options.afterUpdate;
    renderRecapCoverage(
      $("apply-recap-coverage"),
      state.data.recap_coverage,
      state.data.automated_evidence?.events || [],
      {
        active: Boolean(state.data.current_revision?.content?.recap),
        compact: "apply",
      },
    );
    openDialog($("apply-dialog"));
  } catch (error) {
    notice(error.message, true);
  } finally {
    state.saving = false;
    const operation = state.data?.apply_status;
    $("review-apply").disabled =
      !state.csrf ||
      Boolean(
        operation &&
        operation.state !== "finalized" &&
        operation.can_preview_again !== true,
      );
  }
}

async function confirmApply() {
  if (!state.applyPreview) return;
  const preview = state.applyPreview;
  $("confirm-apply").disabled = true;
  try {
    const result = await api(`/api/v2/daily/${preview.date}/apply`, {
      method: "POST",
      body: JSON.stringify({
        expected_revision_id: preview.revision_id,
        expected_revision_content_hash: preview.revision_content_hash,
        expected_review_projection_hash: preview.review_projection_hash,
        destination_path: preview.destination_path,
        expected_old_block_hash: preview.expected_old_block_hash,
        intended_new_block_hash: preview.intended_new_block_hash,
        expected_target_exists: preview.expected_target_exists,
        expected_original_content_hash: preview.expected_original_content_hash,
        expected_updated_content_hash: preview.updated_content_hash,
      }),
    });
    if (state.date !== preview.date) return;
    closeDialog($("apply-dialog"));
    await loadDay();
    notice(
      `${result.idempotent ? "Already applied" : "Applied"} to ${result.destination_path}.`,
    );
  } catch (error) {
    if (
      error.status === 409 &&
      state.date === preview.date &&
      !hasPendingChanges()
    ) {
      closeDialog($("apply-dialog"));
      await loadDay();
    }
    notice(error.message, true);
  } finally {
    $("confirm-apply").disabled = false;
  }
}

async function retryApply() {
  const operation = state.data?.apply_status;
  if (!operation) return;
  $("retry-apply").disabled = true;
  try {
    const result = await api(
      `/api/v2/daily/${state.date}/apply/${encodeURIComponent(operation.id)}/retry`,
      { method: "POST", body: "{}" },
    );
    await loadDay();
    const next = result.operation.state;
    notice(
      next === "finalized"
        ? "Apply verified and finalized."
        : next === "reconciliation_required"
          ? "The destination differs from the approved state. Nothing was overwritten; review the details before trying a new Apply."
          : `Apply is ${next}.`,
      next !== "finalized",
    );
  } catch (error) {
    await loadDay();
    notice(error.message, true);
  }
}

async function toggleDismiss() {
  const dismissed = state.data?.day?.review_status === "dismissed";
  const action = dismissed ? "reopen" : "dismiss";
  if (
    !dismissed &&
    !confirm(
      "Dismiss this exact candidate? It will leave the review queue without writing or deleting anything.",
    )
  )
    return;
  try {
    const result = await api(`/api/v2/daily/${state.date}/dismiss`, {
      method: dismissed ? "DELETE" : "POST",
      body: JSON.stringify({
        expected_revision_id: state.data.current_revision.id,
      }),
    });
    await loadDay();
    const expired = result.expired_evidence_count
      ? ` ${result.expired_evidence_count} source event(s) have expired; the surviving summary is not the raw evidence.`
      : "";
    notice(
      dismissed
        ? `Day reopened.${expired}`
        : "Day dismissed. Nothing was written or deleted.",
    );
  } catch (error) {
    notice(error.message, true);
  }
}

let refreshTimer;

let refreshDelay = 2000;

function runningAttempt(attempt) {
  return attempt && ["running", "queued"].includes(attempt.state);
}

function activeAttempt() {
  return (
    state.overview?.active_generation ||
    (runningAttempt(state.data?.generation_attempt)
      ? state.data.generation_attempt
      : null)
  );
}

function hasPendingChanges() {
  return (
    state.editingDraft ||
    !$("save-candidate").hidden ||
    contextDraftChanged() ||
    evidenceDecisionSelects().some(
      (input) =>
        input.dataset.userChanged &&
        input.value !== input.dataset.savedDisposition,
    )
  );
}

// An AI summary of start/stop pings alone is thin and spends a model call, so
// say so first and offer the activity list instead.
function requestDraft() {
  const events = state.data?.automated_evidence?.events || [];
  const signalsOnly =
    $("generation-preparation-mode").value === "semantic" &&
    events.length > 0 &&
    events.every(isLifecycleSignal);
  if (signalsOnly && state.precheckDate !== state.date) {
    state.precheckDate = state.date;
    renderGeneration();
    $("signal-precheck-record").focus();
    return;
  }
  state.precheckDate = null;
  generate();
}

async function useActivityRecord() {
  if (state.saving || hasPendingChanges()) return;
  state.saving = true;
  render();
  try {
    await api(`/api/v2/daily/${state.date}/activity-record`, {
      method: "POST",
    });
    state.retryError = null;
    await loadDay();
    notice(
      "Activity record ready. Review and save when ready; nothing has been written to your note.",
    );
  } catch (error) {
    notice(`Could not create an activity record: ${error.message}`, true);
  } finally {
    state.saving = false;
    if (state.data) render();
  }
}

function renderCandidate(content) {
  renderCandidateEditor(content);
  $("candidate").closest("section.card").querySelector("h2").textContent =
    content?.schema_version === 2
      ? "Activity record · not AI-summarized"
      : "Daily draft";
  $("candidate").hidden = Boolean(content) && !state.editingDraft;
  const root = $("readable-draft");
  root.replaceChildren();
  root.hidden = !content || Boolean(state.editingDraft);
  $("edit-draft").hidden = !content;
  $("edit-draft").textContent = state.editingDraft
    ? "Cancel editing"
    : "Edit draft";
  $("edit-draft").disabled = !state.csrf;
  if (!content) return;
  if (!content.workstreams.length)
    root.append(el("p", "subtle", "Your draft contains your notes above."));
  const excluded = new Set(
    (state.data.current_snapshot_evidence || [])
      .filter((item) =>
        ["omit", "duplicate_of", "superseded_by"].includes(item.disposition),
      )
      .map((item) => item.event_id),
  );
  let supportingRoot = root;
  if (content.recap) {
    renderRecapView(
      root,
      content.recap,
      excluded,
      state.data.automated_evidence?.events || [],
      content.workstreams,
    );
    supportingRoot = el("details", "supporting-activity");
    supportingRoot.append(
      el("summary", "", "Supporting activity and source reports"),
      el(
        "p",
        "subtle",
        "These detailed reports support the recap. Only the short recap is copied or saved to your note.",
      ),
    );
    root.append(supportingRoot);
  }
  if (content.schema_version === 2) {
    for (const workstream of content.workstreams) {
      const entries = (workstream.activity || [])
        .map((entry) => reviewedFactText(entry, excluded))
        .filter((text) => text !== null);
      if (!entries.length) continue;
      const group = document.createElement("details");
      group.className = "workstream";
      group.dataset.historyGroup = workstream.id;
      group.append(
        el(
          "summary",
          "",
          `${workstream.title} · ${entries.length} activit${entries.length === 1 ? "y" : "ies"}`,
        ),
      );
      for (const entry of entries)
        group.append(el("p", "evidence-message", entry));
      root.append(group);
    }
    const attempt = state.data.generation_attempt;
    if (attempt?.error) {
      const details = document.createElement("details");
      details.className = "diagnostics";
      details.append(
        el("summary", "", "Previous AI attempt"),
        el(
          "p",
          "",
          `${attempt.finished_at ? new Date(attempt.finished_at).toLocaleString() + " · " : ""}${attempt.error}`,
        ),
      );
      root.append(details);
    }
    return;
  }
  for (const workstream of content.workstreams) {
    const section = el("section", "workstream");
    section.dataset.historyGroup = workstream.id;
    section.append(el("h3", "", workstream.title));
    let count = 0;
    for (const [key, label] of Object.entries(fieldLabels)) {
      const facts = (workstream[key] || [])
        .map((fact) => reviewedFactText(fact, excluded))
        .filter((text) => text !== null);
      if (!facts.length) continue;
      count += facts.length;
      section.append(el("strong", "", label));
      const list = document.createElement("ul");
      for (const text of facts) list.append(el("li", "", text));
      section.append(list);
    }
    const reports = (workstream.reported_history || [])
      .map((report) => ({
        label: fieldLabels[report.original_field],
        text: reviewedFactText(report.fact, excluded),
      }))
      .filter((report) => report.label && report.text !== null);
    if (reports.length) {
      const details = document.createElement("details");
      details.append(el("summary", "", `Source reports · ${reports.length}`));
      details.append(
        el(
          "p",
          "subtle",
          "Historical reports from the cited activity. Earlier follow-ups are reports at that time, not current actions. Only the highlights are copied or saved to your note.",
        ),
      );
      const list = document.createElement("ul");
      for (const report of reports)
        list.append(el("li", "", `${report.label}: ${report.text}`));
      details.append(list);
      section.append(details);
    }
    if (!count && !reports.length) continue;
    for (const link of workstream.canonical_links || [])
      section.append(el("p", "subtle", `Reference: ${link}`));
    if (!workstream.canonical_links?.length)
      section.append(
        action(
          "Add a reference note",
          () => referenceNotes.linkWorkstream(workstream),
          {
            disabled: !state.csrf,
          },
        ),
      );
    supportingRoot.append(section);
  }
  if (content.open_questions?.length) {
    supportingRoot.append(el("h3", "", "Open questions"));
    const list = document.createElement("ul");
    list.dataset.historyGroup = "";
    for (const question of content.open_questions)
      list.append(el("li", "", question));
    supportingRoot.append(list);
  }
}

function renderGeneration() {
  generationModels.renderDaily();
  $("signal-precheck").hidden = state.precheckDate !== state.date;
  $("signal-precheck-record").disabled = !state.csrf || state.saving;
  $("signal-precheck-continue").disabled = !state.csrf || state.saving;
  const applied = state.data?.day?.review_status === "applied";
  if (applied || (state.data?.current_revision_reviewed && !activeAttempt())) {
    $("generation-status").hidden = true;
    $("reference-recovery").hidden = true;
    document.querySelector("#draft-card .draft-start").hidden = false;
    return;
  }
  const active = activeAttempt();
  const attempt = active || state.data?.generation_attempt;
  const legacyFailure =
    !attempt && state.data?.day?.generation_status === "failed";
  $("generation-status").hidden = !attempt && !legacyFailure;
  $("retry-generation").hidden =
    !!active ||
    !(
      legacyFailure ||
      ["failed", "timed_out", "interrupted", "canceled"].includes(
        attempt?.state,
      )
    );
  $("retry-generation").disabled = !state.csrf || state.saving;
  if (legacyFailure)
    $("generation-message").textContent =
      "The last attempt didn't finish. Your notes, activity and earlier draft are unchanged.";
  $("cancel-generation").hidden = !runningAttempt(attempt);
  $("cancel-generation").disabled = !state.csrf;
  $("view-generation").hidden = !active || active.local_date === state.date;
  const failedState =
    !active &&
    (legacyFailure ||
      ["failed", "timed_out", "interrupted"].includes(attempt?.state));
  $("generation-status").classList.toggle("error", failedState);
  $("generation-status").setAttribute("role", failedState ? "alert" : "status");
  $("generation-heading").hidden = !failedState;
  // The failure card carries its own actions; one "Try again" is enough.
  document.querySelector("#draft-card .draft-start").hidden =
    failedState && !state.data?.current_revision;
  $("generation-heading").textContent = "Couldn't write a summary this time.";
  if (failedState && attempt?.id && state.focusedFailure !== attempt.id) {
    state.focusedFailure = attempt.id;
    requestAnimationFrame(() => $("generation-heading").focus());
  }
  $("generation-error").hidden = !failedState && !attempt?.error;
  $("generation-error-text").textContent = failureDetails(attempt);
  $("generation-repair-settings").hidden = !attempt?.error && !state.retryError;
  renderAttemptMessage(attempt);
  const needsReferenceRecovery =
    !active &&
    (state.data?.generation_attempt?.recovery_actions?.includes(
      "retry_without_references",
    ) ||
      state.contextDetails?.status === "invalid");
  $("reference-recovery").hidden = !needsReferenceRecovery;
  $("reference-recovery-detail").textContent =
    attempt?.failure_code === "reference_context_invalid" && attempt.error
      ? attempt.error
      : "Some saved links or notes may be unavailable. Review your links and source folders, then retry. Your notes and activity are safe.";
  $("retry-without-references").disabled =
    !state.csrf || state.saving || Boolean(active);
  renderReferenceRecoveryChoices();
  $("revision-reference-mode").hidden =
    !state.data?.current_revision ||
    state.data?.revision_reference_mode !== "none";
  $("generate").disabled =
    !state.csrf ||
    state.saving ||
    Boolean(active) ||
    isEmptyDay() ||
    state.data?.day?.review_status === "dismissed";
  $("generate").textContent = active
    ? "Preparing draft…"
    : state.data?.current_revision
      ? "Regenerate"
      : "Create draft";
  if (active) {
    $("regenerate-context").disabled = true;
    $("compare-context").disabled = true;
  }
  let retryError = $("generation-retry-error");
  if (!retryError) {
    retryError = el("p", "");
    retryError.id = "generation-retry-error";
    retryError.setAttribute("role", "alert");
    $("generation-status").append(retryError);
  }
  retryError.hidden = state.retryError?.date !== state.date;
  if (!retryError.hidden) {
    retryError.textContent = state.retryError.message;
    $("generation-status").hidden = false;
  }
  let activityAction = $("use-activity-record");
  if (!activityAction) {
    activityAction = action("Use activity list", useActivityRecord, {
      primary: true,
    });
    activityAction.id = "use-activity-record";
    $("retry-generation").before(activityAction);
  }
  activityAction.hidden =
    !!active ||
    !!state.data?.current_revision ||
    !(
      legacyFailure ||
      ["failed", "timed_out", "interrupted"].includes(attempt?.state) ||
      state.retryError?.date === state.date
    );
  activityAction.disabled = !state.csrf || state.saving;
  if (state.data?.current_revision?.content?.schema_version === 2 && !active) {
    const older =
      !attempt?.started_at ||
      !state.data.current_revision.created_at ||
      Date.parse(attempt.started_at) <
        Date.parse(state.data.current_revision.created_at);
    if (older) {
      $("generation-status").hidden = state.retryError?.date !== state.date;
      $("reference-recovery").hidden = true;
    }
    $("generate").textContent = "Prepare structured draft";
  }
  renderIntake(state.overview?.intake);
  renderDayAvailability();
}

function renderReferenceRecoveryChoices() {
  const choices = $("recovery-reference-choices");
  const list = $("recovery-reference-list");
  const available =
    state.contextDetails?.mode === "bounded_knowledge" &&
    state.contextDetails?.workstreams?.some(
      (workstream) => workstream.notes?.length,
    );
  choices.hidden = !available;
  $("retry-selected-references").hidden = !available;
  list.replaceChildren();
  if (!available) return;
  initContextDraft();
  for (const workstream of state.contextDetails.workstreams) {
    for (const note of workstream.notes || []) {
      const tag = el("label", "recovery-reference-tag");
      const input = document.createElement("input");
      input.type = "checkbox";
      input.checked = !state.contextDraft.excluded.has(
        contextKey(workstream.id, note.path),
      );
      input.disabled = !state.csrf || state.saving;
      input.addEventListener("change", () =>
        toggleContextExcerpt(workstream.id, note.path, input.checked),
      );
      tag.append(input, el("span", "", note.title || note.path));
      list.append(tag);
    }
  }
}

function renderAttemptMessage(attempt) {
  if (attempt) {
    const elapsed = Math.max(
      0,
      Math.floor((Date.now() - Date.parse(attempt.started_at)) / 1000),
    );
    const other =
      attempt.local_date !== state.date ? ` for ${attempt.local_date}` : "";
    const stage =
      {
        queued: "Waiting to start",
        preparing: "Gathering your activity",
        preparing_sources: "Building the activity list",
        requesting_model: "Writing your draft",
        requesting_model_fallback: "Writing your draft in smaller parts",
        saving: "Saving your draft",
        validating: "Checking your draft",
      }[attempt.stage] || "Writing your draft";
    const groups =
      Number.isInteger(attempt.total_groups) && attempt.total_groups > 0
        ? ` · step ${Math.min((attempt.completed_groups || 0) + 1, attempt.total_groups)} of ${attempt.total_groups}`
        : "";
    const references =
      attempt.reference_mode === "none" ? " Without reference notes." : "";
    const message = $("generation-message");
    if (runningAttempt(attempt)) {
      message.textContent = `${stage}${other}…${groups}.${references} You can leave this page; it keeps going. `;
      // The timer stays visual only so the status region announces stage changes.
      const timer = el("span", "subtle", `${elapsed}s`);
      timer.setAttribute("aria-hidden", "true");
      message.append(timer);
    } else if (attempt.state === "succeeded") {
      message.textContent = "Saved summary ready to review.";
    } else if (attempt.state === "canceled") {
      message.textContent =
        "Cancelled. Your notes, activity and earlier draft are unchanged.";
    } else if (attempt.failure_code === "source_evidence_unrepresentable") {
      message.textContent =
        "The activity cannot fit safely in a prepared draft. Review the activity or use an activity record. Your notes, activity and earlier draft are unchanged.";
    } else if (attempt.failure_code === "reference_context_invalid") {
      message.textContent =
        "Reference notes need attention. Your notes, activity and earlier draft are unchanged.";
    } else {
      message.textContent =
        attempt.failure_code === "database_busy"
          ? "The database was busy. Your notes, activity and earlier draft are unchanged."
          : attempt.state === "timed_out"
            ? "It took too long this time. Your notes, activity and earlier draft are unchanged."
            : "Your notes, activity and earlier draft are unchanged.";
    }
  }
}

/// The raw server message and attempt facts stay available, but only under
/// Technical details; the visible copy never asks the owner to diagnose a model.
function failureDetails(attempt) {
  if (!attempt) return "";
  const parts = [];
  if (attempt.finished_at)
    parts.push(
      `Last attempt: ${new Date(attempt.finished_at).toLocaleString()}`,
    );
  const model = attempt.model_selection;
  if (model?.model)
    parts.push(
      `Model: ${[model.connection_name || model.provider, model.model].filter(Boolean).join(" / ")}`,
    );
  if (attempt.failure_code) parts.push(`Code: ${attempt.failure_code}`);
  if (attempt.error) parts.push(attempt.error);
  return parts.join("\n");
}

function renderIntake(intake) {
  $("intake-status").textContent = intake
    ? `${intake.today_count} activities received today${intake.latest_received_at ? ` · Latest ${new Date(intake.latest_received_at).toLocaleTimeString()}` : " · Waiting for your agents"}`
    : "";
  $("intake-details").hidden = !intake?.sources?.length;
  $("intake-sources").replaceChildren();
  for (const source of intake?.sources || [])
    $("intake-sources").append(
      el(
        "li",
        "subtle",
        `${source.source} · Last received ${new Date(source.latest_received_at).toLocaleString()}`,
      ),
    );
}

function render() {
  // Evidence choices can change the projection without creating a revision.
  // Keep the original comparison baseline, but require acceptance of the fresh
  // server preview and identity before any completion action.
  if (
    state.rebuildComparison &&
    (state.rebuildComparison.identity.date !== state.date ||
      state.rebuildComparison.identity.id !== state.data?.current_revision?.id)
  )
    state.rebuildComparison = null;
  if (
    state.rebuildComparison &&
    !sameIdentity(state.rebuildComparison.identity)
  ) {
    state.rebuildComparison = {
      ...state.rebuildComparison,
      identity: savedIdentity(),
      after: state.data.preview_markdown || "",
    };
  }
  renderDaily();
  renderGeneration();
  continueUpdateFlow();
  rail.update();
  $("copy-draft").hidden = !state.data?.current_revision;
  $("copy-draft").disabled = Boolean(state.editingDraft);
  if (state.contextDetails?.status === "none") $("context-card").hidden = true;
  historySearch.restoreHighlight();
}

// Background refresh must not replace unsaved edits or a newer selected day.
function scheduleRefresh() {
  clearTimeout(refreshTimer);
  if (document.hidden || !state.data || !state.csrf) return;
  refreshTimer = setTimeout(
    refreshStatus,
    activeAttempt() ? refreshDelay : Math.max(10000, refreshDelay),
  );
}

async function refreshStatus() {
  if (!state.authenticated) return;
  if (state.loadingDay || state.dayLoadError || !state.data) {
    scheduleRefresh();
    return;
  }
  const date = state.date,
    version = dayLoadVersion;
  const current = () =>
    date === state.date && version === dayLoadVersion && !state.loadingDay;
  try {
    const [overview, data] = await Promise.all([
      api("/api/v2/daily/overview"),
      api(`/api/v2/daily/${date}`),
    ]);
    if (!current()) return;
    const changed =
      data.current_revision?.id !== state.data.current_revision?.id ||
      JSON.stringify(data.manual_entries) !==
        JSON.stringify(state.data.manual_entries) ||
      JSON.stringify(data.owner_notes) !==
        JSON.stringify(state.data.owner_notes) ||
      JSON.stringify(data.automated_evidence) !==
        JSON.stringify(state.data.automated_evidence);
    let context;
    if (changed && !hasPendingChanges() && !navigationBusy())
      context = await api(`/api/v2/daily/${date}/context`).catch(() => ({
        status: "unavailable",
        workstreams: [],
      }));
    if (!current()) return;
    state.overview = overview;
    renderAttentionDays();
    state.data.generation_attempt = data.generation_attempt;
    refreshDelay = 2000;
    if (changed && context && !hasPendingChanges() && !navigationBusy()) {
      state.data = data;
      state.contextDetails = context;
      render();
    } else {
      renderGeneration();
      if (changed)
        notice(
          "A new draft is ready. Save or finish your edits before reloading this day.",
        );
    }
  } catch (error) {
    if (!current()) return;
    if (error.status === 401) {
      state.csrf = null;
      clearTimeout(refreshTimer);
      showLogin();
      return;
    }
    refreshDelay = Math.min(30000, Math.max(4000, refreshDelay * 2));
  } finally {
    if (current()) scheduleRefresh();
  }
}
function setDayLoadState(loading, error = "") {
  state.loadingDay = loading;
  state.dayLoadError = error;
  const panel = $("daily-panel");
  panel.setAttribute("aria-busy", String(loading));
  const content = panel.querySelector(".daily-content");
  content.inert = loading || !!error;
  content.hidden =
    !!error || (loading && state.data?.local_date !== state.date);
  const status = $("day-load-status");
  status.hidden = !loading && !error;
  $("day-load-message").textContent = error
    ? `Could not load ${state.date}. ${error}`
    : `Loading ${state.date}…`;
  $("retry-day-load").hidden = !error;
  if (loading || error) {
    for (const button of content.querySelectorAll(
      "#generate, #note-quick-add input, #note-quick-add button, #dismiss",
    ))
      button.disabled = true;
    if (state.data?.local_date !== state.date) {
      $("day-title").textContent = state.date;
      $("destination").textContent = "";
      $("status").textContent = "";
    }
  }
}

// Navigation's discard guard stays beside the form fields it understands.
function unsavedDayChanges() {
  // Compare schema values in a fixed order; server JSON object keys may differ.
  const recapKeys = [
    "summary",
    "topics",
    "title",
    "done",
    "pending",
    "text",
    "evidence_event_ids",
  ];
  const workstreams = state.data?.current_revision?.content?.workstreams || [];
  const changedTitle = [
    ...document.querySelectorAll("#candidate .title-input"),
  ].some((input, index) => input.value !== workstreams[index]?.title);
  const changedFact = [
    ...document.querySelectorAll("#candidate textarea[data-workstream]"),
  ].some(
    (input) =>
      input.value !==
      workstreams[Number(input.dataset.workstream)]?.[input.dataset.field]?.[
        Number(input.dataset.fact)
      ]?.text,
  );
  return (
    changedTitle ||
    changedFact ||
    JSON.stringify(readRecapEditor(), recapKeys) !==
      JSON.stringify(
        state.data?.current_revision?.content?.recap || null,
        recapKeys,
      ) ||
    contextDraftChanged() ||
    evidenceDecisionSelects().some(
      (input) =>
        input.dataset.userChanged &&
        input.value !== input.dataset.savedDisposition,
    )
  );
}
// All cross-view dependencies are wired here. Callbacks are invoked after setup.
const referenceNotes = createReferenceNotes({
  app: state,
  api,
  notice,
  openDialog: (...args) => openDialog(...args),
  closeDialog: (...args) => closeDialog(...args),
  generate,
  activeAttempt,
});
const {
  selectDay,
  selectView,
  openDialog,
  closeDialog,
  navigationBusy,
  installNavigation,
  useDefaultDay,
} = createNavigation({
  state,
  notice,
  loadDay,
  unsavedDayChanges,
  referenceNotes,
  getSettings: () => settings,
  getDashboard: () => dashboard,
});
const generationModels = createGenerationModels({
  app: state,
  api,
  openSettings: (section) => settings.openSettings(section),
});
const settings = createSettings({
  generationModels,
  app: state,
  api,
  selectDay,
  selectView,
  generate,
  loadDay,
  hasPendingChanges,
  useDefaultDay,
});
const dashboard = createDashboard({
  api,
  openDay: (date) => selectDay(date),
  openSettings: (section) => settings.openSettings(section),
});
const rail = createDailyRail({ state, api, selectDay });
rail.bind();
const historySearch = createHistory({
  state,
  api,
  openDialog,
  closeDialog,
  selectDay,
  renderEvidence,
  renderManual,
  renderCandidate,
});
function toggleDraftEditor() {
  if (
    state.editingDraft &&
    !$("save-candidate").hidden &&
    !confirm("Discard unsaved draft edits?")
  )
    return;
  state.editingDraft = !state.editingDraft;
  renderCandidate(state.data.current_revision.content);
  $("copy-draft").disabled = Boolean(state.editingDraft);
}

function showRebuildComparison() {
  const comparison = state.rebuildComparison;
  if (!comparison || !sameIdentity(comparison.identity)) return;
  $("rebuild-before").textContent = comparison.before;
  $("rebuild-after").textContent = comparison.after;
  const skipped = state.data.active_late_evidence_deferrals || [];
  $("rebuild-skipped").hidden = !skipped.length;
  $("rebuild-skipped-list").replaceChildren();
  for (const item of skipped) {
    const event = state.data.automated_evidence?.events?.find(
      (event) => event.id === item.event_id,
    );
    const row = el("div", "updates-row");
    const undo = el("button", "", "Undo skip");
    undo.type = "button";
    undo.addEventListener("click", async () => {
      if (!sameIdentity(comparison.identity)) return;
      undo.disabled = true;
      await toggleLateEvidence(item.event_id, true);
      state.rebuildComparison = null;
      closeDialog($("rebuild-dialog"));
    });
    row.append(
      el("span", "", event?.message || "Skipped activity update"),
      undo,
    );
    $("rebuild-skipped-list").append(row);
  }

  openDialog($("rebuild-dialog"));
}

function savedIdentity() {
  return {
    date: state.date,
    id: state.data?.current_revision?.id,
    hash: state.data?.current_revision?.content_hash,
    projection: state.data?.review_projection_hash,
  };
}
function sameIdentity(identity) {
  const current = savedIdentity();
  return (
    !state.loadingDay &&
    identity.date === current.date &&
    identity.id === current.id &&
    identity.hash === current.hash &&
    identity.projection === current.projection
  );
}
function exportReady() {
  if (state.rebuildComparison) {
    showRebuildComparison();
    return false;
  }
  if (
    state.loadingDay ||
    state.dayLoadError ||
    state.saving ||
    !state.data?.current_revision ||
    state.data.local_date !== state.date ||
    hasPendingChanges()
  ) {
    notice(
      "Save or cancel pending edits and wait for this day to load before reviewing or exporting.",
      true,
    );
    return false;
  }
  return true;
}
async function markReviewed() {
  if (!exportReady()) return;
  if (pendingUpdateChoice()) {
    openUpdates();
    return;
  }
  const identity = savedIdentity();
  state.saving = true;
  $("mark-reviewed").disabled = true;
  try {
    await api(`/api/v2/daily/${identity.date}/review`, {
      method: "POST",
      body: JSON.stringify({
        expected_revision_id: identity.id,
        expected_revision_content_hash: identity.hash,
        expected_review_projection_hash: identity.projection,
      }),
    });
    if (!sameIdentity(identity) || hasPendingChanges()) return;
    await loadDay();
    notice(
      "Saved summary marked as reviewed. Nothing was written to Markdown.",
    );
  } catch (error) {
    if (identity.date !== state.date) return;
    if (error.status === 409) {
      if (hasPendingChanges()) {
        notice(
          "The saved summary or evidence changed. Your pending edits are retained; save or cancel them before refreshing and reviewing again.",
          true,
        );
        return;
      }
      await loadDay();
      notice(
        "The saved summary or evidence changed. Inspect the refreshed summary before marking it reviewed again.",
        true,
      );
    } else notice(error.message, true);
  } finally {
    state.saving = false;
    if (identity.date === state.date) {
      if (!hasPendingChanges()) render();
      else $("mark-reviewed").disabled = false;
    }
  }
}
function downloadMarkdown() {
  if (!exportReady()) return;
  const url = URL.createObjectURL(
    new Blob([state.data.preview_markdown || ""], {
      type: "text/markdown;charset=utf-8",
    }),
  );
  const link = document.createElement("a");
  link.href = url;
  link.download = `daily-${state.date}.md`;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

async function copyDraft() {
  if (!exportReady()) return;
  if (hasPendingChanges()) {
    notice(
      "Save or cancel your pending choices before copying the draft.",
      true,
    );
    return;
  }
  try {
    await navigator.clipboard.writeText(state.data.preview_markdown || "");
    notice("Summary copied. Review and Markdown file state are unchanged.");
  } catch {
    notice(
      "Copy unavailable. Open Preview Markdown and select the text to copy.",
      true,
    );
  }
}

async function cancelGeneration() {
  const attempt = activeAttempt();
  if (!attempt) return;
  $("cancel-generation").disabled = true;
  try {
    const result = await api(
      `/api/v2/daily/${attempt.local_date}/generation/${encodeURIComponent(attempt.id)}/cancel`,
      { method: "POST", body: "{}" },
    );
    await refreshStatus();
    if (result.cancel_requested === false)
      notice(
        "This draft is finishing or already finished. Checking its latest state.",
      );
  } catch (error) {
    notice(error.message, true);
  } finally {
    $("cancel-generation").disabled = false;
  }
}

function bindDailyEvents() {
  $("rebuild-later").addEventListener("click", () =>
    closeDialog($("rebuild-dialog")),
  );
  $("rebuild-accept").addEventListener("click", () => {
    if (!sameIdentity(state.rebuildComparison?.identity || {})) {
      closeDialog($("rebuild-dialog"));
      state.rebuildComparison = null;
      notice(
        "The saved summary changed. Inspect it again before reviewing.",
        true,
      );
      return;
    }
    state.rebuildComparison = null;
    closeDialog($("rebuild-dialog"));
    notice(
      "Updated summary accepted. You can now mark it reviewed or export it.",
    );
    if (settings.syncOn) reviewApply({ afterUpdate: true });
  });
  $("previous-day").addEventListener("click", () => shiftDay(-1));
  $("next-day").addEventListener("click", () => shiftDay(1));
  $("today").addEventListener("click", () =>
    selectDay(state.overview?.today || localDate()),
  );
  $("day").addEventListener("change", (event) => selectDay(event.target.value));
  $("dismiss").addEventListener("click", toggleDismiss);
  $("generate").addEventListener("click", requestDraft);
  $("signal-precheck-continue").addEventListener("click", () => {
    state.precheckDate = null;
    generate();
  });
  $("signal-precheck-record").addEventListener("click", () => {
    state.precheckDate = null;
    useActivityRecord();
  });
  $("regenerate-context").addEventListener("click", regenerateWithContext);
  $("compare-context").addEventListener("click", startComparison);
  $("comparison-form").addEventListener("submit", submitComparison);
  $("retry-comparison").addEventListener("click", startComparison);
  $("close-comparison").addEventListener("click", closeComparison);
  $("cancel-comparison").addEventListener("click", closeComparison);
  $("finish-comparison").addEventListener("click", closeComparison);
  $("save-candidate").addEventListener("click", saveCandidate);
  $("review-apply").addEventListener("click", () => reviewApply());
  $("updates-review").addEventListener("click", openUpdates);
  $("updates-confirm").addEventListener("click", confirmUpdates);
  $("updates-skip-all").addEventListener("click", skipAllUpdates);
  const closeUpdates = () => {
    state.updateFlow = null;
    closeDialog($("updates-dialog"), true);
  };
  $("close-updates").addEventListener("click", closeUpdates);
  $("updates-cancel").addEventListener("click", closeUpdates);
  $("confirm-apply").addEventListener("click", confirmApply);
  $("retry-apply").addEventListener("click", retryApply);
  const closeApply = () => closeDialog($("apply-dialog"));
  $("close-apply").addEventListener("click", closeApply);
  $("cancel-apply").addEventListener("click", closeApply);
  $("evidence").addEventListener("change", (event) => {
    if (event.target.matches("select[data-evidence-id]"))
      event.target.dataset.userChanged = "true";
  });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) clearTimeout(refreshTimer);
    else refreshStatus();
  });
  $("edit-draft").addEventListener("click", toggleDraftEditor);
  $("copy-draft").addEventListener("click", copyDraft);
  $("mark-reviewed").addEventListener("click", markReviewed);
  $("download-markdown").addEventListener("click", downloadMarkdown);
  $("cancel-generation").addEventListener("click", cancelGeneration);
  $("generation-repair-settings").addEventListener("click", () =>
    settings.openSettings("draft"),
  );
  $("view-generation").addEventListener("click", () => {
    const attempt = activeAttempt();
    if (attempt) selectDay(attempt.local_date);
  });
  $("retry-without-references").addEventListener("click", () =>
    generate("none"),
  );
  $("fix-references").addEventListener("click", () => selectView("knowledge"));
  $("retry-selected-references").addEventListener("click", () => {
    const context_exclusions = [...(state.contextDraft?.excluded || [])].map(
      (key) => {
        const [workstream_id, note_path] = JSON.parse(key);
        return { workstream_id, note_path };
      },
    );
    generate(undefined, {
      expected_revision_id: state.contextDraft?.revisionId,
      context_exclusions,
    });
  });
  // These used to be inline HTML handlers; module functions are intentionally private.
  $("retry-generation").addEventListener("click", () =>
    generate(undefined, undefined, true),
  );
  $("browse-activity").addEventListener("click", () => {
    $("activity-details").open = true;
    $("activity-search").focus();
  });
  $("activity-search").addEventListener("input", filterActivity);
  $("activity-previous").addEventListener("click", () => moveActivity(-1));
  $("activity-next").addEventListener("click", () => moveActivity(1));
}
bindDailyEvents();
// n and [ ] are shared keys; the shell ignores them while typing or in a dialog.
registerKeys({
  note: async () => {
    if (!state.data) return;
    if (state.view !== "daily" && !(await selectView("daily"))) return;
    ensureQuickAdd().focus();
    $("notes-card").scrollIntoView?.({ block: "nearest" });
  },
  step: (amount) => {
    if (state.view === "daily" && !$("daily-app").hidden && state.data)
      shiftDay(amount);
  },
});
// Daily and Settings are one app: header links to them keep unsaved edits and
// use history, so Back returns to the previous place.
interceptLinks((url) => {
  if ($("daily-app").hidden && $("settings-page").hidden) return false;
  if (url.pathname === "/settings") {
    void selectView(
      "settings",
      true,
      url.searchParams.get("section") || state.settingsSection,
    );
    return true;
  }
  if (url.pathname === "/") {
    const date = url.searchParams.get("date");
    if (validDate(date)) void selectDay(date);
    else void selectView("daily");
    return true;
  }
  return false;
});
referenceNotes.bindEvents();
settings.bindEvents();
generationModels.bindEvents();
installNavigation();
boot();
