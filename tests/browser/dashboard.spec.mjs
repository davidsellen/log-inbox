import { expect, test } from "@playwright/test";
import { readFile } from "node:fs/promises";
import { readableManagedBlock, isPlainLinkClick, preparationRunLabel, reviewedFactText } from "../../crates/mcp-server/assets/daily-helpers.js";

test("Link interception preserves browser modifier and non-primary behavior", () => {
  expect(isPlainLinkClick({ button: 0 })).toBe(true);
  for (const event of [{button: 1}, {button: 2}, {ctrlKey: true}, {metaKey: true}, {shiftKey: true}, {altKey: true}])
    expect(isPlainLinkClick(event)).toBe(false);
});

const dailyHtml = await readFile(
  new URL("../../crates/mcp-server/assets/daily.html", import.meta.url),
  "utf8"
);
const dailyAssets = Object.fromEntries(await Promise.all([
  "daily.js",
  "daily-navigation.js",
  "daily-helpers.js",
  "daily-recap.js",
  "quick-add.js",
  "daily-references.js",
  "daily-kb.js",
  "daily-settings.js",
  "daily-generation.js",
  "daily-history.js",
  "daily-dashboard.js",
  "daily-rail.js",
  "shell.js",
  "shell.css",
  "daily.css"
].map(async name => [
  name,
  await readFile(new URL(`../../crates/mcp-server/assets/${name}`, import.meta.url), "utf8")
])));

function dailyResponse(date = "2026-09-08", { revisionId = "revision_1", origin = "generated", freshness = "current", applyStatus = null, dismissed = false, reviewStatus = null, lateEvidence = false, lateDeferred = false, lateIncluded = false, contextSnapshot = null, evidenceDisposition = null } = {}) {
  const events = [{ id: "evt_1", source: "codex/fedora", timestamp: `${date}T09:00:00Z`, message: "Validated the Daily workflow." }];
  if (lateEvidence) events.push({ id: "evt_late", source: "codex/fedora", timestamp: `${date}T10:00:00Z`, message: "Late deployment evidence." });
  return {
    workspace_id: "workspace_fixture",
    local_date: date,
    timezone: "Europe/Stockholm",
    start_utc: `${date}T00:00:00Z`,
    end_utc: `${date}T23:59:59Z`,
    destination_path: `Work Log/2026/Sep/Daily log ${date}.md`,
    day: { generation_status: "ready", review_status: reviewStatus || (dismissed ? "dismissed" : "in_review") },
    automated_evidence: {
      events,
      returned_count: events.length,
      truncated: false,
      limit: 500
    },
    manual_entries: [{ id: "manual_1", text: "Discussed the trade-off with the team.", references: [], created_at: `${date}T08:00:00Z`, updated_at: `${date}T08:00:00Z` }],
    current_revision: {
      id: revisionId,
      revision_number: 1,
      snapshot_id: "snapshot_1",
      origin,
      content: {
        schema_version: 1,
        manual_entry_ids: ["manual_1"],
        open_questions: [],
        workstreams: [{
          id: "source:codex%2Ffedora|task:test",
          title: "Daily workflow",
          evidence_event_ids: ["evt_1"],
          canonical_links: [],
          outcome: [{ text: "Built a predictable Daily review.", evidence_event_ids: ["evt_1"] }],
          decision: [], trade_off: [], validation: [], blocker: [], follow_up: []
        }]
      }
    },
    current_snapshot: { id: "snapshot_1", event_ids: lateIncluded ? ["evt_1", "evt_late"] : ["evt_1"] },
    current_context_snapshot: contextSnapshot,
    current_snapshot_evidence: [{ event_id: "evt_1", available: true, position: 0, event_digest: "digest", disposition: evidenceDisposition }],
    active_late_evidence_deferrals: lateDeferred ? [{ workspace_id: "workspace_fixture", local_date: date, revision_id: "revision_1", event_id: "evt_late", available: true, event_digest: "late_digest", deferred_at: `${date}T11:00:00Z`, reopened_at: null }] : [],
    candidate_freshness: lateEvidence ? (lateDeferred || lateIncluded ? "current" : "update_available") : freshness,
    new_evidence_count: lateEvidence ? (lateDeferred || lateIncluded ? 0 : 1) : (freshness === "update_available" ? 1 : 0),
    new_event_ids: lateEvidence && !lateDeferred && !lateIncluded ? ["evt_late"] : [],
    expired_evidence_count: 0,
    evidence_complete: true,
    preview_markdown: "### My notes\n\n- Discussed the trade-off with the team.\n\n### Automated activity\n\n#### Daily workflow\n\n- **Outcome:** Built a predictable Daily review.",
    apply_status: applyStatus
  };
}

function contextComparison(overrides = {}) {
  return {
    id: "comparison_1",
    arms: [
      { id: "a", preview_markdown: "### Automated activity\n\n#### Daily workflow\n\n- Captured the review gate and product decision." },
      { id: "b", preview_markdown: "### Automated activity\n\n#### Daily workflow\n\n- Updated the Daily workflow." }
    ],
    ...overrides
  };
}

function knowledgeCollection(overrides = {}) {
  return { id: "knowledge_fixture", workspace_id: "workspace_fixture", label: "Product context", purpose: "Product behavior and decisions", roots: ["Products/Alpha"], exclusions: ["Products/Alpha/Archive"], enabled: true, revision_digest: "a".repeat(64), created_at: "2026-09-01T00:00:00Z", updated_at: "2026-09-09T12:00:00Z", ...overrides };
}

function knowledgeReview(overrides = {}) {
  return {
    workspace_id: "workspace_fixture",
    review_status: "ready",
    unresolved: {
      identities: [{ field: "product", value: "Alpha", normalized_value: "alpha", group_count: 2, event_count: 4, latest_at: "2026-09-09T12:00:00Z" }],
      total_count: 1,
      truncated: false
    },
    mappings: [],
    ignored: [],
    diagnostics: { missing_root_count: 0, oversized_note_count: 0, unreadable_note_count: 0, invalid_note_count: 0, invalid_mapping_count: 0, ambiguous_group_count: 0 },
    evidence: { considered_count: 20, limit: 500, truncated: false },
    ...overrides
  };
}

async function mockDaily(page, { dailyStatus = 200, origin = "generated", freshness = "current", workspaceProfile = undefined, applyStatus = null, migrationItems = [], lateEvidence = false, knowledgeCollections = [], knowledgeStatus = 200, review = knowledgeReview(), noteOptions = [{ path: "Products/Alpha.md", title: "Alpha", collection_ids: ["knowledge_fixture"] }], contextDetails = { status: "none", workstreams: [] }, comparison = contextComparison(), comparisonFailures = 0 } = {}) {
  const requests = [];
  let loggedIn = false;
  let currentApplyStatus = applyStatus;
  let migrationCompleted = false;
  let dismissed = false;
  let automationSaved = false;
  let automationSettings = { workspace_id: "workspace_fixture", enabled: false, generation_time: "00:15", catch_up_days: 7, raw_retention_days: 30, audit_retention_days: 365, recovery_retention_days: 30, updated_at: "1970-01-01T00:00:00Z" };
  let agentGuidance = { fields: ["task_id", "session_id", "sequence", "event_type", "status", "agent", "host"], available_fields: ["task_id", "session_id", "sequence", "event_type", "status", "agent", "host", "repo", "product", "modules"], snippet: "Include task_id and session_id.", coverage: [{ field: "task_id", present: 1, missing: 0 }], sample_size: 1, sample_truncated: false, producers: [{ source: "codex/fedora", agents: ["codex"], events: 1, missing: [] }] };
  let lateDeferred = false;
  let currentOrigin = origin;
  let currentRevisionId = "revision_1";
  let lateIncluded = false;
  let manualDeleted = false;
  let evidenceDisposition = null;
  let currentContextDetails = structuredClone(contextDetails);
  let comparisonAttempts = 0;
  let collections = structuredClone(knowledgeCollections);
  let knowledgeState = structuredClone(review);
  let activeProfile = workspaceProfile === undefined ? { id: "workspace_fixture", status: "active", root_binding: "binding_fixture", timezone: "Europe/Stockholm", daily_root: "Work Log", daily_pattern: "{year}/{month_name}/Daily log {month_name} {day}.md", template_path: null, link_style: "markdown", created_at: "2026-09-01T00:00:00Z", updated_at: "2026-09-01T00:00:00Z" } : workspaceProfile;
  await page.route("http://daily.log-inbox.test/**", async route => {
    const request = route.request();
    const url = new URL(request.url());
    requests.push({ path: url.pathname, method: request.method(), body: request.postData() ? request.postDataJSON() : null });
    if (url.pathname === "/" || url.pathname === "/settings") return route.fulfill({ status: 200, contentType: "text/html", body: dailyHtml });
    if (url.pathname.startsWith("/assets/")) return route.fulfill({ status: 200, contentType: url.pathname.endsWith(".css") ? "text/css" : "text/javascript", body: dailyAssets[url.pathname.slice(8)] });
    if (url.pathname === "/api/v2/auth/login" && request.method() === "POST") {
      loggedIn = true;
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ csrf_token: "csrf_fixture" }) });
    }
    if (url.pathname === "/api/v2/auth/session") return route.fulfill({ status: loggedIn ? 200 : 401, contentType: "application/json", body: JSON.stringify(loggedIn ? { authenticated: true, csrf_token: "csrf_fixture" } : { error: "Sign in required" }) });
    if (url.pathname === "/api/v2/settings/workspace" && request.method() === "GET") return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ workspace_path: "/workspace", active_profile: activeProfile, binding_matches: Boolean(activeProfile) }) });
    if (url.pathname === "/api/v2/settings/workspace/preview" && request.method() === "POST") return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ settings: request.postDataJSON(), destination_example: "Journal/2026-09-08.md", preview_digest: "preview_fixture", changes_saved: false }) });
    if (url.pathname === "/api/v2/settings/workspace" && request.method() === "PUT") {
      const saved = request.postDataJSON();
      activeProfile = { id: activeProfile?.id || "workspace_fixture", status: "active", root_binding: "binding_fixture", ...saved.settings, created_at: activeProfile?.created_at || "2026-09-01T00:00:00Z", updated_at: "2026-09-09T12:00:00Z" };
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ active_profile: activeProfile, destination_example: "Journal/2026-09-08.md", binding_matches: true, changes_saved: true }) });
    }
    if (url.pathname === "/api/v2/settings/automation" && request.method() === "GET") return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ settings: automationSettings, saved: automationSaved, recent_runs: [], writes_markdown_automatically: false }) });
    if (url.pathname === "/api/v2/settings/agent-guidance" && request.method() === "GET") return route.fulfill({ json: agentGuidance });
    if (url.pathname === "/api/v2/settings/agent-connections" && request.method() === "GET") return route.fulfill({ json: {
      addresses: [{ label: "This computer", url: "http://127.0.0.1:8787" }, { label: "Configured public address", url: "http://10.0.2.2:8787" }],
      agents: [
        { id: "claude_code", label: "Claude Code", last_seen: { source: "claude-code/fedora", received_at: new Date(Date.now() - 120000).toISOString() },
          steps: [{ title: "Register the Log Inbox tool", note: "Run once.", code: "claude mcp add --transport http --scope user log-inbox {{INGEST_URL}}/mcp" },
            { title: "Install the session hook", note: "Records sessions.", code: "curl -fsSL {{DASHBOARD_URL}}/assets/claude-code-log-inbox.py" },
            { title: "Add the reporting rules to CLAUDE.md", note: "Paste.", code: `Include ${agentGuidance.fields.join(", ")}.` },
            { title: "Restart Claude Code", note: "Then check.", code: "" }], footnote: "The hook records sessions automatically." },
        { id: "codex", label: "Codex", last_seen: null, steps: [{ title: "Register the Log Inbox tool", note: "Run once.", code: "codex mcp add log-inbox --url {{INGEST_URL}}/mcp --bearer-token-env-var LOG_INBOX_API_KEY" }], footnote: "Codex reports through log_activity." },
        { id: "other", label: "Other / scripts", last_seen: null, steps: [], footnote: "" },
      ] } });
    if (url.pathname === "/api/v2/settings/agent-guidance" && request.method() === "PUT") {
      agentGuidance = { ...agentGuidance, fields: request.postDataJSON().fields, snippet: `Include ${request.postDataJSON().fields.join(", ")}.` };
      return route.fulfill({ json: agentGuidance });
    }
    if (url.pathname === "/api/v2/settings/automation" && request.method() === "PUT") {
      automationSaved = true;
      automationSettings = { workspace_id: "workspace_fixture", ...request.postDataJSON(), updated_at: "2026-09-09T13:00:00Z" };
      delete automationSettings.expected_updated_at;
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ settings: automationSettings, saved: true, writes_markdown_automatically: false }) });
    }
    if (url.pathname === "/api/v2/knowledge/collections" && request.method() === "GET") {
      if (knowledgeStatus !== 200) return route.fulfill({ status: knowledgeStatus, contentType: "application/json", body: JSON.stringify({ error: "Knowledge fixture unavailable" }) });
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ workspace_id: "workspace_fixture", collections, count: collections.length, limit: 8 }) });
    }
    if (url.pathname === "/api/v2/knowledge/submissions") return route.fulfill({ json: { events: [], considered_count: 0, limit: 500, truncated: false } });
    if (url.pathname === "/api/v2/knowledge/candidates") return route.fulfill({ json: { candidates: [], truncated: false } });
    if (url.pathname === "/api/v2/knowledge/promotions") return route.fulfill({ json: { operations: [] } });
    if (url.pathname === "/api/v2/knowledge/review" && request.method() === "GET") return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(knowledgeState) });
    if (url.pathname === "/api/v2/knowledge/notes" && request.method() === "GET") return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ notes: noteOptions, limit: 20 }) });
    if (url.pathname === "/api/v2/knowledge/mappings" && request.method() === "POST") {
      const input = request.postDataJSON();
      const saved = { id: "mapping_created", selectors: [{ field: input.mapping.field, operator: "exact", value: input.mapping.value }], canonical_note_path: input.mapping.canonical_note_path, enabled: input.mapping.enabled, created_at: "2026-09-10T12:00:00Z", updated_at: "2026-09-10T12:00:00Z", imported: false };
      knowledgeState.unresolved.identities = knowledgeState.unresolved.identities.filter(item => !(item.field === input.mapping.field && item.value === input.mapping.value));
      knowledgeState.unresolved.total_count = knowledgeState.unresolved.identities.length;
      knowledgeState.mappings.push({ mapping: saved, target_status: "ready" });
      return route.fulfill({ status: 201, contentType: "application/json", body: JSON.stringify({ mapping: saved, affects_new_candidates_only: true }) });
    }
    const mappingMatch = url.pathname.match(/^\/api\/v2\/knowledge\/mappings\/([^/]+)$/);
    if (mappingMatch && request.method() === "PUT") {
      const input = request.postDataJSON();
      const index = knowledgeState.mappings.findIndex(item => item.mapping.id === mappingMatch[1]);
      const saved = { ...knowledgeState.mappings[index].mapping, selectors: [{ field: input.mapping.field, operator: "exact", value: input.mapping.value }], canonical_note_path: input.mapping.canonical_note_path, enabled: input.mapping.enabled, updated_at: "2026-09-10T13:00:00Z", imported: false };
      knowledgeState.mappings[index] = { mapping: saved, target_status: saved.enabled ? "ready" : "paused" };
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ mapping: saved, affects_new_candidates_only: true }) });
    }
    if (mappingMatch && request.method() === "DELETE") {
      knowledgeState.mappings = knowledgeState.mappings.filter(item => item.mapping.id !== mappingMatch[1]);
      return route.fulfill({ status: 204 });
    }
    if (url.pathname === "/api/v2/knowledge/ignored" && request.method() === "POST") {
      const input = request.postDataJSON();
      const ignored = { id: "ignored_created", field: input.field, value: input.value, normalized_value: input.value.toLowerCase(), created_at: "2026-09-10T12:00:00Z", imported: false };
      knowledgeState.unresolved.identities = knowledgeState.unresolved.identities.filter(item => !(item.field === input.field && item.value === input.value));
      knowledgeState.unresolved.total_count = knowledgeState.unresolved.identities.length;
      knowledgeState.ignored.push(ignored);
      return route.fulfill({ status: 201, contentType: "application/json", body: JSON.stringify({ ignored }) });
    }
    const ignoredMatch = url.pathname.match(/^\/api\/v2\/knowledge\/ignored\/([^/]+)$/);
    if (ignoredMatch && request.method() === "DELETE") {
      knowledgeState.ignored = knowledgeState.ignored.filter(item => item.id !== ignoredMatch[1]);
      return route.fulfill({ status: 204 });
    }
    if (url.pathname === "/api/v2/settings/generation" && request.method() === "GET") return route.fulfill({ json: { connections: [], default: null, credential_storage_available: false } });
    if (url.pathname === "/api/v2/settings/dashboard" && request.method() === "PUT") return route.fulfill({ json: request.postDataJSON() });
    if (url.pathname === "/api/v2/knowledge/folders" && request.method() === "GET") return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ folders: ["Products/Alpha", "Products/Beta"], limit: 20 }) });
    if (url.pathname === "/api/v2/knowledge/collections/preview" && request.method() === "POST") {
      const collection = request.postDataJSON();
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ collection: { ...collection, label: collection.label.trim(), purpose: collection.purpose.trim(), roots: [...collection.roots].sort(), exclusions: [...collection.exclusions].sort() }, matched_note_count: 3, eligible_note_count: 2, oversized_note_count: 1, total_bytes: 2048, missing_roots: [], preview_digest: "preview_knowledge_fixture", changes_saved: false }) });
    }
    if (url.pathname === "/api/v2/knowledge/collections" && request.method() === "POST") {
      const input = request.postDataJSON();
      const saved = knowledgeCollection({ id: "knowledge_created", ...input.collection, updated_at: "2026-09-10T10:00:00Z" });
      collections.push(saved);
      return route.fulfill({ status: 201, contentType: "application/json", body: JSON.stringify({ collection: saved, changes_saved: true }) });
    }
    const collectionMatch = url.pathname.match(/^\/api\/v2\/knowledge\/collections\/([^/]+)$/);
    if (collectionMatch && request.method() === "PUT") {
      const input = request.postDataJSON();
      const index = collections.findIndex(item => item.id === collectionMatch[1]);
      const saved = { ...collections[index], ...input.collection, updated_at: "2026-09-10T11:00:00Z" };
      collections[index] = saved;
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ collection: saved, changes_saved: true }) });
    }
    if (collectionMatch && request.method() === "DELETE") {
      collections = collections.filter(item => item.id !== collectionMatch[1]);
      return route.fulfill({ status: 204 });
    }
    if (url.pathname === "/api/v2/migration/cutover" && request.method() === "GET") return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ operation_id: "refocus_fixture", report_digest: "f".repeat(64), workspace_id: "workspace_fixture", root_binding: "binding_fixture", ready: true, cutover_status: migrationCompleted ? "completed" : "not_started", completed_operation_id: migrationCompleted ? "refocus_fixture" : null, items: migrationCompleted ? [] : migrationItems, blockers: [], warnings: migrationItems.length ? ["Malformed proposal will be preserved."] : [] }) });
    if (url.pathname === "/api/v2/migration/cutover" && request.method() === "POST") {
      migrationCompleted = true;
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ operation_id: "refocus_fixture", status: "completed", backup_file: "backup.sqlite3", imported_items: migrationItems.length, cleaned_files: 0, preserved_items: migrationItems.length, retried_preparation_runs: 5 }) });
    }
    if (url.pathname === "/api/v2/daily/overview" && request.method() === "GET") return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ today: "2026-09-08", timezone: "Europe/Stockholm", missed_count: 1, days: [{ local_date: "2026-09-08", status: freshness === "update_available" ? "update_available" : "in_review", event_count: 1, manual_entry_count: 1, revision_number: 1, new_evidence_count: freshness === "update_available" ? 1 : 0, manual_entries_changed: false, expired_evidence_count: 0, schedule_state: null, schedule_error: null }, { local_date: "2026-09-07", status: "generation_failed", event_count: 2, manual_entry_count: 0, revision_number: null, new_evidence_count: 0, manual_entries_changed: false, expired_evidence_count: 0, schedule_state: "failed", schedule_error: "model unavailable" }] }) });
    if (url.pathname.endsWith("/apply-preview") && request.method() === "GET") return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ workspace_id: "workspace_fixture", local_date: "2026-09-08", destination_path: "Work Log/2026/Sep/Daily log 2026-09-08.md", revision_id: currentRevisionId, revision_content_hash: "a".repeat(64), block_id: "day_fixture", will_create_note: false, template_used: null, previous_block: "<!-- log-inbox:daily:day_fixture:begin -->\nOld\n<!-- log-inbox:daily:day_fixture:end -->", next_block: "<!-- log-inbox:daily:day_fixture:begin -->\nReviewed Daily\n<!-- log-inbox:daily:day_fixture:end -->", expected_old_block_hash: "b".repeat(64), intended_new_block_hash: "c".repeat(64), expected_target_exists: true, expected_original_content_hash: "e".repeat(64), updated_content_hash: "d".repeat(64) }) });
    if (url.pathname.endsWith("/retry") && request.method() === "POST") {
      currentApplyStatus = { ...currentApplyStatus, state: "finalized", failure_reason: null, can_retry: false };
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ operation: currentApplyStatus }) });
    }
    if (url.pathname.endsWith("/apply") && request.method() === "POST") return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ operation: { state: "finalized" }, destination_path: request.postDataJSON().destination_path, idempotent: false }) });
    if (/^\/api\/v2\/daily\/\d{4}-\d{2}-\d{2}\/context-comparisons$/.test(url.pathname) && request.method() === "POST") {
      comparisonAttempts += 1;
      if (comparisonAttempts <= comparisonFailures) return route.fulfill({ status: 503, contentType: "application/json", body: JSON.stringify({ error: "Comparison model unavailable" }) });
      return route.fulfill({ status: 201, contentType: "application/json", body: JSON.stringify(comparison) });
    }
    const comparisonDecision = url.pathname.match(/^\/api\/v2\/daily\/\d{4}-\d{2}-\d{2}\/context-comparisons\/([^/]+)\/decision$/);
    if (comparisonDecision && request.method() === "POST") {
      const input = request.postDataJSON();
      currentOrigin = "regenerated";
      currentRevisionId = "revision_2";
      if (input.continue_with === "b") currentContextDetails = { status: "none", workstreams: [] };
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ assignment: { a: "with_context", b: "without_context" }, current_revision_id: currentRevisionId }) });
    }
    if (/^\/api\/v2\/daily\/\d{4}-\d{2}-\d{2}\/manual\/manual_1$/.test(url.pathname) && request.method() === "DELETE") {
      manualDeleted = true;
      return route.fulfill({ status: 204 });
    }
    if (url.pathname.endsWith("/context") && request.method() === "GET") return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(currentContextDetails) });
    const match = url.pathname.match(/^\/api\/v2\/daily\/(\d{4}-\d{2}-\d{2})$/);
    if (match && request.method() === "GET") {
      if (dailyStatus !== 200) return route.fulfill({ status: dailyStatus, contentType: "application/json", body: JSON.stringify({ error: "Daily fixture unavailable" }) });
      const response = dailyResponse(match[1], { revisionId: currentRevisionId, origin: currentOrigin, freshness, applyStatus: currentApplyStatus, dismissed, lateEvidence, lateDeferred, lateIncluded, contextSnapshot: currentContextDetails.snapshot || null, evidenceDisposition });
      if (manualDeleted) {
        response.manual_entries = [];
        response.candidate_freshness = "update_available";
      }
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(response) });
    }
    if (/^\/api\/v2\/daily\/\d{4}-\d{2}-\d{2}\/evidence$/.test(url.pathname) && request.method() === "PUT") {
      evidenceDisposition = request.postDataJSON().decisions[0]?.disposition || null;
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify([{ event_id: "evt_1", available: true, position: 0, event_digest: "digest", disposition: evidenceDisposition }]) });
    }
    if (url.pathname.endsWith("/late-evidence") && ["POST", "DELETE"].includes(request.method())) {
      lateDeferred = request.method() === "POST";
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(lateDeferred ? { skipped: 1 } : { reopened: 1 }) });
    }
    if (lateEvidence && url.pathname.endsWith("/generate") && request.method() === "POST") {
      lateIncluded = !lateDeferred;
      currentRevisionId = "revision_2";
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ revision: { id: currentRevisionId } }) });
    }
    if (url.pathname.endsWith("/late-evidence/evt_late") && ["POST", "DELETE"].includes(request.method())) {
      lateDeferred = request.method() === "POST";
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ deferral: { revision_id: "revision_1", event_id: "evt_late", reopened_at: lateDeferred ? null : "2026-09-08T12:00:00Z" } }) });
    }
    if (url.pathname.endsWith("/dismiss") && ["POST", "DELETE"].includes(request.method())) {
      dismissed = request.method() === "POST";
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ dismissal: { revision_id: "revision_1" }, expired_evidence_count: 0, evidence_complete: true }) });
    }
    if (url.pathname.endsWith("/candidate") && request.method() === "PUT") return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ id: "revision_2" }) });
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({}) });
  });
  return requests;
}

// Draft options and the activity list start collapsed; tests that use them open them.
const showDraftOptions = page => page.locator("#draft-options").evaluate(node => { node.open = true; });
const showActivity = page => page.locator("#activity-details").evaluate(node => { node.open = true; });
const showFailureDetails = page => page.locator("#generation-error").evaluate(node => { node.open = true; });

async function openDaily(page, date = "2026-09-08") {
  await page.goto(`http://daily.log-inbox.test/?date=${date}`);
  await page.getByLabel("Owner secret").fill("fixture owner secret");
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.locator("#daily-app:visible, #settings-page:visible")).toHaveCount(1);
}

const settingsLink = page => page.locator("header").getByRole("link", { name: "Settings", exact: true });
async function openOverview(page) {
  await settingsLink(page).click();
  await settingsSection(page, "overview");
}
const dailyLink = page => page.locator("header").getByRole("link", { name: "Daily", exact: true });
const homeLink = page => page.locator("header").getByRole("link", { name: "Log Inbox", exact: true });
// Reference notes left Settings; Space's rail links to them. The same in-app route opens here.
const openReference = page => page.evaluate(() => {
  history.pushState(null, "", "/?view=knowledge");
  dispatchEvent(new PopStateEvent("popstate"));
});
const SECTION_NAMES = { general: "agents", generation: "draft", preparation: "draft", destination: "sync", dashboard: "overview" };

async function settingsSection(page, section) {
  section = SECTION_NAMES[section] || section;
  const link = page.locator(`[data-settings-link="${section}"]`);
  // Below 960px the sections live in the rail drawer.
  if (page.viewportSize().width < 960)
    await page.getByRole("button", { name: "Open navigation" }).click();
  await link.click();
}

function emptyDay(date) {
  return {
    ...dailyResponse(date), day: { generation_status: "not_started" },
    manual_entries: [], automated_evidence: { events: [], returned_count: 0 },
    current_revision: null, current_snapshot: null, current_snapshot_evidence: [],
    preview_markdown: ""
  };
}

for (const [date, title] of [
  ["2026-09-07", "Nothing recorded for this day."],
  ["2026-09-08", "Your day starts here."],
  ["2026-09-09", "Nothing recorded yet."]
]) {
  test(`Empty ${date} shows one date-aware state and supports adding notes`, async ({ page }, testInfo) => {
    await mockDaily(page);
    const data = emptyDay(date);
    let added = null;
    await page.route(`**/api/v2/daily/${date}`, route => route.fulfill({ json: data }));
    await page.route("**/api/v2/manual-entries", route => {
      added = route.request().postDataJSON();
      data.owner_notes = [{ id: "evt_note", text: "A note for this date", minutes: null, path: null, space_path: null }];
      return route.fulfill({ json: { event_id: "evt_note", entry: {} } });
    });
    await openDaily(page, date);
    await expect(page.locator("#empty-day-title")).toHaveText(title);
    await expect(page.locator("#notes-card")).toBeVisible();
    await expect(page.locator("#activity-card")).toContainText("No agent reports for this day.");
    await expect(page.locator("#draft-intro")).toHaveText("Nothing to summarize yet.");
    await expect(page.locator("#generate")).toBeDisabled();
    await expect(page.locator("#day-count")).toHaveText("No agent reports · no notes");
    for (const id of ["intake-status", "activity-empty"])
      await expect(page.locator(`#${id}`)).toBeHidden();
    await expect(page.locator("#search-history")).toBeVisible();
    if (date === "2026-09-07") await page.screenshot({ path: testInfo.outputPath("empty-past-day.png"), fullPage: true });
    await page.locator("#note-quick-add input").fill("A note for this date");
    await page.locator("#note-quick-add input").press("Enter");
    await expect(page.locator("#empty-day")).toBeHidden();
    await expect(page.locator("#manual-list")).toContainText("A note for this date");
    expect(added).toMatchObject({ line: "A note for this date", date, note: true });
    await expect(page.locator("#generate")).toBeEnabled();
  });
}

test("Empty today receives activity automatically and intake stays in Settings", async ({ page }) => {
  await page.clock.install();
  await mockDaily(page);
  const data = emptyDay("2026-09-08");
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await page.route("**/api/v2/daily/overview", route => route.fulfill({ json: {
    today: "2026-09-08", days: [], intake: { today_count: 12, sources: [] }
  } }));
  await openDaily(page);
  await expect(page.locator("#empty-day")).toBeVisible();
  data.automated_evidence = dailyResponse().automated_evidence;
  await page.clock.fastForward(11000);
  await expect(page.locator("#empty-day")).toBeHidden();
  await expect(page.locator("#activity-card")).toBeVisible();
  await expect(page.locator("#evidence-count")).toContainText("1 work update");
  await expect(page.locator("#intake-status")).toBeHidden();
  await settingsLink(page).click();
  await expect(page.locator("#intake-status")).toBeVisible();
  await expect(page.locator("#intake-status")).toContainText("12 activities received today");
});

test("Settings shows source metadata gaps and lets an owner recommend another field", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);
  await settingsLink(page).click();
  await expect(page.locator("#agent-guidance-title")).toBeVisible();
  await expect(page.locator("#agent-guidance-coverage")).toContainText("1 recent events checked");
  await expect(page.locator("#agent-guidance-sources")).toContainText("codex/fedora");
  await page.locator("#agent-guidance-panel > summary").click();
  await page.locator("#agent-guidance-options summary").click();
  await page.locator("#agent-guidance-fields label").filter({ hasText: "repo" }).locator("input").check();
  await page.locator("#save-agent-guidance").click();
  await expect(page.locator("#agent-connect-steps")).toContainText("repo");
  expect(requests.find((request) => request.path === "/api/v2/settings/agent-guidance" && request.method === "PUT").body.fields).toContain("repo");
});

test("Evidence separates received metadata from workspace corrections", async ({ page }) => {
  await mockDaily(page);
  const data = dailyResponse();
  data.automated_evidence.events[0].metadata = { task_id: "task-42", repo: "alpha" };
  data.automated_evidence.events[0].effective_metadata = { task_id: "task-42", repo: "alpha", product: "Alpha" };
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await openDaily(page);
  await showActivity(page);
  await page.locator("#evidence .evidence-details > summary").click();
  await expect(page.locator("#evidence .evidence-details")).toContainText("Received from agent");
  await expect(page.locator("#evidence .evidence-details")).toContainText("Owner-reviewed corrections");
  await expect(page.locator("#evidence .evidence-details")).toContainText('"product": "Alpha"');
});

test("A source-empty day keeps failed generation recovery visible", async ({ page }) => {
  await mockDaily(page);
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: {
    ...emptyDay("2026-09-08"), day: { generation_status: "failed" }
  } }));
  await openDaily(page);
  await expect(page.locator("#empty-day")).toBeHidden();
  await expect(page.locator("#generation-status")).toBeVisible();
  await expect(page.locator("#retry-generation")).toBeVisible();
});

for (const failure of ["network", "server"]) {
  test(`Quiet header exposes recoverable ${failure} trouble without reloading`, async ({ page }) => {
    await mockDaily(page);
    await openDaily(page);
    await expect(page.getByText("Service online")).toHaveCount(0);
    await expect(page.locator("#li-notices [data-notice='offline']")).toBeHidden();
    await expect(settingsLink(page)).toHaveAttribute("href", "/settings");
    const fail = route => failure === "network"
      ? route.abort("failed")
      : route.fulfill({ status: 503, json: { error: "Unavailable" } });
    await page.route("**/api/**", fail);
    await page.locator("#previous-day").click();
    await expect(page.locator("#li-notices [data-notice='offline']")).toBeVisible();
    await page.locator("#li-retry").click();
    await expect(page.locator("#li-notices [data-notice='offline']")).toBeVisible();
    await expect(page.locator("#li-retry")).toBeEnabled();
    await page.unroute("**/api/**", fail);
    await page.locator("#li-retry").click();
    await expect(page.locator("#li-notices [data-notice='offline']")).toBeHidden();
    await expect(page.locator("#day")).toHaveValue("2026-09-07");
    await page.locator("#retry-day-load").click();
    await expect(page.locator("#day-load-status")).toBeHidden();
  });
}

test("History opens an exact match and Back restores results without a discard prompt", async ({ page }) => {
  await mockDaily(page);
  await page.route("**/api/v2/history/search?*", route => route.fulfill({ json: {
    matches: [{ local_date: "2026-09-07", kind: "note", id: "manual_1", target: "", excerpt: "Discussed the trade-off with the team." }], next_cursor: null
  } }));
  let prompts = 0;
  page.on("dialog", dialog => { prompts++; dialog.dismiss(); });
  await openDaily(page);
  await page.locator("#search-history").click();
  await page.locator("#history-query").fill("trade-off");
  await page.locator("#history-query").press("Enter");
  await expect(page.locator(".history-match mark")).toHaveText("trade-off");
  await page.locator(".history-match").click();
  await expect(page.locator("#day")).toHaveValue("2026-09-07");
  await expect(page.locator("[data-note-id='manual_1']")).toBeFocused();
  await expect(page.locator("#history-dialog")).not.toBeVisible();
  await page.locator("#back-to-results").click();
  await expect(page.locator("#history-dialog")).toBeVisible();
  await expect(page.locator(".history-match")).toBeFocused();
  await expect(page.locator("#history-query")).toHaveValue("trade-off");
  await page.keyboard.press("Escape");
  await expect(page.locator("#history-dialog")).not.toBeVisible();
  await expect(page.locator("#search-history")).toBeFocused();
  expect(prompts).toBe(0);
});

test("History preserves a dirty draft when result navigation is declined", async ({ page }) => {
  await mockDaily(page);
  await page.route("**/api/v2/history/search?*", route => route.fulfill({ json: {
    matches: [{ local_date: "2026-09-07", kind: "activity", id: "evt_1", target: "", excerpt: "Validated the Daily workflow." }], next_cursor: null
  } }));
  await openDaily(page);
  await page.locator("#edit-draft").click();
  await page.locator("#candidate textarea").first().fill("My unsaved draft");
  await page.locator("#search-history").click();
  await page.locator("#history-query").fill("Validated");
  await page.locator("#history-query").press("Enter");
  page.once("dialog", dialog => dialog.dismiss());
  await page.locator(".history-match").click();
  await expect(page.locator("#history-dialog")).toBeVisible();
  await expect(page.locator(".history-match")).toBeFocused();
  await expect(page.locator("#candidate textarea").first()).toHaveValue("My unsaved draft");
  await expect(page.locator("#day")).toHaveValue("2026-09-08");
});

test("History retrieves evidence beyond the day preview and handles expired results", async ({ page }) => {
  await mockDaily(page);
  await page.route("**/api/v2/history/search?*", route => route.fulfill({ json: {
    matches: [{ local_date: "2026-09-07", kind: "activity", id: "evt_501", target: "", excerpt: "PR 9417 beyond preview" }], next_cursor: null
  } }));
  await page.route("**/api/v2/daily/2026-09-07/activity/evt_501", route => route.fulfill({ json: {
    id: "evt_501", source: "codex/test", timestamp: "2026-09-07T11:00:00Z", message: "PR 9417 beyond preview"
  } }));
  await openDaily(page);
  await page.locator("#search-history").click();
  await page.locator("#history-query").fill("PR 9417");
  await page.locator("#history-query").press("Enter");
  await page.locator(".history-match").click();
  await expect(page.locator("[data-event-id='evt_501']")).toBeFocused();
  await expect(page.locator("[data-event-id='evt_501'] mark")).toHaveText("PR 9417");
  await page.goBack();
  await page.route("**/api/v2/daily/2026-09-07/activity/evt_501", route => route.fulfill({ status: 404, json: { error: "Expired" } }));
  await page.locator(".history-match").click();
  await expect(page.locator("#notice")).toContainText("no longer available");
  await expect(page.locator("#back-to-results")).toBeVisible();
});

test("Daily navigation works without a day list or its preference", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);
  await expect(page.locator("#recent")).toHaveCount(0);
  await expect(page.getByRole("navigation", { name: "Daily navigation" })).toBeVisible();
  await page.locator("#previous-day").click();
  await expect(page.locator("#day")).toHaveValue("2026-09-07");
  await page.locator("#next-day").click();
  await expect(page.locator("#day")).toHaveValue("2026-09-08");
  await settingsLink(page).click();
  await expect(page.locator("#recent-days-setting")).toHaveCount(0);
  await expect(page.locator("#reference-settings")).toHaveCount(0);
  expect(requests.filter(request => request.path === "/api/v2/settings/dashboard")).toHaveLength(0);
});

test("Applied days allow reapplying through the exact managed-block review", async ({ page }) => {
  const requests = await mockDaily(page);
  await page.route("**/api/v2/daily/2026-09-08", route =>
    route.fulfill({ json: dailyResponse("2026-09-08", { reviewStatus: "applied", applyStatus: { state: "finalized" } }) }),
  );
  await openDaily(page);
  await expect(page.locator("#status")).toContainText("Applied to Markdown");
  await expect(page.locator("#generation-status")).toBeHidden();
  await expect(page.locator("#write-status")).toHaveText("Applied to Markdown");
  await expect(page.getByText("Draft ready to review. Nothing has been written.")).toHaveCount(0);
  await page.getByRole("button", { name: "Review & reapply", exact: true }).click();
  await expect(page.locator("#apply-dialog")).toBeVisible();
  await expect(page.locator("#apply-before")).toHaveText("Old");
  await expect(page.locator("#apply-after")).toHaveText("Reviewed Daily");
  expect(requests.some(request => request.path.endsWith("/apply-preview") && request.method === "GET")).toBe(true);
  expect(requests.some(request => request.path.endsWith("/apply") && request.method === "POST")).toBe(false);
  await page.getByRole("button", { name: "Confirm Apply", exact: true }).click();
  await expect.poll(() => requests.find(request => request.path.endsWith("/apply") && request.method === "POST")?.body).toMatchObject({
    expected_revision_id: "revision_1",
    expected_revision_content_hash: "a".repeat(64),
    expected_old_block_hash: "b".repeat(64),
    intended_new_block_hash: "c".repeat(64),
    expected_target_exists: true,
    expected_original_content_hash: "e".repeat(64),
    expected_updated_content_hash: "d".repeat(64)
  });
});

test("Reapply stays disabled without CSRF authority or while an Apply needs attention", async ({ page }) => {
  const requests = await mockDaily(page);
  const data = dailyResponse("2026-09-08", { reviewStatus: "applied", applyStatus: { state: "finalized" } });
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await openDaily(page);
  await page.route("**/api/v2/auth/session", route => route.fulfill({ json: { authenticated: true, csrf_token: null } }));
  await page.reload();
  await expect(page.getByRole("button", { name: "Review & reapply", exact: true })).toBeDisabled();
  await page.unroute("**/api/v2/auth/session");
  data.apply_status = { id: "pending_apply", state: "reconciliation_required", can_retry: true };
  await page.reload();
  await expect(page.getByRole("button", { name: "Review & reapply", exact: true })).toBeDisabled();
  await expect(page.locator("#apply-attention")).toBeVisible();
  expect(requests.some(request => request.path.endsWith("/apply-preview") || request.path.endsWith("/apply"))).toBe(false);
});

test("An older finalized Apply does not hide a new draft or its preparation status", async ({ page }) => {
  const requests = await mockDaily(page, { applyStatus: { state: "finalized" } });
  const data = dailyResponse("2026-09-08", { revisionId: "revision_2", origin: "structured_edit", applyStatus: { state: "finalized" } });
  data.current_revision.revision_number = 2;
  data.generation_attempt = { id: "failed_attempt", state: "failed", stage: "complete", error: "Model unavailable", started_at: "2026-09-08T09:00:00Z" };
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await page.route("**/api/v2/daily/2026-09-08/apply-preview", route => route.fulfill({ json: {
    revision_id: "revision_2", revision_content_hash: "a".repeat(64),
    destination_path: data.destination_path, block_id: "day_fixture",
    previous_block: "Old", next_block: "New recap", will_create_note: false
  } }));
  await openDaily(page);
  await expect(page.locator("#status")).toContainText("Revision 2");
  await expect(page.locator("#status")).not.toContainText("Applied to Markdown");
  await expect(page.locator("#write-status")).toHaveText("Nothing is written yet");
  await expect(page.locator("#generation-status")).toBeVisible();
  await expect(page.locator("#apply-attention")).toBeHidden();
  await page.getByRole("button", { name: "Review & save", exact: true }).click();
  await expect(page.locator("#apply-dialog")).toBeVisible();
  await expect(page.locator("#apply-after")).toHaveText("New recap");
  expect(requests.some(request => request.path.endsWith("/apply") && request.method === "POST")).toBe(false);
});

test("Needs attention lists incomplete days without restoring the day rail", async ({ page }) => {
  await mockDaily(page);
  await page.route("**/api/v2/daily/overview", route => route.fulfill({ json: {
    today: "2026-09-08",
    days: [
      { local_date: "2026-09-08", status: "applied" },
      { local_date: "2026-09-07", status: "generation_failed" },
      { local_date: "2026-09-06", status: "in_review" },
    ],
  } }));
  await page.route("**/api/v2/daily/2026-09-07", route => route.fulfill({ json: dailyResponse("2026-09-07") }));
  await openDaily(page);
  await expect(page.locator("#attention-panel")).toBeVisible();
  await expect(page.locator("#attention-summary")).toHaveText("Needs attention (2)");
  await page.locator("#attention-panel").locator("summary").click();
  await expect(page.locator(".attention-item")).toHaveCount(2);
  await expect(page.locator(".attention-item").first()).toContainText("Generation failed");
  await page.locator(".attention-item").first().click();
  await expect(page.locator("#day")).toHaveValue("2026-09-07");
});

test("Today preserves unsaved edits on the same date and guards a different date", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  await page.locator("#edit-draft").click();
  await page.getByLabel("Workstream 1 title").fill("Keep this title");
  await page.locator("#today").click();
  await expect(page.getByLabel("Workstream 1 title")).toHaveValue("Keep this title");
  page.once("dialog", dialog => dialog.dismiss());
  await page.locator("#previous-day").click();
  await expect(page.locator("#day")).toHaveValue("2026-09-08");
  page.once("dialog", dialog => dialog.accept());
  await page.locator("#edit-draft").click();
  await page.locator("#previous-day").click();
  await expect(page.locator("#day")).toHaveValue("2026-09-07");
  await page.locator("#today").click();
  await expect(page.locator("#day")).toHaveValue("2026-09-08");
});

test("Quiet Daily keeps one column and groups draft actions on desktop and mobile", async ({ page }, testInfo) => {
  await mockDaily(page);
  await openDaily(page);
  await expect(page.getByRole("tablist")).toHaveCount(0);
  await expect(page.locator("#draft-card #review-apply")).toBeVisible();
  await expect(page.locator("#notes-card #note-quick-add input")).toBeVisible();
  await expect(page.locator("#file-details")).not.toHaveAttribute("open", "");
  await expect(page.locator("#context-card")).not.toHaveAttribute("open", "");
  const notes = await page.locator("#notes-card").boundingBox();
  const draft = await page.locator("#draft-card").boundingBox();
  expect(draft.y).toBeGreaterThan(notes.y + notes.height);
  expect(draft.width).toBe(notes.width);
  expect(draft.width).toBeLessThanOrEqual(960);
  await page.screenshot({ path: testInfo.outputPath("quiet-daily-desktop.png"), fullPage: true });
  await page.setViewportSize({ width: 390, height: 844 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("quiet-daily-mobile.png"), fullPage: true });
});

test("Empty draft and interrupted Apply keep recovery visible without empty save controls", async ({ page }, testInfo) => {
  await mockDaily(page);
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: {
    ...dailyResponse(), current_revision: null, preview_markdown: null,
    apply_status: { state: "reconciliation_required", can_retry: true },
    generation_attempt: { state: "failed", stage: "complete", error: "Model unavailable", recovery_actions: ["retry"] }
  } }));
  await openDaily(page);
  await expect(page.locator("#draft-save")).toBeHidden();
  await expect(page.locator("#file-details")).toBeHidden();
  await expect(page.locator("#draft-card #generation-status")).toBeVisible();
  await expect(page.locator("#draft-card #retry-apply")).toBeVisible();
  await expect(page.locator("#retry-generation")).toBeVisible();
  await showFailureDetails(page);
  await page.locator("#browse-activity").click();
  await expect(page.locator("#activity-search")).toBeFocused();
  await page.screenshot({ path: testInfo.outputPath("quiet-daily-recovery.png"), fullPage: true });
});

test("Settings unchanged saves stay disabled except first policy activation", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  await settingsLink(page).click();
  await settingsSection(page, "preparation");
  await expect(page.locator("#save-automation")).toBeEnabled();
  await page.locator("#save-automation").click();
  await expect(page.locator("#automation-status")).toContainText("Saved.");
  await expect(page.locator("#save-automation")).toBeDisabled();
  await page.locator("#retention-raw").fill("0");
  await expect(page.locator("#save-automation")).toBeDisabled();
  await page.locator("#retention-raw").fill("60");
  await expect(page.locator("#save-automation")).toBeEnabled();
});

test("Brand navigation honors Settings discard and preserves Daily edits", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  await page.locator("#edit-draft").click();
  await page.getByLabel("Workstream 1 title").fill("Keep my draft");
  await settingsLink(page).click();
  await settingsSection(page, "destination");
  await page.getByLabel("Daily folder").fill("Journal");
  page.once("dialog", dialog => dialog.dismiss());
  await homeLink(page).click();
  await expect(page.locator("#settings-page")).toBeVisible();
  page.once("dialog", dialog => dialog.accept());
  await homeLink(page).click();
  await expect(page.locator("#daily-panel")).toBeVisible();
  await expect(page.getByLabel("Workstream 1 title")).toHaveValue("Keep my draft");
  await expect(page.locator("#day")).toHaveValue("2026-09-08");
});



test("History opens readable draft matches and preserves repeated Back and Forward", async ({ page }) => {
  await mockDaily(page);
  await page.route("**/api/v2/history/search?*", route => route.fulfill({ json: {
    matches: [{ local_date: "2026-09-08", kind: "draft", id: "revision_1", target: "source:codex%2Ffedora|task:test", excerpt: "Built a predictable Daily review." }], next_cursor: null
  } }));
  await openDaily(page);
  await page.locator("#search-history").click();
  await page.locator("#history-query").fill("predictable");
  await page.locator("#history-query").press("Enter");
  await page.locator(".history-match").click();
  await expect(page.locator("#readable-draft .history-target")).toBeFocused();
  await expect(page.locator("#readable-draft mark")).toHaveText("predictable");
  await page.goBack();
  await expect(page.locator(".history-match")).toBeFocused();
  await page.goForward();
  await expect(page.locator("#readable-draft .history-target")).toBeFocused();
  expect(new URL(page.url()).searchParams.has("q")).toBe(false);
});

test("History retries failures, paginates a day and renders markup safely on mobile", async ({ page }, testInfo) => {
  await mockDaily(page);
  let failed = true;
  await page.route("**/api/v2/history/search?*", route => {
    if (failed) { failed = false; return route.fulfill({ status: 503, json: { error: "Temporary failure" } }); }
    const more = new URL(route.request().url()).searchParams.has("cursor");
    return route.fulfill({ json: { matches: [{ local_date: "2026-09-08", kind: "note", id: more ? "manual_2" : "manual_1", target: "", excerpt: "PR 9417 <img src=x onerror=alert(1)> checked" }], next_cursor: more ? null : "continue" } });
  });
  await page.setViewportSize({ width: 390, height: 844 });
  await openDaily(page);
  await page.locator("#search-history").click();
  await page.locator("#history-query").fill("PR 9417");
  await page.locator("#history-query").press("Enter");
  await expect(page.locator("#history-status")).toContainText("Search failed");
  await page.locator("#history-query").press("Enter");
  await expect(page.locator(".history-match")).toHaveCount(1);
  await page.locator("#history-more").click();
  await expect(page.locator(".history-match")).toHaveCount(2);
  await expect(page.locator("#history-results h3")).toHaveCount(1);
  await expect(page.locator("#history-results img")).toHaveCount(0);
  await expect(page.locator("#history-more")).not.toBeVisible();
  await expect(page.locator("#close-history")).toBeInViewport();
  await page.screenshot({ path: testInfo.outputPath("history-mobile.png") });
});

async function mockFailedAutomationRun(page) {
  await page.route("**/api/v2/settings/automation", route => route.fulfill({ json: {
    settings: { enabled: false, generation_time: "00:15", catch_up_days: 7, raw_retention_days: 30, audit_retention_days: 365, recovery_retention_days: 30 },
    saved: false,
    recent_runs: [{ local_date: "2026-09-07", state: "failed", attempts: 1, last_error: "Preparation failed" }]
  } }));
}

test("Opening the draft editor without changes does not prompt when changing days", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  await page.locator("#edit-draft").click();
  const dialogs = [];
  page.on("dialog", async dialog => { dialogs.push(dialog.message()); await dialog.dismiss(); });
  await page.locator("#day").fill("2026-09-07");
  await page.locator("#day").dispatchEvent("change");
  await expect(page.locator("#day-title")).toContainText("September 7");
  expect(dialogs).toEqual([]);
});

test("Canceling browser Back restores the URL and preserves dirty draft text", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  await page.locator("#day").fill("2026-09-07");
  await page.locator("#day").dispatchEvent("change");
  await expect(page.locator("#day-title")).toContainText("September 7");
  await page.locator("#edit-draft").click();
  await page.locator("#candidate .title-input").fill("Unsaved work");
  page.once("dialog", dialog => dialog.dismiss());
  await page.evaluate(() => history.back());
  await expect(page).toHaveURL(/date=2026-09-07/);
  await expect(page.locator("#candidate .title-input")).toHaveValue("Unsaved work");
  await expect(page.locator("#day")).toHaveValue("2026-09-07");
});

test("Settings Open day leaves the page and navigates back to Daily", async ({ page }) => {
  await mockDaily(page);
  await mockFailedAutomationRun(page);
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);
  await expect(page.locator("#knowledge-panel")).toBeVisible();
  await settingsLink(page).click();
  await settingsSection(page, "preparation");
  await page.locator("#automation-history > summary").click();
  await page.getByRole("button", { name: "Open day", exact: true }).click();
  await expect(page.locator("#settings-page")).not.toBeVisible();
  await expect(page.locator("#daily-panel")).toBeVisible();
  await expect(page.locator("#day")).toHaveValue("2026-09-07");
  await expect(page.locator("#day-title")).toContainText("September 7, 2026");
  await expect(page).toHaveURL(/date=2026-09-07/);
});

test("Settings Retry now does not generate after canceled dirty navigation", async ({ page }) => {
  const requests = await mockDaily(page);
  await mockFailedAutomationRun(page);
  await openDaily(page);
  await page.locator("#edit-draft").click();
  await page.getByLabel("Workstream 1 title").fill("Keep my draft title");
  await settingsLink(page).click();
  await settingsSection(page, "preparation");
  await page.locator("#automation-history > summary").click();
  page.once("dialog", dialog => dialog.dismiss());
  await page.getByRole("button", { name: "Retry now", exact: true }).click();
  await expect(page.locator("#day")).toHaveValue("2026-09-08");
  expect(requests.filter(request => request.method === "POST" && request.path.endsWith("/generate"))).toEqual([]);
  await expect(page.getByLabel("Workstream 1 title")).toHaveValue("Keep my draft title");
});

test("Browser Back and Forward restore the selected Daily date without reloading", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);
  const documentRequests = requests.filter(request => request.path === "/").length;
  await page.locator("#previous-day").click();
  await expect(page.locator("#day-title")).toContainText("September 7, 2026");
  await page.locator("#previous-day").click();
  await expect(page.locator("#day-title")).toContainText("September 6, 2026");
  await page.goBack();
  await expect(page.locator("#day")).toHaveValue("2026-09-07");
  await expect(page.locator("#day-title")).toContainText("September 7, 2026");
  await page.goBack();
  await expect(page.locator("#day-title")).toContainText("September 8, 2026");
  await page.goForward();
  await expect(page.locator("#day-title")).toContainText("September 7, 2026");
  expect(requests.filter(request => request.path === "/")).toHaveLength(documentRequests);
});

test("Reference notes has an explicit return to the same Daily draft and preserves edits", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  await page.locator("#edit-draft").click();
  await page.getByLabel("Workstream 1 title").fill("Keep while browsing references");
  await settingsLink(page).click();
  await openReference(page);
  await expect(page.locator("#knowledge-panel")).toBeVisible();
  await dailyLink(page).click();
  await expect(page.locator("#daily-panel")).toBeVisible();
  await expect(page.locator("#day")).toHaveValue("2026-09-08");
  await expect(page.getByLabel("Workstream 1 title")).toHaveValue("Keep while browsing references");
});

test("Canceling navigation keeps Daily edits and the current URL", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  await page.locator("#edit-draft").click();
  await page.getByLabel("Workstream 1 title").fill("Do not lose this title");
  page.once("dialog", dialog => dialog.dismiss());
  await page.locator("#previous-day").click();
  await expect(page.locator("#day")).toHaveValue("2026-09-08");
  await expect(page).toHaveURL(/date=2026-09-08/);
  await expect(page.getByLabel("Workstream 1 title")).toHaveValue("Do not lose this title");
});

test("A delayed previous day response cannot replace the newly selected day", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  let releasePrevious;
  const previousGate = new Promise(resolve => { releasePrevious = resolve; });
  let previousStarted;
  const started = new Promise(resolve => { previousStarted = resolve; });
  await page.route("**/api/v2/daily/2026-09-07", async route => {
    previousStarted();
    await previousGate;
    await route.fulfill({ json: dailyResponse("2026-09-07") });
  });
  await page.locator("#previous-day").click();
  await started;
  await page.locator("#previous-day").click();
  await expect(page.locator("#day-title")).toContainText("September 6, 2026");
  const staleResponse = page.waitForResponse(response => new URL(response.url()).pathname === "/api/v2/daily/2026-09-07");
  releasePrevious();
  await staleResponse;
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  await expect(page.locator("#day-title")).toContainText("September 6, 2026");
  await expect(page.locator("#day")).toHaveValue("2026-09-06");
  await expect(page.locator("#destination")).toContainText("2026-09-06");
});

test("A failed day load blocks mutations until retry loads that day", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  let fail = true;
  await page.route("**/api/v2/daily/2026-09-07", route => route.fulfill(fail
    ? { status: 503, json: { error: "Day temporarily unavailable" } }
    : { json: dailyResponse("2026-09-07") }));
  await page.locator("#previous-day").click();
  await expect(page.locator("#day-load-status")).toBeVisible();
  await expect(page.locator("#generate")).toBeDisabled();
  await expect(page.locator("#note-quick-add input")).toBeDisabled();
  fail = false;
  await page.locator("#retry-day-load").click();
  await expect(page.locator("#day-title")).toContainText("September 7, 2026");
  await expect(page.locator("#generate")).toBeEnabled();
  await expect(page.locator("#note-quick-add input")).toBeEnabled();
});

test("Browser Back closes Settings and returns focus without leaving Daily", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  await settingsLink(page).click();
  await expect(page.locator("#settings-page")).toBeVisible();
  await page.goBack();
  await expect(page.locator("#settings-page")).not.toBeVisible();
  await expect(page.locator("#daily-panel")).toBeVisible();
  await expect(page.locator("#day")).toHaveValue("2026-09-08");
  await expect(settingsLink(page)).toBeFocused();
});

test("Dirty Settings cancel leaving while Escape does not leave a full page", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);
  await settingsLink(page).click();
  await settingsSection(page, "destination");
  await page.locator("#setting-daily-root").fill("Unsaved journal");
  page.once("dialog", dialog => dialog.dismiss());
  await dailyLink(page).click();
  await expect(page.locator("#settings-page")).toBeVisible();
  await expect(page.locator("#setting-daily-root")).toHaveValue("Unsaved journal");
  await page.keyboard.press("Escape");
  await expect(page.locator("#settings-page")).toBeVisible();
  await expect(page.locator("#setting-daily-root")).toHaveValue("Unsaved journal");
  page.once("dialog", dialog => dialog.accept());
  await dailyLink(page).click();
  await expect(page.locator("#settings-page")).not.toBeVisible();
  await expect(settingsLink(page)).toBeFocused();
  expect(requests.filter(request => request.method === "PUT" && request.path === "/api/v2/settings/workspace")).toEqual([]);
});

test("Dirty collection cancel Close and Escape without losing folder choices", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);
  await page.getByText("Saved links and setup", { exact: true }).click();
  await page.getByRole("button", { name: "New collection", exact: true }).click();
  await page.locator("#collection-folder").fill("Products/Unsaved");
  page.once("dialog", dialog => dialog.dismiss());
  await page.locator("#close-collection").click();
  await expect(page.locator("#collection-dialog")).toBeVisible();
  await expect(page.locator("#collection-folder")).toHaveValue("Products/Unsaved");
  page.once("dialog", dialog => dialog.dismiss());
  await page.keyboard.press("Escape");
  await expect(page.locator("#collection-dialog")).toBeVisible();
  await expect(page.locator("#collection-folder")).toHaveValue("Products/Unsaved");
  page.once("dialog", dialog => dialog.accept());
  await page.locator("#cancel-collection").click();
  await expect(page.locator("#collection-dialog")).not.toBeVisible();
  await expect(page.locator("#knowledge-panel")).toBeVisible();
  expect(requests.filter(request => request.method === "POST" && request.path === "/api/v2/knowledge/collections")).toEqual([]);
});

test("Settings read-only controls become editable after unlocking", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  let locked = true;
  await page.route("**/api/v2/auth/session", route => route.fulfill({ json: { authenticated: true, csrf_token: locked ? null : "csrf_fixture" } }));
  await page.reload();
  await settingsLink(page).click();
  await expect(page.locator("#settings-readonly")).toBeVisible();
  await settingsSection(page, "destination");
  await expect(page.getByLabel("Daily folder")).toBeDisabled();
  locked = false;
  await page.locator("#unlock").click();
  await page.getByLabel("Owner secret").fill("fixture owner secret");
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.locator("#settings-page")).toBeVisible();
  await expect(page.locator("#settings-readonly")).toBeHidden();
  await expect(page.getByLabel("Daily folder")).toBeEnabled();
  await settingsSection(page, "destination");
  await expect(page.getByLabel("Daily folder")).toBeEnabled();
  await expect(page.locator("#save-settings")).toBeDisabled();
});

test("Settings sections preserve independent edits and saves", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  await settingsLink(page).click();
  await settingsSection(page, "destination");
  await page.getByLabel("Daily folder").fill("Journal");
  await settingsSection(page, "preparation");
  await page.getByLabel("Preparation time").fill("06:45");
  await page.locator("#save-automation").click();
  await expect(page.locator("#automation-status")).toContainText("Saved");
  await expect(page.locator('[data-settings-link="sync"]')).toContainText("Unsaved");
  await expect(page.locator('[data-settings-link="draft"]')).not.toContainText("Unsaved");
  page.once("dialog", dialog => dialog.dismiss());
  await dailyLink(page).click();
  await expect(page.locator("#settings-page")).toBeVisible();
  await settingsSection(page, "destination");
  await expect(page.getByLabel("Daily folder")).toHaveValue("Journal");
  await page.getByRole("button", { name: "Preview destination" }).click();
  await page.locator("#save-settings").click();
  await expect(page.locator("#settings-preview")).toContainText("Destination saved");
  await expect(page.locator("#settings-preview")).toBeFocused();
  await dailyLink(page).click();
  await expect(page.locator("#daily-app")).toBeVisible();
});

test("Settings section routes reload and mobile selection keeps focus", async ({ page }, testInfo) => {
  await mockDaily(page);
  await openDaily(page);
  await settingsLink(page).click();
  await settingsSection(page, "destination");
  await expect(page).toHaveURL(/settings\?section=sync/);
  await page.reload();
  await expect(page.locator("#settings-form")).toBeVisible();
  await expect(page.locator("#settings-title")).toBeFocused();
  await page.screenshot({ path: testInfo.outputPath("settings-desktop.png"), fullPage: true });
  await page.setViewportSize({ width: 390, height: 844 });
  await settingsSection(page, "agents");
  await expect(page).toHaveURL(/settings\?section=agents/);
  await settingsSection(page, "sync");
  await page.getByLabel("Daily folder").fill("Journal");
  await page.getByRole("button", { name: "Open navigation" }).click();
  await expect(page.locator('[data-settings-link="sync"]')).toContainText("Unsaved");
  await page.screenshot({ path: testInfo.outputPath("settings-mobile.png"), fullPage: true });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test("Settings destination edits invalidate preview without saving other sections", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);
  await settingsLink(page).click();
  await settingsSection(page, "destination");
  await page.getByRole("button", { name: "Preview destination" }).click();
  await expect(page.locator("#save-settings")).toBeDisabled();
  await page.getByLabel("Daily folder").fill("Journal preview");
  await page.getByRole("button", { name: "Preview destination" }).click();
  await expect(page.locator("#save-settings")).toBeEnabled();
  await page.getByLabel("Daily folder").fill("Journal");
  await expect(page.locator("#save-settings")).toBeDisabled();
  await settingsSection(page, "preparation");
  await page.getByLabel("Preparation time").fill("06:45");
  await page.locator("#save-automation").click();
  await expect(page.locator("#automation-status")).toContainText("Saved.");
  await settingsSection(page, "destination");
  await expect(page.getByLabel("Daily folder")).toHaveValue("Journal");
  await expect(page.locator('[data-settings-link="sync"]')).toContainText("Unsaved");
  expect(requests.filter(request => request.method === "PUT" && request.path === "/api/v2/settings/workspace")).toHaveLength(0);
});

test("Settings migration preserves unsaved preparation values", async ({ page }) => {
  page.on("dialog", dialog => dialog.accept());
  await mockDaily(page, { migrationItems: [{ kind: "proposal_file", source_identity: "proposal_file:broken.md", status: "unparseable" }] });
  await openDaily(page);
  await settingsLink(page).click();
  await settingsSection(page, "preparation");
  await page.getByLabel("Preparation time").fill("06:45");
  await settingsSection(page, "general");
  await page.locator("#commit-migration").click();
  await expect(page.locator("#migration-summary")).toContainText("Migration completed");
  await settingsSection(page, "preparation");
  await expect(page.getByLabel("Preparation time")).toHaveValue("06:45");
  await expect(page.locator('[data-settings-link="draft"]')).toContainText("Unsaved");
});

test("Saving automation settings preserves unsaved Daily draft edits", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);
  await page.locator("#edit-draft").click();
  await page.getByLabel("Workstream 1 title").fill("Keep this title while saving settings");
  await settingsLink(page).click();
  await settingsSection(page, "preparation");
  await page.getByLabel("Prepare candidates automatically").check();
  await page.getByLabel("Preparation time").fill("06:45");
  await page.getByRole("button", { name: "Save preparation & retention" }).click();
  await expect(page.locator("#automation-status")).toContainText("Automatic preparation is on");
  await expect.poll(() => requests.filter(request => request.method === "PUT" && request.path === "/api/v2/settings/automation").length).toBe(1);
  const unexpectedDialogs = [];
  page.on("dialog", async dialog => { unexpectedDialogs.push(dialog.message()); await dialog.dismiss(); });
  await dailyLink(page).click();
  await expect(page.locator("#settings-page")).not.toBeVisible();
  await expect(page.getByLabel("Workstream 1 title")).toHaveValue("Keep this title while saving settings");
  expect(unexpectedDialogs).toEqual([]);
  expect(requests.filter(request => request.method === "PUT" && request.path.endsWith("/candidate"))).toEqual([]);
});

test("Stale scheduled errors do not override running or database recovery status",async({page})=>{
  await mockDaily(page);
  let attempt={id:"current_attempt",local_date:"2026-09-08",state:"running",stage:"requesting_model",started_at:new Date().toISOString()};
  await page.route("**/api/v2/daily/overview",route=>route.fulfill({json:{today:"2026-09-08",days:[{local_date:"2026-09-08",status:"generation_failed",schedule_error:"raw obsolete error"}],active_generation:attempt.state==="running"?attempt:null}}));
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:{...dailyResponse(),generation_attempt:attempt}}));
  await openDaily(page);
  await expect(page.locator("#generation-message")).toContainText("Writing your draft");
  await expect(page.locator("#generate")).toHaveText("Preparing draft…");
  await expect(page.locator("#notice")).not.toContainText("raw obsolete error");
  attempt={...attempt,state:"failed",stage:"complete",failure_code:"database_busy",recovery_actions:["retry"],error:"raw database detail"};
  await expect(page.locator("#generation-message")).toContainText("The database was busy. Your notes, activity and earlier draft are unchanged.",{timeout:8000});
  await expect(page.getByRole("button",{name:"Try again",exact:true})).toBeEnabled();
  await expect(page.locator("#notice")).not.toContainText("raw obsolete error");
  await expect(page.locator("#generation-error-text")).toBeHidden();
  await expect(page.locator("#readable-draft")).toContainText("Built a predictable Daily review.");
});

test("Daily shows completed groups, sequential fallback and saving as distinct stages",async({page})=>{
  await mockDaily(page);
  let stage="requesting_model";let completed=0;
  const attempt=()=>({id:"progress_1",local_date:"2026-09-08",state:"running",stage,completed_groups:completed,total_groups:4,reference_mode:"configured",started_at:new Date().toISOString(),timeout_seconds:120});
  await page.route("**/api/v2/daily/overview",route=>route.fulfill({json:{today:"2026-09-08",days:[],active_generation:attempt()}}));
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:{...dailyResponse(),generation_attempt:attempt()}}));
  await openDaily(page);
  await expect(page.locator("#generation-message")).toContainText("step 1 of 4");
  stage="requesting_model_fallback";completed=2;
  await expect(page.locator("#generation-message")).toContainText("Writing your draft in smaller parts… · step 3 of 4",{timeout:8000});
  stage="saving";completed=4;
  await expect(page.locator("#generation-message")).toContainText("Saving your draft… · step 4 of 4",{timeout:8000});
  await expect(page.locator("#generate")).toBeDisabled();
});

test("Daily retries invalid references for one attempt and labels the resulting revision",async({page})=>{
  const requests=await mockDaily(page);
  let attempt={id:"invalid_refs",local_date:"2026-09-08",state:"failed",stage:"complete",failure_code:"reference_context_invalid",recovery_actions:["retry_without_references"],reference_mode:"configured",error:"Reference digest mismatch",started_at:new Date().toISOString()};
  let done=false;const bodies=[];
  await page.route("**/api/v2/daily/overview",route=>route.fulfill({json:{today:"2026-09-08",days:[],active_generation:attempt.state==="running"?attempt:null}}));
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:{...dailyResponse("2026-09-08",{revisionId:done?"without_refs":"revision_1"}),revision_reference_mode:done?"none":"configured",generation_attempt:attempt}}));
  await page.route("**/api/v2/daily/2026-09-08/generate",route=>{bodies.push(route.request().postDataJSON());attempt={...attempt,id:"retry_none",state:"running",stage:"requesting_model",reference_mode:"none",failure_code:null,recovery_actions:[],error:null};return route.fulfill({status:202,json:{attempt}});});
  await openDaily(page);
  await expect(page.locator("#generation-message")).toContainText("Reference notes need attention");
  await expect(page.locator("#generation-error-text")).toBeHidden();
  await page.getByRole("button",{name:"Edit draft",exact:true}).click();
  await page.getByLabel("Workstream 1 title").fill("Preserve my pending edit");
  await page.getByRole("button",{name:"Retry without reference notes",exact:true}).click();
  await expect(page.getByLabel("Workstream 1 title")).toHaveValue("Preserve my pending edit");
  expect(bodies).toHaveLength(0);
  page.once("dialog",dialog=>dialog.accept());
  await page.getByRole("button",{name:"Cancel editing",exact:true}).click();
  await page.getByRole("button",{name:"Retry without reference notes",exact:true}).click();
  await expect(page.locator("#generation-message")).toContainText("Without reference notes");
  await expect(page.locator("#notice")).not.toContainText("preparation started");
  expect(bodies).toEqual([{replace_edited:false,preparation_mode:"semantic",reference_mode:"none"}]);
  await expect(page.locator("#revision-reference-mode")).toBeHidden();
  done=true;attempt={...attempt,state:"succeeded",stage:"complete"};
  await expect(page.locator("#revision-reference-mode")).toBeVisible({timeout:8000});
  attempt={...attempt,state:"failed",reference_mode:"configured",failure_code:"generation_failed"};
  await page.reload();
  await expect(page.locator("#revision-reference-mode")).toContainText("Generated without reference notes");
  expect(requests.filter(request=>request.method!=="GET"&&(request.path.includes("/settings/")||request.path.includes("/knowledge/")))).toHaveLength(0);
});

test("Daily explains a legacy failed preparation without an attempt record",async({page})=>{
  await mockDaily(page);
  await page.route("**/api/v2/daily/2026-09-08",route=>{const data=dailyResponse();data.current_revision=null;data.generation_attempt=null;data.day.generation_status="failed";return route.fulfill({json:data});});
  await openDaily(page);
  await expect(page.locator("#generation-status")).toBeVisible();
  await expect(page.locator("#generation-message")).toContainText("The last attempt didn't finish. Your notes, activity and earlier draft are unchanged.");
  await expect(page.getByRole("button",{name:"Try again",exact:true})).toBeEnabled();
  await expect(page.getByRole("button",{name:"Cancel",exact:true})).toBeHidden();
});

test("Copy draft uses the reviewed preview and disables copying unsaved edits",async({page})=>{
  const requests=await mockDaily(page);await openDaily(page);
  await page.evaluate(()=>Object.defineProperty(navigator,"clipboard",{configurable:true,value:{writeText:async text=>{window.copiedDraft=text;}}}));
  await page.getByRole("button",{name:"Copy summary",exact:true}).click();
  await expect.poll(()=>page.evaluate(()=>window.copiedDraft)).toBe(dailyResponse().preview_markdown);
  await expect(page.locator("#notice")).toContainText("Review and Markdown file state are unchanged");
  await page.getByRole("button",{name:"Edit draft",exact:true}).click();
  await page.getByLabel("Workstream 1 title").fill("Unsaved title");
  await expect(page.getByRole("button",{name:"Copy summary",exact:true})).toBeDisabled();
  expect(requests.filter(request=>request.path.endsWith("/apply")&&request.method==="POST")).toHaveLength(0);
});

test("Readable drafts honor evidence decisions and preserve references and questions",async({page})=>{
  await mockDaily(page);
  let disposition="omit";
  await page.route("**/api/v2/daily/2026-09-08",route=>{const data=dailyResponse("2026-09-08",{evidenceDisposition:disposition});const workstream=data.current_revision.content.workstreams[0];data.current_revision.content.workstreams.push({...workstream,id:"kept",title:"Retained work",canonical_links:["Products/Alpha.md"],outcome:[{text:"Keep this supported fact",evidence_event_ids:["evt_keep"]}]});data.current_revision.content.open_questions=["Who owns the follow-up?"];return route.fulfill({json:data});});
  await openDaily(page);
  for(const choice of ["omit","duplicate_of","superseded_by"]){disposition=choice;await page.reload();await expect(page.locator("#readable-draft")).not.toContainText("Built a predictable Daily review.");await expect(page.locator("#readable-draft")).not.toContainText("Daily workflow");await expect(page.locator("#readable-draft")).toContainText("Keep this supported fact");await expect(page.locator("#readable-draft")).toContainText("Products/Alpha.md");await expect(page.locator("#readable-draft")).toContainText("Who owns the follow-up?");}
});

test("Readable mapped clauses align with Copy and Apply after evidence exclusions",async({page})=>{
  await mockDaily(page);
  let disposition="omit";
  const alpha="09:00Z: Alpha check passed.";
  const beta="10:00Z: Beta check passed.";
  await page.route("**/api/v2/daily/2026-09-08",route=>{
    const data=dailyResponse("2026-09-08",{evidenceDisposition:disposition});
    data.current_snapshot.event_ids.push("evt_keep");
    data.current_snapshot_evidence.push({event_id:"evt_keep",available:true,disposition:"include"});
    data.current_revision.content.workstreams[0].outcome=[
      {text:`${alpha}; ${beta}`,evidence_event_ids:["evt_1","evt_keep"],source_clauses:[{text:alpha,evidence_event_id:"evt_1"},{text:beta,evidence_event_id:"evt_keep"}]},
      {text:"Legacy mixed-source prose",evidence_event_ids:["evt_1","evt_keep"]},
      {text:"Malformed mapped prose",evidence_event_ids:["evt_keep"],source_clauses:[{text:"Different text",evidence_event_id:"evt_keep"}]}
    ];
    data.preview_markdown=`### Automated activity\n\n- **Outcome:** ${beta}`;
    return route.fulfill({json:data});
  });
  await page.route("**/api/v2/daily/2026-09-08/apply-preview",route=>route.fulfill({json:{workspace_id:"workspace_fixture",revision_id:"revision_1",destination_path:"Journal/day.md",block_id:"day_fixture",next_block:`<!-- log-inbox:daily:day_fixture:begin -->\n${beta}\n<!-- log-inbox:daily:day_fixture:end -->`,previous_block:null}}));
  await openDaily(page);
  for(const choice of ["omit","duplicate_of","superseded_by"]){
    disposition=choice;await page.reload();
    const draft=page.locator("#readable-draft");
    await expect(draft).toContainText(beta);await expect(draft).not.toContainText(alpha);
    await expect(draft).not.toContainText("Legacy mixed-source prose");await expect(draft).not.toContainText("Malformed mapped prose");
    await page.evaluate(()=>Object.defineProperty(navigator,"clipboard",{configurable:true,value:{writeText:async text=>{window.copiedDraft=text;}}}));
    await page.getByRole("button",{name:"Copy summary",exact:true}).click();
    await expect.poll(()=>page.evaluate(()=>window.copiedDraft)).toContain(beta);
    expect(await page.evaluate(()=>window.copiedDraft)).not.toContain(alpha);
    await page.getByRole("button",{name:"Review & save"}).click();
    await expect(page.locator("#apply-after")).toContainText(beta);await expect(page.locator("#apply-after")).not.toContainText(alpha);
    await page.getByRole("button",{name:"Close Apply preview"}).click();
  }
});

test("Readable mapped activity clauses use the same exclusion rules",async({page})=>{
  await mockDaily(page);
  let disposition="omit";
  await page.route("**/api/v2/daily/2026-09-08",route=>{
    const data=dailyResponse("2026-09-08",{evidenceDisposition:disposition});
    data.current_revision.content={schema_version:2,manual_entry_ids:[],open_questions:[],workstreams:[{id:"activity",title:"Reported activity",evidence_event_ids:["evt_1","kept"],activity:[
      {text:"Excluded source clause; Retained source clause",evidence_event_ids:["evt_1","kept"],source_clauses:[{text:"Excluded source clause",evidence_event_id:"evt_1"},{text:"Retained source clause",evidence_event_id:"kept"}]},
      {text:"Legacy mixed activity",evidence_event_ids:["evt_1","kept"]}
    ]}]};
    return route.fulfill({json:data});
  });
  await openDaily(page);
  for(const choice of ["omit","duplicate_of","superseded_by"]){
    disposition=choice;await page.reload();
    await expect(page.locator("#readable-draft")).toContainText("Retained source clause");
    await expect(page.locator("#readable-draft")).not.toContainText("Excluded source clause");
    await expect(page.locator("#readable-draft")).not.toContainText("Legacy mixed activity");
  }
});

test("Source reports stay collapsed, historical and read-only through edits",async({page})=>{
  const requests=await mockDaily(page);
  const data=dailyResponse();
  const work=data.current_revision.content.workstreams[0];
  const report=(text,id)=>({original_field:"follow_up",fact:{text,evidence_event_ids:[id],source_clauses:[{text,evidence_event_id:id}]}});
  work.reported_history=[report("2026-09-08 09:00Z: Earlier acceptance was pending.","evt_1"),report("Excluded report.","excluded")];
  data.current_snapshot_evidence.push({event_id:"excluded",disposition:"omit"});
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:data}));
  await openDaily(page);
  const reports=page.locator("#readable-draft details").filter({hasText:"Source reports"});
  await expect(reports).not.toHaveAttribute("open", "");
  await reports.locator("summary").click();
  await expect(reports).toContainText("Earlier acceptance was pending.");
  await expect(reports).toContainText("not current actions");
  await expect(reports).not.toContainText("Excluded report.");
  await page.evaluate(()=>Object.defineProperty(navigator,"clipboard",{configurable:true,value:{writeText:async text=>{window.copiedDraft=text;}}}));
  await page.getByRole("button",{name:"Copy summary",exact:true}).click();
  await expect.poll(()=>page.evaluate(()=>window.copiedDraft)).toContain("Built a predictable Daily review.");
  expect(await page.evaluate(()=>window.copiedDraft)).not.toContain("Earlier acceptance was pending.");
  await page.getByRole("button",{name:"Edit draft",exact:true}).click();
  await expect(page.locator('#candidate textarea[data-field="reported_history"]')).toHaveCount(0);
  await page.getByLabel("Workstream 1 title").fill("Owner title");
  await page.getByRole("button",{name:"Save edits"}).click();
  await expect.poll(()=>requests.filter(r=>r.method==="PUT"&&r.path.endsWith("/candidate")).length).toBe(1);
  expect(requests.find(r=>r.method==="PUT"&&r.path.endsWith("/candidate")).body.content.workstreams[0].reported_history).toEqual(work.reported_history);
});

test("Mapped fact edits clear only the changed provenance map",async({page})=>{
  const requests=await mockDaily(page);
  const data=dailyResponse();
  const clauses=[{text:"Built a predictable Daily review.",evidence_event_id:"evt_1"}];
  data.current_revision.content.workstreams[0].outcome[0].source_clauses=clauses;
  const validationText="Checked\r\nthe\rworkflow.";
  data.current_revision.content.workstreams[0].validation=[{text:validationText,evidence_event_ids:["evt_1"],source_clauses:[{text:validationText,evidence_event_id:"evt_1"}]}];
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:data}));
  await openDaily(page);
  await page.getByRole("button",{name:"Edit draft",exact:true}).click();
  await page.getByLabel("Workstream 1 title").fill("Owner title");
  await page.getByRole("button",{name:"Save edits"}).click();
  await expect.poll(()=>requests.filter(request=>request.method==="PUT"&&request.path.endsWith("/candidate")).length).toBe(1);
  const unchanged=requests.filter(request=>request.method==="PUT"&&request.path.endsWith("/candidate"))[0].body.content.workstreams[0];
  expect(unchanged.outcome[0].source_clauses).toEqual(clauses);
  expect(unchanged.validation[0].text).toBe(validationText);
  expect(unchanged.validation[0].source_clauses).toEqual(data.current_revision.content.workstreams[0].validation[0].source_clauses);
  await expect(page.getByRole("button",{name:"Edit draft",exact:true})).toBeVisible();
  await page.getByRole("button",{name:"Edit draft",exact:true}).click();
  await page.locator('#candidate textarea[data-field="outcome"]').fill("Owner rewrote the result.");
  await page.getByRole("button",{name:"Save edits"}).click();
  await expect.poll(()=>requests.filter(request=>request.method==="PUT"&&request.path.endsWith("/candidate")).length).toBe(2);
  const edited=requests.filter(request=>request.method==="PUT"&&request.path.endsWith("/candidate"))[1].body.content.workstreams[0];
  expect(edited.outcome[0].text).toBe("Owner rewrote the result.");
  expect(edited.outcome[0]).not.toHaveProperty("source_clauses");
  expect(edited.validation[0].source_clauses).toEqual(unchanged.validation[0].source_clauses);
});

test("Reviewed fact projection rejects malformed maps and preserves legacy evidence rules",()=>{
  const valid={text:"A; B",evidence_event_ids:["a","b"],source_clauses:[{text:"A",evidence_event_id:"a"},{text:"B",evidence_event_id:"b"}]};
  expect(reviewedFactText(valid,new Set())).toBe("A; B");
  expect(reviewedFactText(valid,new Set(["a"]))).toBe("B");
  expect(reviewedFactText(valid,new Set(["a","b"]))).toBeNull();
  for(const change of [
    {text:"Changed"},
    {source_clauses:[{text:"A",evidence_event_id:"a"},{text:"B",evidence_event_id:"a"}]},
    {source_clauses:[{text:"A",evidence_event_id:"a"}]},
    {source_clauses:null},
    {source_clauses:[{text:"A",evidence_event_id:"a",unexpected:true},{text:"B",evidence_event_id:"b"}]},
    {evidence_event_ids:["a","a"]},
    {text:"x".repeat(321)},
    {evidence_event_ids:["😀".repeat(65)],source_clauses:[{text:"A; B",evidence_event_id:"😀".repeat(65)}]},
  ])expect(reviewedFactText({...valid,...change},new Set())).toBeNull();
  const legacy={text:"Owner rewritten prose",evidence_event_ids:["a","b"]};
  expect(reviewedFactText(legacy,new Set())).toBe(legacy.text);
  expect(reviewedFactText(legacy,new Set(["a"]))).toBeNull();
  const unicode="😀".repeat(320);
  expect(reviewedFactText({text:unicode,evidence_event_ids:["a"],source_clauses:[{text:unicode,evidence_event_id:"a"}]},new Set())).toBe(unicode);
});

test("Daily restores running preparation, prevents duplicate starts and cancels it", async ({ page }) => {
  const requests=await mockDaily(page);
  let attempt={id:"attempt_1",local_date:"2026-09-08",state:"running",stage:"requesting_model",started_at:new Date().toISOString(),timeout_seconds:120};
  await page.route("**/api/v2/daily/overview",route=>route.fulfill({json:{today:"2026-09-08",days:[],active_generation:attempt.state==="running"?attempt:null,intake:{today_count:4,latest_received_at:new Date().toISOString(),sources:[]}}}));
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:{...dailyResponse(),generation_attempt:attempt}}));
  await page.route("**/generation/attempt_1/cancel",route=>{attempt={...attempt,state:"canceled"};return route.fulfill({json:{attempt}});});
  await openDaily(page);
  await expect(page.locator("#generation-message")).toContainText("Writing your draft");
  await expect(page.locator("#generation-message")).not.toContainText("limit");
  await expect(page.locator("#generate")).toBeDisabled();
  await expect(page.locator("#intake-status")).toContainText("4 activities received today");
  await page.reload();
  await expect(page.locator("#generate")).toBeDisabled();
  await page.getByRole("button",{name:"Cancel",exact:true}).click();
  await expect(page.locator("#generation-message")).toContainText("Cancelled");
  await expect(page.getByRole("button",{name:"Try again",exact:true})).toBeEnabled();
  expect(requests.filter(request=>request.path.endsWith("/generate"))).toHaveLength(0);
});

test("Daily waits for an accepted background draft before showing it",async({page})=>{
  await mockDaily(page);
  let attempt=null;
  let finished=false;
  await page.route("**/api/v2/daily/overview",route=>route.fulfill({json:{today:"2026-09-08",days:[],active_generation:finished?null:attempt}}));
  await page.route("**/api/v2/daily/2026-09-08",route=>{const data=dailyResponse();if(!finished){data.current_revision=null;data.preview_markdown=null;}return route.fulfill({json:{...data,generation_attempt:attempt?{...attempt,state:finished?"succeeded":"running"}:null}});});
  await page.route("**/api/v2/daily/2026-09-08/generate",route=>{attempt={id:"attempt_new",local_date:"2026-09-08",state:"running",stage:"requesting_model",started_at:new Date().toISOString()};return route.fulfill({status:202,json:{attempt}});});
  await openDaily(page);
  await page.getByRole("button",{name:"Create draft",exact:true}).click();
  await expect(page.locator("#generate")).toBeDisabled();
  await expect(page.locator("#readable-draft")).toBeHidden();
  finished=true;
  await expect(page.locator("#readable-draft")).toContainText("Built a predictable Daily review.",{timeout:8000});
  await expect(page.locator("#generation-message")).toContainText("Saved summary ready to review");
  await expect(page.getByRole("button",{name:"Review & save",exact:true})).toBeEnabled();
});

test("Daily polls a running attempt without replacing unsaved draft edits",async({page})=>{
  await mockDaily(page);
  let done=false;
  const running={id:"attempt_2",local_date:"2026-09-08",state:"running",stage:"requesting_model",started_at:new Date().toISOString()};
  await page.route("**/api/v2/daily/overview",route=>route.fulfill({json:{today:"2026-09-08",days:[],active_generation:done?null:running}}));
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:{...dailyResponse("2026-09-08",{revisionId:done?"revision_2":"revision_1"}),generation_attempt:{...running,state:done?"succeeded":"running"}}}));
  await openDaily(page);
  await expect(page.locator("#readable-draft")).toContainText("Built a predictable Daily review.");
  await expect(page.getByLabel("Workstream 1 title")).toBeHidden();
  await page.getByRole("button",{name:"Edit draft"}).click();
  await page.getByLabel("Workstream 1 title").fill("Keep my unsaved title");
  done=true;
  await expect(page.locator("#notice")).toContainText("A new draft is ready",{timeout:8000});
  await expect(page.getByLabel("Workstream 1 title")).toHaveValue("Keep my unsaved title");
});

test("Daily links a workstream reference without leaving the selected day",async({page})=>{
  const requests=await mockDaily(page,{knowledgeCollections:[knowledgeCollection()],review:knowledgeReview({unresolved:{total_count:1,identities:[{field:"product",value:"Alpha",event_count:1}]}})});
  await page.route("**/api/v2/daily/2026-09-08",route=>{const data=dailyResponse();data.automated_evidence.events[0].metadata={product:"Alpha"};return route.fulfill({json:data});});
  await openDaily(page);
  await page.getByRole("button",{name:"Add a reference note"}).click();
  await expect(page.locator("#note-search")).toHaveValue("Alpha");
  await page.locator("#note-results button").first().click();
  await page.getByRole("button",{name:"Save link",exact:true}).click();
  await expect(page.getByRole("button",{name:"Update draft",exact:true})).toBeVisible();
  await expect(page.locator("#daily-panel")).toBeVisible();
  expect(requests.filter(request=>request.path.endsWith("/generate"))).toHaveLength(0);
});

test("refocused Daily shows one date, destination, notes, and exact preview", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);

  await expect(page.getByRole("heading", { name: /Tuesday, September 8, 2026/i })).toBeVisible();
  await page.locator("#file-details > summary").click();
  await showDraftOptions(page);
  await expect(page.locator("#destination")).toContainText(/Work Log\/2026\/Sep/);
  await expect(page.getByText("Discussed the trade-off with the team.", { exact: true })).toBeVisible();
  await expect(page.getByLabel("Workstream 1 title")).toHaveValue("Daily workflow");
  await expect(page.locator("#preview")).toContainText("Built a predictable Daily review.");
  await expect(page.locator("#context-status")).toHaveText("No Knowledge");
  await expect(page.locator("#context-card")).toContainText("Daily evidence and your notes only");
  await expect(page.getByRole("button", { name: "Compare without Knowledge" })).toHaveCount(0);

  await page.getByLabel("Daily log date").fill("2026-09-07");
  await page.getByLabel("Daily log date").dispatchEvent("change");
  await expect.poll(() => requests.some(request => request.path === "/api/v2/daily/2026-09-07")).toBe(true);
  await expect(page.locator("#notice")).not.toContainText("model unavailable");
});

test("Daily includes untouched evidence and saves only optional changes", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);

  await expect(page.locator("#activity-details")).not.toHaveAttribute("open", "");
  await showActivity(page);
  const decision = page.getByLabel(/Evidence decision:/);
  await expect(decision).toHaveValue("include");
  await expect(page.getByText("All activity is included unless you omit it. No item-by-item review required.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Apply all" })).toBeDisabled();
  await page.getByRole("button", { name: "Omit all" }).click();
  await expect(decision).toHaveValue("omit");
  await page.getByRole("button", { name: "Apply all" }).click();

  await expect.poll(() => requests.find(request => request.path.endsWith("/evidence") && request.method === "PUT")?.body).toEqual({
    expected_revision_id: "revision_1",
    decisions: [{ event_id: "evt_1", disposition: "omit" }]
  });
  await expect(page.getByText("All activity is included unless you omit it. No item-by-item review required.")).toBeVisible();
  await expect(page.locator("#notice")).toContainText("Applied 1 evidence decision");
});

test("Failed preparation keeps activity scrollable, searchable and navigable", async ({ page }) => {
  await mockDaily(page);
  const data = dailyResponse();
  data.day.generation_status = "failed";
  data.current_revision = null;
  data.current_snapshot_evidence = [];
  data.automated_evidence.events = Array.from({ length: 40 }, (_, index) => ({ id: `event_${index}`, source: "codex/test", timestamp: "2026-09-08T09:00:00Z", message: `Activity ${index + 1}: investigated generation and kept the notes safe.` }));
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await openDaily(page);
  await showFailureDetails(page);
  await page.getByRole("button", { name: "Browse activity", exact: true }).click();
  await expect(page.getByLabel("Search automated activity")).toBeFocused();
  expect(await page.locator("#evidence").evaluate(node => node.scrollHeight > node.clientHeight)).toBe(true);
  await page.getByRole("button", { name: "Next activity", exact: true }).click();
  await expect(page.locator("#activity-position")).toHaveText("Item 1 of 40");
  await page.getByRole("button", { name: "Next activity", exact: true }).click();
  await expect(page.locator("#activity-position")).toHaveText("Item 2 of 40");
  await page.getByRole("button", { name: "Previous activity", exact: true }).click();
  await expect(page.locator("#activity-position")).toHaveText("Item 1 of 40");
  await page.getByLabel("Search automated activity").fill("Activity 40:");
  await expect(page.locator("#evidence .evidence-item:visible")).toHaveCount(1);
  await page.getByLabel("Search automated activity").fill("missing item");
  await expect(page.locator("#activity-empty")).toBeVisible();
  await expect(page.getByRole("button", { name: "Next activity", exact: true })).toBeDisabled();
  await page.getByLabel("Search automated activity").fill("");
  // Scrolling the activity list stays inside it; the page and the failure notice do not move.
  // (Activity sits in its own column, so the notice's exact fold position depends on fonts.)
  const pageScroll = await page.evaluate(() => scrollY);
  await page.locator("#evidence").evaluate(node => { node.scrollTop = node.scrollHeight; });
  expect(await page.evaluate(() => scrollY)).toBe(pageScroll);
  await page.locator("#generation-status").scrollIntoViewIfNeeded();
  await expect(page.locator("#generation-status")).toBeInViewport();
  await expect(page.locator("#generation-message")).toContainText("The last attempt didn't finish");
  await expect(page.getByRole("button", { name: "Try again", exact: true })).toBeVisible();
  await page.setViewportSize({ width: 390, height: 844 });
  await page.getByRole("button", { name: "Browse activity", exact: true }).click();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

test("Retry preparation starts a fresh attempt after a database failure", async ({ page }) => {
  await mockDaily(page);
  let attempt = { id: "old_failure", local_date: "2026-09-08", state: "failed", stage: "complete", error: "database is locked", started_at: "2026-09-08T07:25:00Z", finished_at: "2026-09-08T07:25:01Z" };
  let starts = 0;
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: { ...dailyResponse(), current_revision: null, generation_attempt: attempt } }));
  await page.route("**/api/v2/daily/2026-09-08/generate", route => { starts++; if(starts===1)return route.fulfill({status:409,json:{error:"The database is busy.",failure_code:"database_busy"}}); attempt = { ...attempt, id: "fresh_attempt", state: "running", stage: "preparing", error: null, finished_at: null, started_at: new Date().toISOString() }; return route.fulfill({ status: 202, json: { attempt } }); });
  await openDaily(page);
  await page.getByRole("button", { name: "Try again", exact: true }).click();
  await expect.poll(() => starts).toBe(1);
  await expect(page.locator("#generation-retry-error")).toContainText("New attempt could not start");
  await expect(page.locator("#generation-heading")).toHaveText("Couldn't write a summary this time.");
  await expect(page.locator("#generation-error-text")).toContainText("Last attempt:");
  await page.getByRole("button", { name: "Try again", exact: true }).click();
  await expect.poll(() => starts).toBe(2);
  await expect(page.locator("#generation-retry-error")).toBeHidden();
  await expect(page.locator("#generation-message")).toContainText("Gathering your activity");
  await expect(page.locator("#generation-error")).toBeHidden();
});

test("Activity record is opt-in, compact, editable and uses the existing save preview", async ({ page }) => {
  const requests = await mockDaily(page);
  const data = dailyResponse();
  data.current_revision = null;
  data.day.generation_status = "failed";
  data.generation_attempt = { id: "failed_attempt", state: "failed", stage: "complete", error: "Model unavailable", started_at: "2026-09-08T09:00:00Z" };
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({json:data}));
  await page.route("**/api/v2/daily/2026-09-08/apply-preview", route => route.fulfill({ json: {
    revision_id: data.current_revision.id,
    revision_content_hash: data.current_revision.content_hash,
    review_projection_hash: data.review_projection_hash,
    destination_path: data.destination_path,
    block_id: "day_fixture", previous_block: null,
    next_block: `<!-- log-inbox:daily:day_fixture:begin -->\n${data.preview_markdown}\n<!-- log-inbox:daily:day_fixture:end -->`,
  } }));
  data.review_projection_hash = "d".repeat(64);
  let created = 0;
  await page.route("**/api/v2/daily/2026-09-08/activity-record", route => {
    created++;
    data.current_revision={id:"activity_1",content_hash:"b".repeat(64),revision_number:1,origin:"structured_edit",content:{schema_version:2,manual_entry_ids:["manual_1"],open_questions:[],workstreams:[{id:"task_1",title:"Daily workflow",evidence_event_ids:["evt_1"],activity:[{text:"Validated the Daily workflow.",evidence_event_ids:["evt_1"]}]}]}};
    data.preview_markdown="Activity record · not AI-summarized\nValidated the Daily workflow.";
    return route.fulfill({status:201,json:data.current_revision});
  });
  await page.route("**/api/v2/daily/2026-09-08/candidate", route => {
    data.current_revision.content=route.request().postDataJSON().content;
    data.current_revision.id = "activity_2";
    data.current_revision.revision_number = 2;
    data.current_revision.content_hash = "c".repeat(64);
    data.review_projection_hash = "e".repeat(64);
    return route.fulfill({json:data.current_revision});
  });
  await openDaily(page);
  expect(created).toBe(0);
  await page.getByRole("button", {name:"Use activity list",exact:true}).click();
  await expect(page.getByRole("heading", {name:"Activity record · not AI-summarized",exact:true})).toBeVisible();
  expect(created).toBe(1);
  await expect(page.locator("#generation-status")).toBeHidden();
  await expect(page.locator("#readable-draft details.workstream")).not.toHaveAttribute("open", "");
  await expect(page.locator("#readable-draft .workstream p")).toBeHidden();
  await page.locator("#readable-draft .workstream summary").click();
  await expect(page.locator("#readable-draft .workstream p")).toHaveText("Validated the Daily workflow.");
  await page.getByRole("button", {name:"Edit draft",exact:true}).click();
  await page.locator('#candidate textarea[data-field="activity"]').fill("Checked the workflow with the team.");
  await page.getByRole("button", {name:"Save edits",exact:true}).click();
  await expect.poll(()=>data.current_revision.content.workstreams[0].activity[0].text).toBe("Checked the workflow with the team.");
  await page.reload();
  await expect(page.getByRole("heading", {name:"Activity record · not AI-summarized",exact:true})).toBeVisible();
  page.once("dialog", dialog => dialog.dismiss());
  await page.getByRole("button", {name:"Prepare structured draft",exact:true}).click();
  expect(requests.some(request=>request.path.endsWith("/generate")&&request.method==="POST")).toBe(false);
  await page.getByRole("button", {name:"Review & save",exact:true}).click();
  await expect(page.locator("#apply-dialog")).toBeVisible();
  expect(requests.some(request=>request.path.endsWith("/apply")&&request.method==="POST")).toBe(false);
});

test("Activity record is unavailable during generation or when a draft already exists", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  await expect(page.getByRole("button",{name:"Use activity list",exact:true})).toBeHidden();
  const attempt={id:"running",state:"running",local_date:"2026-09-08",stage:"preparing",started_at:new Date().toISOString()};
  await page.route("**/api/v2/daily/overview",route=>route.fulfill({json:{today:"2026-09-08",days:[],active_generation:attempt}}));
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:{...dailyResponse(),current_revision:null,generation_attempt:attempt}}));
  await page.reload();
  await expect(page.getByRole("button",{name:"Cancel",exact:true})).toBeVisible();
  await expect(page.getByRole("button",{name:"Use activity list",exact:true})).toBeHidden();
});

test("refocused login can remember this device", async ({ page }) => {
  const requests = await mockDaily(page);
  await page.goto("http://daily.log-inbox.test/?date=2026-09-08");
  await page.getByLabel("Owner secret").fill("fixture owner secret");
  await page.getByLabel("Keep me signed in on this device for 30 days").check();
  await page.getByRole("button", { name: "Sign in" }).click();

  await expect.poll(() => requests.find(request => request.path === "/api/v2/auth/login")?.body).toEqual({ owner_secret: "fixture owner secret", remember_me: true });
  await expect(page.locator("#daily-app")).toBeVisible();
});

test("refocused Daily deletes a manual note after confirmation", async ({ page }) => {
  const requests = await mockDaily(page);
  page.on("dialog", dialog => dialog.accept());
  await openDaily(page);

  await page.locator(".manual-item").getByRole("button", { name: "Delete" }).click();

  await expect.poll(() => requests.some(request => request.path.endsWith("/manual/manual_1") && request.method === "DELETE")).toBe(true);
  await expect(page.getByText("No notes for this day yet.")).toBeVisible();
  await expect(page.locator("#notice")).toContainText("Manual note deleted");
});

test("refocused settings explains and commits reviewed legacy migration", async ({ page }) => {
  const requests = await mockDaily(page, { migrationItems: [{ kind: "proposal_file", source_identity: "proposal_file:broken.md", status: "unparseable" }] });
  page.on("dialog", dialog => dialog.accept());
  await openDaily(page);

  await settingsLink(page).click();
  await expect(page.locator("#migration-box > summary")).toHaveText("Older data migration");
  await expect(page.getByText(/Creates a verified database backup/i)).toBeVisible();
  await page.getByRole("button", { name: "Complete migration" }).click();

  await expect.poll(() => requests.find(request => request.path === "/api/v2/migration/cutover" && request.method === "POST")?.body).toEqual({ operation_id: "refocus_fixture", report_digest: "f".repeat(64) });
  await expect(page.locator("#migration-summary")).toContainText("Migration completed");
  await expect(page.locator("#settings-page-notice")).toContainText("5 blocked preparation runs were queued again");
});

test("refocused Daily saves structured edits against the visible revision", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);

  await page.getByRole("button", { name: "Edit draft" }).click();
  const title = page.getByLabel("Workstream 1 title");
  await title.fill("Daily review experience");
  await page.getByRole("button", { name: "Save edits" }).click();

  await expect.poll(() => requests.find(request => request.path.endsWith("/candidate") && request.method === "PUT")?.body).toMatchObject({
    expected_revision_id: "revision_1",
    content: { workstreams: [{ title: "Daily review experience" }] }
  });
});

test("refocused Daily reviews the exact managed block before Apply", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);

  await page.getByRole("button", { name: "Review & save" }).click();
  await expect(page.getByRole("heading", { name: "Apply to Markdown" })).toBeVisible();
  await expect(page.locator("#apply-target")).toContainText("Work Log/2026/Sep");
  await expect(page.locator("#apply-before")).toContainText("Old");
  await expect(page.locator("#apply-after")).toContainText("Reviewed Daily");
  await page.getByRole("button", { name: "Confirm Apply" }).click();

  await expect.poll(() => requests.find(request => request.path.endsWith("/apply") && request.method === "POST")?.body).toMatchObject({
    expected_revision_id: "revision_1",
    destination_path: "Work Log/2026/Sep/Daily log 2026-09-08.md",
    expected_old_block_hash: "b".repeat(64),
    intended_new_block_hash: "c".repeat(64),
    expected_target_exists: true,
    expected_original_content_hash: "e".repeat(64),
    expected_updated_content_hash: "d".repeat(64)
  });
  await expect(page.locator("#notice")).toContainText("Applied to Work Log/2026/Sep");
  expect(requests.some(request => request.path.includes("/evidence") && request.method === "PUT")).toBe(false);
});

test("Review and save persists an optional omission before fetching the exact preview", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);
  await expect(page.locator("#activity-details")).not.toHaveAttribute("open", "");
  await showActivity(page);
  await page.getByLabel(/Evidence decision:/).selectOption("omit");
  await page.getByRole("button", { name: "Review & save" }).click();
  await expect(page.locator("#apply-dialog")).toBeVisible();
  const omit = requests.findIndex(request => request.path.endsWith("/evidence") && request.method === "PUT");
  const preview = requests.findIndex(request => request.path.endsWith("/apply-preview"));
  expect(omit).toBeGreaterThanOrEqual(0);
  expect(preview).toBeGreaterThan(omit);
  expect(requests[omit].body.decisions).toEqual([{event_id:"evt_1",disposition:"omit"}]);
});

test("refocused Daily restores in-memory CSRF authority from its session after reload", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);

  await page.reload();
  await expect(page.locator("#unlock")).toBeHidden();
  await expect(page.locator("#note-quick-add input")).toBeEnabled();
  await expect(page.getByLabel("Owner secret")).toBeHidden();
});

test("refocused Daily previews and saves first-run destination settings on the page", async ({ page }) => {
  const requests = await mockDaily(page, { workspaceProfile: null });
  await openDaily(page);
  await page.locator('[data-settings-link="sync"]').click();
  await page.locator("#sync-turn-on").click();

  await expect(page.getByRole("heading", { name: "Settings", exact: true })).toBeVisible();
  await page.getByLabel("Daily folder").fill("Journal");
  await page.getByLabel("File pattern").fill("{year}/{date}.md");
  await page.getByRole("button", { name: "Preview destination" }).click();
  await expect(page.locator("#settings-preview")).toContainText("Nothing has been saved or created");
  await page.getByRole("button", { name: "Save destination" }).click();

  await expect(page.locator("#settings-preview")).toContainText("Destination saved");
  
  await expect(page.getByRole("heading", { name: "Settings", exact: true })).toBeVisible();
  await expect.poll(() => requests.find(request => request.path === "/api/v2/settings/workspace" && request.method === "PUT")?.body).toMatchObject({
    settings: { daily_root: "Journal", daily_pattern: "{year}/{date}.md" },
    preview_digest: "preview_fixture",
    expected_profile_id: null
  });
});

test("refocused settings make scheduling and retention consent explicit", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);

  await settingsLink(page).click();
  await settingsSection(page, "preparation");
  await expect(page.getByText(/never writes Markdown/i)).toBeVisible();
  await expect(page.locator("#automation-status")).toContainText("inactive until you choose Save");
  await page.getByLabel("Prepare candidates automatically").check();
  await page.getByLabel("Preparation time").fill("06:45");
  await page.getByLabel("Catch-up window (days)").fill("14");
  await page.getByLabel("Raw evidence retention (days)").fill("60");
  await page.getByRole("button", { name: "Save preparation & retention" }).click();

  await expect.poll(() => requests.find(request => request.path === "/api/v2/settings/automation" && request.method === "PUT")?.body).toEqual({
    enabled: true,
    generation_time: "06:45",
    catch_up_days: 14,
    raw_retention_days: 60,
    audit_retention_days: 365,
    recovery_retention_days: 30,
    expected_updated_at: null
  });
  await expect(page.locator("#automation-status")).toContainText("Automatic preparation is on");
  await expect(page.locator("#automation-status")).toContainText("no Markdown is written automatically");
});

test("refocused Daily exposes server failures", async ({ page }) => {
  await mockDaily(page, { dailyStatus: 503 });
  await openDaily(page);

  await expect(page.locator("#day-load-status")).toContainText("Daily fixture unavailable");
});

test("refocused Daily keeps interrupted Apply visible and retryable", async ({ page }) => {
  const requests = await mockDaily(page, { applyStatus: { id: "apply_fixture", state: "reconciliation_required", failure_reason: "The destination changed during Apply.", can_retry: true } });
  await openDaily(page);

  await expect(page.getByRole("heading", { name: "Apply needs attention" })).toBeVisible();
  await expect(page.getByText("The destination changed during Apply.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Review & save" })).toBeDisabled();
  await page.getByRole("button", { name: "Verify and retry" }).click();

  await expect.poll(() => requests.some(request => request.path.endsWith("/apply/apply_fixture/retry"))).toBe(true);
  await expect(page.locator("#notice")).toContainText("Apply verified and finalized");
  await expect(page.getByRole("heading", { name: "Apply needs attention" })).toHaveCount(0);
});

test("refocused Daily confirms before replacing edits with new evidence", async ({ page }) => {
  const requests = await mockDaily(page, { origin: "structured_edit", freshness: "update_available" });
  await openDaily(page);

  page.once("dialog", dialog => dialog.dismiss());
  await page.getByRole("button", { name: "Regenerate" }).click();
  expect(requests.filter(request => request.path.endsWith("/generate"))).toHaveLength(0);

  page.once("dialog", dialog => dialog.accept());
  await page.getByRole("button", { name: "Regenerate" }).click();
  await expect.poll(() => requests.find(request => request.path.endsWith("/generate"))?.body).toEqual({
    replace_edited: true,
    preparation_mode: "source_based"
  });
});

test("refocused Daily dismisses and reopens the exact visible candidate", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);

  page.once("dialog", dialog => dialog.accept());
  await page.getByRole("button", { name: "Dismiss", exact: true }).click();
  await expect(page.getByRole("button", { name: "Reopen", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Regenerate" })).toBeDisabled();
  await expect(page.locator("#review-apply")).toBeHidden();
  await page.getByRole("button", { name: "Reopen", exact: true }).click();
  await expect(page.getByRole("button", { name: "Dismiss", exact: true })).toBeVisible();

  const dismissRequests = requests.filter(request => request.path.endsWith("/dismiss"));
  expect(dismissRequests.map(request => request.method)).toEqual(["POST", "DELETE"]);
  expect(dismissRequests[0].body).toEqual({ expected_revision_id: "revision_1" });
});

test("refocused Daily skips one late update from Activity and undoes it", async ({ page }) => {
  const requests = await mockDaily(page, { lateEvidence: true });
  await openDaily(page);

  await expect(page.locator("#activity-details")).not.toHaveAttribute("open", "");
  await showActivity(page);
  await expect(page.getByText("Late deployment evidence.").first()).toBeVisible();
  await expect(page.getByText("New since this summary")).toBeVisible();
  await page.getByRole("button", { name: "Skip", exact: true }).click();
  await expect(page.getByText("Skipped — not part of this summary")).toBeVisible();
  await expect(page.locator("#evidence-count")).toContainText("1 skipped");
  await expect(page.locator("#notice")).toContainText("Update skipped");
  await page.getByRole("button", { name: "Undo skip" }).click();
  await expect(page.getByRole("button", { name: "Skip", exact: true })).toBeVisible();

  const lateRequests = requests.filter(request => request.path.endsWith("/late-evidence/evt_late"));
  expect(lateRequests.map(request => request.method)).toEqual(["POST", "DELETE"]);
  expect(lateRequests[0].body).toEqual({ expected_revision_id: "revision_1" });
});

test("Daily new updates: Review opens the choice, Skip all clears it and Undo brings it back", async ({ page }) => {
  const requests = await mockDaily(page, { lateEvidence: true });
  await openDaily(page);

  await expect(page.locator("#status")).toContainText("1 new update");
  await expect(page.locator("#updates-notice")).toContainText("1 update arrived after this summary");
  await page.locator("#updates-review").click();
  const dialog = page.locator("#updates-dialog");
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("checkbox", { name: /Late deployment evidence/ })).toBeChecked();
  await expect(dialog.getByRole("button", { name: "Update summary with 1" })).toBeVisible();
  await dialog.getByRole("button", { name: "Skip all" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.locator("#notice")).toContainText("1 update skipped. Your summary is unchanged.");
  await expect(page.locator("#updates-notice")).toBeHidden();
  await page.locator("#notice").getByRole("button", { name: "Undo" }).click();
  await expect(page.locator("#updates-notice")).toBeVisible();

  const batch = requests.filter(request => request.path.endsWith("/late-evidence"));
  expect(batch.map(request => request.method)).toEqual(["POST", "DELETE"]);
  expect(batch[0].body).toEqual({ expected_revision_id: "revision_1", event_ids: ["evt_late"] });
});

test("Daily new updates: Review & save goes through the choice, rebuilds and opens step 2", async ({ page }) => {
  const requests = await mockDaily(page, { lateEvidence: true });
  await openDaily(page);

  await expect(page.locator("#review-apply")).toHaveText("Review 1 new update");
  await page.locator("#review-apply").click();
  const dialog = page.locator("#updates-dialog");
  await dialog.getByRole("button", { name: "Update summary with 1" }).click();
  await expect(page.locator("#rebuild-dialog")).toBeVisible();
  await expect(page.locator("#apply-dialog")).toBeHidden();
  await page.getByRole("button", { name: "Inspect later" }).click();
  await expect(page.locator("#rebuild-dialog")).toBeHidden();
  await page.locator("#review-apply").click();
  await expect(page.locator("#rebuild-dialog")).toBeVisible();
  await page.getByRole("button", { name: "Accept updated summary" }).click();
  await expect(page.locator("#apply-dialog")).toBeVisible();
  await expect(page.locator("#apply-step")).toHaveText("Step 2 of 2");
  await expect(dialog).toBeHidden();
  expect(requests.filter(request => request.path.endsWith("/generate") && request.method === "POST")).toHaveLength(1);
  expect(requests.some(request => request.path.endsWith("/late-evidence"))).toBe(false);
});

test("Needs attention opens the update choice even for the day already shown", async ({ page }) => {
  await mockDaily(page, { lateEvidence: true });
  await page.route("**/api/v2/daily/overview", route => route.fulfill({ json: { today: "2026-09-09", timezone: "Europe/Stockholm", days: [{ local_date: "2026-09-08", status: "update_available", new_evidence_count: 1, manual_entries_changed: false }] } }));
  await openDaily(page);

  const item = page.locator("#attention-list").getByRole("button", { name: /1 new update · Review/ });
  await page.locator("#attention-summary").click();
  await item.click();
  await expect(page.locator("#updates-dialog")).toBeVisible();
});

test("Daily new updates: unticking every update skips them without rebuilding", async ({ page }) => {
  const requests = await mockDaily(page, { lateEvidence: true });
  await openDaily(page);

  await page.locator("#updates-review").click();
  const dialog = page.locator("#updates-dialog");
  await dialog.getByRole("checkbox", { name: /Late deployment evidence/ }).uncheck();
  await dialog.getByRole("button", { name: "Skip this update" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.locator("#notice")).toContainText("1 update skipped");
  expect(requests.some(request => request.path.endsWith("/generate"))).toBe(false);
});

test("Daily shows frozen Knowledge links and discloses when setup changed", async ({ page }) => {
  const contextDetails = {
    status: "changed",
    message: "Knowledge links or source metadata changed. Regenerate to use the latest setup.",
    snapshot: { id: "context_1", snapshot_digest: "c".repeat(64), created_at: "2026-09-08T10:00:00Z", resolver_version: "exact-v1", used_note_count: 1, resolved_group_count: 1, diagnostics: {} },
    workstreams: [{ id: "source:codex%2Ffedora|task:test", notes: [{ path: "Products/Alpha.md", title: "Alpha", reason: "mapping", matched_fields: ["product"] }] }]
  };
  await mockDaily(page, { contextDetails });
  await openDaily(page);

  await expect(page.locator("#context-card > summary")).toContainText("Context used");
  await expect(page.locator("#context-status")).toHaveText("Setup changed");
  await expect(page.locator("#context-card")).toContainText("Canonical links only · no note text was used.");
  await expect(page.locator("#context-card")).toContainText("Daily workflow");
  await expect(page.locator("#context-card")).toContainText("Products/Alpha.md · Saved link for Product");
  await expect(page.locator("#context-card")).toContainText("Regenerate to use the latest setup");
  await expect(page.getByRole("button", { name: "Review & save" })).toBeEnabled();
});

test("Daily discloses the exact bounded Knowledge excerpt sent to a local model", async ({ page }) => {
  const requests = await mockDaily(page, { contextDetails: {
    status: "current",
    mode: "bounded_knowledge",
    message: "Knowledge links and excerpts match the frozen candidate.",
    snapshot: { id: "context_2", snapshot_digest: "d".repeat(64), created_at: "2026-09-08T10:00:00Z", resolver_version: "exact-v2", used_note_count: 1, resolved_group_count: 1, excerpt_count: 1, diagnostics: {} },
    workstreams: [{ id: "source:codex%2Ffedora|task:test", notes: [{ path: "Products/Alpha.md", title: "Alpha", reason: "saved_mapping", matched_fields: ["product"], excerpt: { id: "excerpt_alpha", text: "Alpha uses an explicit review gate.", text_digest: "e".repeat(64), reason: "canonical_note_opening" } }] }]
  } });
  await openDaily(page);

  await expect(page.locator("#context-card")).toContainText("Canonical links and bounded note excerpts informed this revision.");
  await page.locator("#context-card > summary").click();
  const excerpt = page.getByText("Excerpt sent to the model");
  await expect(excerpt).toBeVisible();
  await excerpt.click();
  await expect(page.locator("#context-card")).toContainText("Alpha uses an explicit review gate.");
  await expect(page.locator("#context-technical-text")).toContainText("1 excerpt");

  const choice = page.getByLabel("Use this note in the next generation");
  await expect(choice).toBeChecked();
  await choice.uncheck();
  await expect(page.getByText("Pending choices are not saved yet.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Regenerate", exact: true })).toBeDisabled();
  await page.getByRole("button", { name: "Regenerate with adjustments" }).click();
  const generation = requests.find(request => request.path.endsWith("/generate") && request.method === "POST");
  expect(generation.body).toEqual({
    replace_edited: false,
    preparation_mode: "semantic",
    expected_revision_id: "revision_1",
    context_exclusions: [{ workstream_id: "source:codex%2Ffedora|task:test", note_path: "Products/Alpha.md" }]
  });
});

test("Daily compares two private drafts and promotes only the owner's choice", async ({ page }) => {
  const requests = await mockDaily(page, { contextDetails: {
    status: "current",
    mode: "bounded_knowledge",
    message: "Knowledge links and excerpts match the frozen candidate.",
    snapshot: { id: "context_compare", snapshot_digest: "9".repeat(64), created_at: "2026-09-08T10:00:00Z", resolver_version: "exact-v2", used_note_count: 1, resolved_group_count: 1, excerpt_count: 1, diagnostics: {} },
    workstreams: [{ id: "source:codex%2Ffedora|task:test", notes: [{ path: "Products/Alpha.md", title: "Alpha", reason: "saved_mapping", matched_fields: ["product"], excerpt: { id: "excerpt_alpha", text: "Alpha uses an explicit review gate." } }] }]
  } });
  await openDaily(page);

  await page.locator("#context-card > summary").click();
  await page.getByRole("button", { name: "Compare without Knowledge" }).click();
  const dialog = page.getByRole("dialog", { name: "Compare Daily drafts" });
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText("two private comparison drafts from the same frozen Daily evidence");
  await expect(dialog.getByRole("heading", { name: "Draft A" })).toBeVisible();
  await expect(dialog.getByRole("heading", { name: "Draft B" })).toBeVisible();
  await expect(dialog.locator("#draft-a-preview")).toContainText("review gate and product decision");
  await expect(dialog.locator("#draft-b-preview")).toContainText("Updated the Daily workflow");
  await expect(dialog).not.toContainText("Draft A used Knowledge");

  await dialog.getByRole("group", { name: "Which draft is more useful?" }).getByLabel("Draft A").check();
  await dialog.getByRole("group", { name: "Which would take less editing?" }).getByLabel("Draft B").check();
  await dialog.getByRole("group", { name: "Continue with" }).getByLabel("Draft B").check();
  await dialog.getByLabel("Optional note").fill("B is shorter and needs less cleanup.");
  await dialog.getByRole("button", { name: "Save choice" }).click();

  await expect(dialog.getByRole("status")).toContainText("Draft A used Knowledge; Draft B did not");
  await expect(dialog.getByRole("status")).toContainText("Draft B is now your current candidate");
  const create = requests.find(request => request.path.endsWith("/context-comparisons") && request.method === "POST");
  expect(create.body).toEqual({ expected_revision_id: "revision_1" });
  const decision = requests.find(request => request.path.endsWith("/context-comparisons/comparison_1/decision") && request.method === "POST");
  expect(decision.body).toEqual({
    expected_revision_id: "revision_1",
    usefulness: "a",
    less_editing: "b",
    continue_with: "b",
    note: "B is shorter and needs less cleanup."
  });
  await dialog.getByRole("button", { name: "Done" }).click();
  await expect(page.locator("#notice")).toContainText("Comparison saved");
});

test("Daily retries comparison creation without exposing a partial pair", async ({ page }) => {
  await mockDaily(page, { comparisonFailures: 1, contextDetails: {
    status: "current",
    mode: "exact_links_only",
    message: "Knowledge links match the frozen candidate.",
    snapshot: { id: "context_retry", snapshot_digest: "8".repeat(64), created_at: "2026-09-08T10:00:00Z", resolver_version: "exact-v1", used_note_count: 1, resolved_group_count: 1, excerpt_count: 0, diagnostics: {} },
    workstreams: [{ id: "source:codex%2Ffedora|task:test", notes: [{ path: "Products/Alpha.md", title: "Alpha", reason: "saved_mapping", matched_fields: ["product"] }] }]
  } });
  await openDaily(page);

  await page.locator("#context-card > summary").click();
  await page.getByRole("button", { name: "Compare without Knowledge" }).click();
  const dialog = page.getByRole("dialog", { name: "Compare Daily drafts" });
  await expect(dialog.getByRole("status")).toContainText("Comparison could not be created: Comparison model unavailable");
  await expect(dialog.locator("#comparison-arms")).toBeHidden();
  await dialog.getByRole("button", { name: "Try again" }).click();
  await expect(dialog.getByRole("heading", { name: "Draft A" })).toBeVisible();
  await expect(dialog.getByRole("heading", { name: "Draft B" })).toBeVisible();
});

test("Daily hides comparison after the candidate has been edited", async ({ page }) => {
  await mockDaily(page, { origin: "structured_edit", contextDetails: {
    status: "current",
    mode: "bounded_knowledge",
    message: "Knowledge links and excerpts match the frozen candidate.",
    snapshot: { id: "context_edited", snapshot_digest: "7".repeat(64), created_at: "2026-09-08T10:00:00Z", resolver_version: "exact-v2", used_note_count: 1, resolved_group_count: 1, excerpt_count: 1, diagnostics: {} },
    workstreams: [{ id: "source:codex%2Ffedora|task:test", notes: [{ path: "Products/Alpha.md", title: "Alpha", reason: "saved_mapping", matched_fields: ["product"], excerpt: { id: "excerpt_alpha", text: "Alpha uses an explicit review gate." } }] }]
  } });
  await openDaily(page);

  await expect(page.getByRole("button", { name: "Compare without Knowledge" })).toHaveCount(0);
});

test("Daily can restore a previously excluded excerpt without changing its link", async ({ page }) => {
  const requests = await mockDaily(page, { contextDetails: {
    status: "current",
    mode: "bounded_knowledge",
    message: "Knowledge links and excerpts match the frozen candidate.",
    snapshot: { id: "context_3", snapshot_digest: "f".repeat(64), created_at: "2026-09-08T10:00:00Z", resolver_version: "exact-v2", used_note_count: 1, resolved_group_count: 1, excerpt_count: 0, diagnostics: {} },
    workstreams: [{ id: "source:codex%2Ffedora|task:test", notes: [{ path: "Products/Alpha.md", title: "Alpha", canonical_link: "[[Products/Alpha]]", attached: true, reason: "saved_mapping", matched_fields: ["product"], excluded: true, excerpt: null }] }]
  } });
  await mockGenerationSettings(page);
  await openDaily(page);
  await showDraftOptions(page);
  await page.locator("#generation-preparation-mode").selectOption("semantic");
  await page.locator("#generation-model-change").click();
  await page.locator("#generation-model-picker").selectOption({label:"Local / large"});

  await page.locator("#context-card > summary").click();
  await expect(page.locator("#context-card")).toContainText("Not sent for this revision.");
  const choice = page.getByLabel("Use this note in the next generation");
  await expect(choice).not.toBeChecked();
  await choice.check();
  await page.getByRole("button", { name: "Regenerate with adjustments" }).click();
  const generation = requests.find(request => request.path.endsWith("/generate") && request.method === "POST");
  expect(generation.body).toMatchObject({connection_id:"environment",model:"large"});
  expect(generation.body.context_exclusions).toEqual([]);
  expect(generation.body.expected_revision_id).toBe("revision_1");
});

test("Daily blocks Apply when a frozen Knowledge target disappeared", async ({ page }) => {
  await mockDaily(page, { contextDetails: {
    status: "invalid",
    message: "A canonical note used by this revision was removed or excluded. Regenerate before Apply.",
    snapshot: { id: "context_1", snapshot_digest: "c".repeat(64), created_at: "2026-09-08T10:00:00Z", resolver_version: "exact-v1", used_note_count: 1, resolved_group_count: 1, diagnostics: {} },
    workstreams: [{ id: "source:codex%2Ffedora|task:test", notes: [{ path: "Products/Alpha.md", title: "Alpha", reason: "mapping", matched_fields: ["product"] }] }]
  } });
  await openDaily(page);

  await expect(page.locator("#context-status")).toHaveText("Source unavailable");
  await expect(page.getByRole("button", { name: "Review & save" })).toBeDisabled();
  await expect(page.locator("#context-card")).toContainText("Regenerate before Apply");
});

test("Knowledge navigation is lazy, keyboard accessible, and URL-addressable", async ({ page }) => {
  const requests = await mockDaily(page, { knowledgeCollections: [knowledgeCollection()] });
  await openDaily(page);

  expect(requests.filter(request => request.path === "/api/v2/knowledge/collections")).toHaveLength(0);
  await settingsLink(page).click();
  const knowledge = page.locator("#knowledge-panel");
  await openReference(page);

  await expect(knowledge).toBeVisible();
  await expect(page).toHaveURL(/view=knowledge/);
  await expect(page.getByRole("heading", { name: "Reference notes" })).toBeVisible();
  await expect(page.getByRole("heading", { name: "Names to review" })).toBeVisible();
  await page.getByText("Saved links and setup", { exact: true }).click();
  await page.getByText("Source collections (1)", { exact: true }).click();
  await expect(page.getByRole("heading", { name: "Product context" })).toBeVisible();
  await expect(page.getByText("Products/Alpha", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Structure", exact: true })).toHaveCount(0);
  await expect(page.getByText("Ignored names (0)", { exact: true })).toBeVisible();
  expect(requests.filter(request => request.path === "/api/v2/knowledge/collections")).toHaveLength(1);
  await page.getByRole("link", { name: "Log Inbox" }).click();
  await page.goBack();
  await expect(knowledge).toBeVisible();
  await expect(page.getByRole("heading", { name: "Product context" })).toBeVisible();
});

test("Reference setup starts with one folder and derives editable defaults",async({page})=>{
  const requests=await mockDaily(page);await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);
  await page.getByText("Saved links and setup",{exact:true}).click();
  await page.getByRole("button",{name:"New collection",exact:true}).click();
  await expect(page.getByLabel("Collection name")).toBeHidden();
  await page.getByLabel("Which folder holds your reference notes?").fill("Products/Alpha");
  await page.getByRole("button",{name:"Review collection",exact:true}).click();
  await expect(page.locator("#knowledge-preview")).toContainText("3 Markdown notes match");
  await page.getByRole("button",{name:"Create collection",exact:true}).click();
  expect(requests.find(request=>request.path.endsWith("/collections/preview"))?.body).toMatchObject({label:"Alpha",purpose:"Product and engineering background for daily drafts",roots:["Products/Alpha"],exclusions:[]});
});

test("Knowledge creates a collection only after reviewing the bounded definition", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);

  await page.getByText("Saved links and setup", { exact: true }).click();
  await expect(page.getByText("No source collections. Daily still works, but canonical-note search is unavailable.")).toBeVisible();
  await page.getByRole("button", { name: "New collection" }).first().click();
  await page.getByText("Advanced options", { exact: true }).click();
  await page.getByLabel("Collection name").fill(" Product context ");
  await page.getByLabel("What should this context help with?").fill(" Product behavior and decisions ");
  await page.locator("#collection-root-input").fill("Products/Alpha");
  await page.locator("#add-root").click();
  await page.locator("#collection-exclusion-input").fill("Products/Alpha/Archive");
  await page.locator("#add-exclusion").click();
  await page.getByRole("button", { name: "Review collection" }).click();

  await expect(page.locator("#knowledge-preview")).toContainText("3 Markdown notes match; 2 eligible");
  await expect(page.locator("#knowledge-preview")).toContainText("Nothing has been saved");
  await page.getByRole("button", { name: "Create collection" }).click();
  await page.getByText("Source collections (1)", { exact: true }).click();
  await expect(page.getByRole("heading", { name: "Product context" })).toBeVisible();

  const preview = requests.find(request => request.path.endsWith("/collections/preview"));
  expect(preview.body).toMatchObject({ label: " Product context ", roots: ["Products/Alpha"], exclusions: ["Products/Alpha/Archive"], enabled: true });
  const create = requests.find(request => request.path === "/api/v2/knowledge/collections" && request.method === "POST");
  expect(create.body).toEqual({ collection: { label: "Product context", purpose: "Product behavior and decisions", roots: ["Products/Alpha"], exclusions: ["Products/Alpha/Archive"], enabled: true }, preview_digest: "preview_knowledge_fixture", expected_updated_at: null });
});

test("Knowledge edits, pauses, and removes definitions without implying file changes", async ({ page }) => {
  const requests = await mockDaily(page, { knowledgeCollections: [knowledgeCollection()] });
  page.on("dialog", dialog => dialog.accept());
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);
  await page.getByText("Saved links and setup", { exact: true }).click();
  await page.getByText("Source collections (1)", { exact: true }).click();

  await page.getByRole("button", { name: "Edit" }).click();
  await page.getByLabel("What should this context help with?").fill("Current product decisions");
  await page.getByRole("button", { name: "Review collection" }).click();
  await page.getByRole("button", { name: "Save changes" }).click();
  await page.getByText("Source collections (1)", { exact: true }).click();
  await expect(page.getByText("Current product decisions", { exact: true })).toBeVisible();

  await page.getByRole("button", { name: "Pause" }).click();
  await page.getByText("Source collections (1)", { exact: true }).click();
  await expect(page.getByText("Paused", { exact: true })).toBeVisible();
  await expect(page.locator("#knowledge-notice")).toContainText("paused and will not be used by Daily");
  await page.getByRole("button", { name: "Remove" }).click();
  await expect(page.getByText("No source collections. Daily still works, but canonical-note search is unavailable.")).toBeVisible();
  await expect(page.locator("#knowledge-notice")).toContainText("Markdown files were not changed");

  const updates = requests.filter(request => request.path.endsWith("/knowledge_fixture") && request.method === "PUT");
  expect(updates[0].body.expected_updated_at).toBe("2026-09-09T12:00:00Z");
  expect(updates[1].body.collection.enabled).toBe(false);
  const removal = requests.find(request => request.path.endsWith("/knowledge_fixture") && request.method === "DELETE");
  expect(removal.body).toEqual({ expected_updated_at: "2026-09-10T11:00:00Z" });
});

test("Knowledge remains editable after reload restores CSRF authority", async ({ page }) => {
  await mockDaily(page, { knowledgeCollections: [knowledgeCollection()] });
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);
  await page.reload();

  await page.getByText("Saved links and setup", { exact: true }).click();
  await page.getByText("Source collections (1)", { exact: true }).click();
  await expect(page.getByRole("heading", { name: "Product context" })).toBeVisible();
  await expect(page.getByRole("button", { name: "New collection" }).first()).toBeEnabled();
  await expect(page.getByRole("button", { name: "Edit" })).toBeEnabled();
  await expect(page.locator("#unlock")).toBeHidden();
});

test("Knowledge links a reviewed name through bounded note search and can ignore noise", async ({ page }) => {
  page.on("dialog", dialog => dialog.accept());
  const requests = await mockDaily(page, {
    knowledgeCollections: [knowledgeCollection()],
    review: knowledgeReview({ unresolved: { identities: [
      { field: "product", value: "Alpha", normalized_value: "alpha", group_count: 2, event_count: 4, latest_at: "2026-09-09T12:00:00Z" },
      { field: "project", value: "temp-project", normalized_value: "temp-project", group_count: 1, event_count: 1, latest_at: "2026-09-09T11:00:00Z" }
    ], total_count: 2, truncated: false } })
  });
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);

  await expect(page.getByText("Alpha", { exact: true })).toBeVisible();
  await page.locator(".review-row").filter({ hasText: "Alpha" }).getByRole("button", { name: "Link", exact: true }).click();
  await page.getByLabel("Find a Markdown note").fill("Alpha");
  await page.getByRole("button", { name: /Alpha Products\/Alpha\.md/ }).click();
  await page.getByRole("button", { name: "Save link" }).click();

  await expect(page.getByRole("heading", { name: "Saved links" })).toBeVisible();
  await expect(page.getByText("Products/Alpha.md", { exact: true })).toBeVisible();
  await expect(page.getByText("Product: Alpha", { exact: true })).toBeVisible();
  await expect(page.locator("#knowledge-notice")).toContainText("Regenerate a Daily candidate");
  const mapping = requests.find(request => request.path === "/api/v2/knowledge/mappings" && request.method === "POST");
  expect(mapping.body).toEqual({ mapping: { field: "product", value: "Alpha", canonical_note_path: "Products/Alpha.md", enabled: true } });

  await page.getByRole("button", { name: "Ignore" }).click();
  await page.getByText("Ignored names (1)", { exact: true }).click();
  await expect(page.getByText("Project: temp-project", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Review again" }).click();
  await expect(page.getByText("Ignored names (0)", { exact: true })).toBeVisible();

  await page.getByRole("button", { name: "Remove" }).first().click();
  await expect(page.getByText("No saved links yet.")).toBeVisible();
});

test("Knowledge exposes collection load failures with a retry", async ({ page }) => {
  await mockDaily(page, { knowledgeStatus: 503 });
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);

  await page.getByText("Saved links and setup", { exact: true }).click();
  await expect(page.getByText("Collections could not be loaded: Knowledge fixture unavailable")).toBeVisible();
  await expect(page.getByRole("button", { name: "Retry" })).toBeVisible();
});

test("Knowledge explains an unavailable review without rendering a boolean", async ({ page }) => {
  await mockDaily(page, {
    review: knowledgeReview({
      review_status: "unavailable",
      unresolved: { identities: [], total_count: 0, truncated: false },
      diagnostics: {
        resolution_failed: true,
      },
    }),
  });
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);

  await expect(page.locator("#knowledge-content")).toContainText(
    "Reference-note matching is unavailable.",
  );
  await expect(page.locator("#knowledge-content")).not.toContainText(
    "Names could not be reviewed: true",
  );
});

function generationSettingsFixture() {
  return {
    connections: [
      {id:"environment",name:"Local",base_url:"http://ollama:11434/v1",read_only:true,credential_present:false,external:false,consent:true,models:[{id:"small",profile:"max_tokens",tested:true},{id:"large",profile:"max_tokens",tested:true}]},
      {id:"cloud",name:"Cloud",base_url:"https://models.example/v1",read_only:false,credential_present:true,external:true,consent:false,models:[{id:"remote",profile:"max_completion_tokens",tested:true}]},
    ],
    default:{connection_id:"environment",model:"small"},
    credential_storage_available:false,
  };
}
async function mockGenerationSettings(page, settings=generationSettingsFixture()) {
  await page.route("**/api/v2/settings/generation", route=>route.fulfill({json:settings}));
  return settings;
}

test("Today is quiet except failed generation and interrupted Apply, including after status-only polling", async({page})=>{
  await mockDaily(page);
  await page.clock.install();
  let today="2026-09-08";
  const days=["in_review","missed","notes_unreviewed","scheduled","generating","update_available","generation_failed","apply_attention"].map(status=>({local_date:"2026-09-08",status}));
  await page.route("**/api/v2/daily/overview",route=>route.fulfill({json:{today,days}}));
  await openDaily(page);
  await expect(page.locator("#attention-summary")).toHaveText("Needs attention (2)");
  await page.locator("#attention-panel summary").click();
  await expect(page.locator(".attention-item")).toHaveCount(2);
  today="2026-09-09";
  await page.clock.runFor(11000);
  await expect(page.locator("#attention-summary")).toHaveText("Needs attention (8)");
  await expect(page.locator("#day")).toHaveValue("2026-09-08");
});

test("Apply reading hides only ownership wrappers and retains exact raw review",async({page})=>{
  await mockDaily(page);await openDaily(page);
  await page.getByRole("button",{name:"Review & save"}).click();
  await expect(page.locator("#apply-before")).toHaveText("Old");
  await expect(page.locator("#apply-after")).toHaveText("Reviewed Daily");
  await expect(page.locator("#apply-after-raw")).toBeHidden();
  await page.locator("#apply-technical-details summary").click();
  await expect(page.locator("#apply-after-raw")).toContainText("<!-- log-inbox:daily:day_fixture:begin -->");
});

test("Model override survives navigation and Settings while draft provenance stays distinct",async({page})=>{
  await mockDaily(page);await mockGenerationSettings(page);
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:{...dailyResponse(),generation_provenance:{connection_id:"environment",provider:"Local",model:"small"}}}));
  await openDaily(page);
  await expect(page.locator("#next-generation-model")).toContainText("Local / small");
  await expect(page.locator("#draft-generation-model")).toHaveText("Current draft: AI summary · Local / small");
  await showDraftOptions(page);
  await page.locator("#generation-preparation-mode").selectOption("semantic");
  await page.locator("#generation-model-change").click();
  await expect(page.locator("#generation-model-picker")).toBeFocused();
  await page.locator("#generation-model-picker").selectOption({label:"Local / large"});
  await settingsLink(page).click();
  await settingsSection(page,"generation");
  await expect(page.locator("#generation-default")).toHaveValue(JSON.stringify({connection_id:"environment",model:"small"}));
  await dailyLink(page).click();
  await expect(page.locator("#next-generation-model")).toContainText("Local / large · this attempt only");
  await page.locator("#previous-day").click();
  await page.locator("#next-day").click();
  await expect(page.locator("#next-generation-model")).toContainText("Local / large");
  await page.reload();
  await expect(page.locator("#next-generation-model")).toContainText("Local / small");
});

test("Retry uses the failed model unless a different model is explicitly chosen",async({page})=>{
  await mockDaily(page);await mockGenerationSettings(page);
  const attempt={id:"failed_attempt",state:"failed",local_date:"2026-09-08",model_selection:{connection_id:"environment",provider:"Local",model:"large"},error:"Service unavailable"};
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:{...dailyResponse(),generation_attempt:attempt}}));
  const bodies=[];
  await page.route("**/api/v2/daily/2026-09-08/generate",route=>{bodies.push(route.request().postDataJSON());return route.fulfill({status:503,json:{error:"Unavailable"}});});
  await openDaily(page);
  await page.locator("#retry-generation").click();
  await expect.poll(()=>bodies[0]).toMatchObject({connection_id:"environment",model:"large"});
  await showDraftOptions(page);
  await page.locator("#generation-preparation-mode").selectOption("semantic");
  await page.locator("#generation-model-change").click();
  await page.locator("#generation-model-picker").selectOption({label:"Local / small"});
  await page.locator("#retry-generation").click();
  await expect.poll(()=>bodies[1]).toMatchObject({connection_id:"environment",model:"small"});
});

test("Model-only regeneration confirms before replacing structured edits",async({page})=>{
  await mockDaily(page);await mockGenerationSettings(page);
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:dailyResponse("2026-09-08",{origin:"structured_edit"})}));
  let sent=0;
  await page.route("**/api/v2/daily/2026-09-08/generate",route=>{sent++;return route.fulfill({status:503,json:{error:"Unavailable"}});});
  await openDaily(page);
  await showDraftOptions(page);
  await page.locator("#generation-preparation-mode").selectOption("semantic");
  await page.locator("#generation-model-change").click();
  await page.locator("#generation-model-picker").selectOption({label:"Local / large"});
  page.once("dialog",dialog=>dialog.dismiss());
  await page.locator("#generate").click();
  expect(sent).toBe(0);
  page.once("dialog",dialog=>dialog.accept());
  await page.locator("#generate").click();
  await expect.poll(()=>sent).toBe(1);
});

test("Cloud default requires consent and model settings failure leaves Daily usable",async({page})=>{
  await mockDaily(page);const settings=await mockGenerationSettings(page);
  await page.route("**/api/v2/settings/generation/connections/cloud/consent",route=>{settings.connections[1].consent=true;return route.fulfill({json:{saved:true}});});
  await openDaily(page);await settingsLink(page).click();await settingsSection(page,"generation");
  await page.locator("#generation-default").selectOption({label:"Cloud / remote"});
  await expect(page.locator("#generation-save-default")).toBeDisabled();
  await expect(page.locator("#generation-default-help")).toContainText("Semantic preparation");
  await page.locator("#generation-manage-connections summary").click();
  // Keep the unsaved default choice while choosing the connection to authorize.
  page.once("dialog",dialog=>dialog.accept());
  await page.locator("#generation-connection-list").selectOption("cloud");
  await expect(page.locator("#generation-credential-help")).toContainText("never returned");
  await expect(page.locator("#generation-api-key")).toHaveValue("");
  await page.locator("#generation-consent-confirm").check();
  await page.locator("#generation-consent-button").click();
  await expect(page.locator("#generation-save-default")).toBeEnabled();
  page.once("dialog",dialog=>dialog.accept());
  await dailyLink(page).click();
  await page.route("**/api/v2/settings/generation",route=>route.fulfill({status:503,json:{error:"Provider settings unavailable"}}));
  await page.reload();
  await expect(page.locator("#daily-app")).toBeVisible();
  await expect(page.locator("#copy-draft")).toBeEnabled();
  await expect(page.locator("#review-apply")).toBeEnabled();
});

test("Readable wrapper removal preserves fenced marker examples and nonmatching blocks",()=>{
  const begin="<!-- log-inbox:daily:day_x:begin -->";const end="<!-- log-inbox:daily:day_x:end -->";
  const body=`Example\n\`\`\`markdown\n${begin}\n${end}\n\`\`\``;
  expect(readableManagedBlock(`${begin}\n${body}\n${end}`,"day_x")).toBe(body);
  expect(readableManagedBlock(body,"day_x")).toBe(body);
  expect(readableManagedBlock(`${begin}\r\nBody\r\n${end}`,"day_x")).toBe("Body");
  expect(readableManagedBlock(`${begin}\nBody\n${end}\n`,"day_x")).toBe("Body");
  expect(readableManagedBlock(`${begin}\r\nBody\r\n${end}\r\n`,"day_x")).toBe("Body");
  expect(readableManagedBlock(`${begin}\nBody\n${end}`,"different")).toContain(begin);
});


test("Unsaved new connection remains Add mode when saving a different default",async({page})=>{
  await mockDaily(page);const settings=await mockGenerationSettings(page);const writes=[];
  await page.route("**/api/v2/settings/generation/default",route=>{settings.default=route.request().postDataJSON();return route.fulfill({json:{saved:true}});});
  await page.route("**/api/v2/settings/generation/connections",route=>{writes.push({method:route.request().method(),body:route.request().postDataJSON()});return route.fulfill({json:{saved:true,id:"new"}});});
  await openDaily(page);await settingsLink(page).click();await settingsSection(page,"generation");
  await page.locator("#generation-manage-connections summary").click();
  await page.locator("#generation-connection-list").selectOption("");
  await page.locator("#generation-connection-name").fill("New server");
  await page.locator("#generation-endpoint").fill("https://new.example/v1");
  await page.locator("#generation-default").selectOption({label:"Local / large"});
  await page.locator("#generation-save-default").click();
  await expect(page.locator("#generation-settings-notice")).toContainText("Default saved");
  await expect(page.locator("#generation-connection-list")).toHaveValue("");
  await expect(page.locator("#generation-connection-name")).toHaveValue("New server");
  await page.locator("#generation-save-connection").click();
  await expect.poll(()=>writes).toEqual([{method:"POST",body:{name:"New server",base_url:"https://new.example/v1"}}]);
});


test("Successful one-attempt model choice returns to the saved default",async({page})=>{
  await mockDaily(page);await mockGenerationSettings(page);
  let completed=false;
  const attempt={id:"chosen_attempt",local_date:"2026-09-08",state:"running",model_selection:{connection_id:"environment",provider:"Local",model:"large"}};
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:{...dailyResponse(),...(completed?{generation_attempt:{...attempt,state:"succeeded"},generation_provenance:attempt.model_selection}:{})}}));
  await page.route("**/api/v2/daily/2026-09-08/generate",route=>{completed=true;return route.fulfill({status:202,json:{attempt}});});
  await openDaily(page);
  await showDraftOptions(page);
  await page.locator("#generation-preparation-mode").selectOption("semantic");
  await page.locator("#generation-model-change").click();
  await page.locator("#generation-model-picker").selectOption({label:"Local / large"});
  await page.locator("#generate").click();
  await expect(page.locator("#next-generation-model")).toContainText("Local / small · saved default");
  await expect(page.locator("#draft-generation-model")).toHaveText("Current draft: AI summary · Local / large");
});

test("Generation settings stays readable and operable on a narrow screen",async({page},testInfo)=>{
  await page.setViewportSize({width:375,height:812});
  await mockDaily(page);await mockGenerationSettings(page);
  await openDaily(page);
  await settingsLink(page).click();
  await settingsSection(page,"generation");
  await expect(page.locator("#settings-draft-title")).toBeFocused();
  await page.locator("#generation-manage-connections summary").click();
  await page.locator("#generation-connection-list").selectOption("");
  await page.locator("#generation-connection-name").fill("Another model server");
  await page.locator("#generation-endpoint").fill("https://models.example/v1");
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth)).toBe(true);
  await expect(page.locator("#generation-save-connection")).toBeEnabled();
  await expect(page.locator("#generation-settings-unsaved")).toContainText("Unsaved connection");
  await page.screenshot({path:testInfo.outputPath("generation-mobile.png"),fullPage:true});
});

test("Expired activity preserves safe amendments while explicit model changes reach the server",async({page})=>{
  await mockDaily(page);await mockGenerationSettings(page);
  const data=dailyResponse();data.automated_evidence.events=[];data.current_snapshot={id:"retained_snapshot"};data.generation_provenance={connection_id:"environment",provider:"Local",model:"small"};
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:data}));
  const bodies=[];
  await page.route("**/api/v2/daily/2026-09-08/generate",route=>{bodies.push(route.request().postDataJSON());return route.fulfill({status:409,json:{error:"Source evidence expired; existing draft preserved"}});});
  await openDaily(page);await page.locator("#generate").click();
  await expect.poll(()=>bodies.length).toBe(1);
  expect(bodies[0]).toEqual({replace_edited:false});
  await showDraftOptions(page);
  await page.locator("#generation-preparation-mode").selectOption("semantic");
  await page.locator("#generation-model-change").click();await page.locator("#generation-model-picker").selectOption({label:"Local / large"});
  await page.locator("#generate").click();
  await expect.poll(()=>bodies[1]).toMatchObject({preparation_mode:"semantic",connection_id:"environment",model:"large"});
  await page.locator("#generation-preparation-mode").selectOption("source_based");
  await page.locator("#generate").click();
  await expect.poll(()=>bodies[2]).toEqual({replace_edited:false,preparation_mode:"source_based"});
});


test("Model discovery uses a browser Origin-bearing authenticated POST",async({page})=>{
  await mockDaily(page);await mockGenerationSettings(page);
  let received;
  await page.route("**/api/v2/settings/generation/connections/environment/models",route=>{
    received={method:route.request().method(),origin:route.request().headers().origin,csrf:route.request().headers()["x-csrf-token"]};
    if(received.method!=="POST"||received.origin!=="http://daily.log-inbox.test"||!received.csrf)return route.fulfill({status:403,json:{error:"Origin header is required"}});
    return route.fulfill({json:{models:["small","large"]}});
  });
  await openDaily(page);await settingsLink(page).click();await settingsSection(page,"generation");
  await page.locator("#generation-manage-connections summary").click();await page.locator("#generation-discover-models").click();
  await expect(page.locator("#generation-settings-notice")).toContainText("2 models found");
  expect(received).toEqual({method:"POST",origin:"http://daily.log-inbox.test",csrf:"csrf_fixture"});
});


test("Failed sign-in explains owner-secret mismatch visibly and permits a successful retry",async({page})=>{
  await mockDaily(page);let wrong=true;
  await page.route("**/api/v2/auth/login",route=>wrong?route.fulfill({status:401,json:{error:"owner secret is not valid"}}):route.fallback());
  await page.goto("http://daily.log-inbox.test/");
  await page.getByLabel("Owner secret",{exact:true}).fill("synthetic wrong key");
  await page.getByRole("button",{name:"Sign in",exact:true}).click();
  await expect(page.locator("#li-notices .li-err")).toBeVisible();
  await expect(page.locator("#li-notices .li-err")).toContainText("Activity and model API keys",{ignoreCase:true});
  await expect(page.locator("#daily-app")).toBeHidden();
  await expect(page.getByRole("button",{name:"Sign in",exact:true})).toBeEnabled();
  wrong=false;await page.getByLabel("Owner secret",{exact:true}).fill("fixture owner secret");
  await page.getByRole("button",{name:"Sign in",exact:true}).click();
  await expect(page.locator("#daily-app")).toBeVisible();
  await expect(page.locator("#li-notices .li-err")).toBeHidden();
});


test("Generation timing history is keyboard accessible, safe on narrow screens and downloadable", async ({ page }) => {
  await mockDaily(page);
  await mockGenerationSettings(page);
  await page.setViewportSize({width:390,height:844});
  await page.route("**/api/v2/settings/generation/history", route => route.fulfill({json:{limit:100,attempts:[
    {id:"attempt_one",local_date:"2026-10-14",state:"succeeded",started_at:"2026-10-15T08:39:15Z",finished_at:"2026-10-15T08:46:11Z",elapsed_ms:416000,completed_groups:15,total_groups:15,reference_mode:"configured",model_selection:{provider:"Local",model:"qwen2.5:1.5b"}},
    {id:"legacy",local_date:"2026-10-13",state:"interrupted",elapsed_ms:null,completed_groups:0,total_groups:0,reference_mode:"none",model_selection:null},
    {id:"hostile",local_date:"2026-10-12",state:"failed",elapsed_ms:1000,completed_groups:0,total_groups:1,model_selection:{provider:"Local",model:"<img src=x onerror=alert(1)>"}}
  ]}}));
  await openDaily(page);await settingsLink(page).click();
  await settingsSection(page,"generation");
  const summary=page.locator("#generation-timing-history summary");
  await summary.focus();await page.keyboard.press("Enter");
  await expect(page.locator("#generation-history-list li")).toHaveCount(3);
  await expect(page.locator("#generation-history-list")).toContainText("6m 56s");
  await expect(page.locator("#generation-history-list")).toContainText("Unknown model (older attempt)");
  await expect(page.locator("#generation-history-list")).toContainText("No recorded model progress");
  await expect(page.locator("#generation-history-list img")).toHaveCount(0);
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth)).toBe(true);
  const download=page.waitForEvent("download");await page.locator("#generation-history-export").click();
  const downloaded=await download;
  expect(downloaded.suggestedFilename()).toBe("generation-timing-records.json");
  const exported=JSON.parse(await readFile(await downloaded.path(),"utf8"));
  expect(exported.attempts).toHaveLength(3);
  expect(exported.attempts[0]).toMatchObject({elapsed_ms:416000,model_selection:{model:"qwen2.5:1.5b"},total_groups:15});
});

test("Timing history failure is isolated and refresh recovers without changing the draft", async ({ page }) => {
  await mockDaily(page);await mockGenerationSettings(page);let failed=true;
  await page.route("**/api/v2/settings/generation/history",route=>failed?route.fulfill({status:503,json:{error:"unavailable"}}):route.fulfill({json:{attempts:[],limit:100}}));
  await openDaily(page);await settingsLink(page).click();await settingsSection(page,"generation");
  await page.locator("#generation-timing-history summary").click();
  await expect(page.locator("#generation-history-status")).toContainText("could not be loaded");
  failed=false;await page.locator("#generation-history-refresh").click();
  await expect(page.locator("#generation-history-status")).toHaveText("No generation timing records yet. New attempts will appear here.");
  await dailyLink(page).click();
  await expect(page.locator("#draft-card")).toBeVisible();
});


test("Preparation labels use the workspace day and saved scheduling eligibility", () => {
  const run={state:"pending",local_date:"2026-09-11"};
  expect(preparationRunLabel(run,{enabled:false,catch_up_days:30},"2026-10-15")).toContain("outside catch-up window");
  expect(preparationRunLabel({...run,local_date:"2026-10-14"},{enabled:false,catch_up_days:30},"2026-10-15")).toContain("Paused");
  expect(preparationRunLabel({...run,local_date:"2026-09-15"},{enabled:true,catch_up_days:30},"2026-10-15")).toContain("Waiting");
});

async function mockDashboard(page) {
  await mockDaily(page);
  await page.route("**/api/v2/daily/overview", route=>route.fulfill({json:{today:"2026-10-15",timezone:"Europe/Stockholm",active_generation:null,days:[{local_date:"2026-10-15",status:"not_started"},{local_date:"2026-10-14",status:"in_review"},{local_date:"2026-10-13",status:"applied"}]}}));
  await page.route("**/api/v2/settings/automation",route=>route.fulfill({json:{saved:true,settings:{enabled:false,generation_time:"00:15",catch_up_days:30,raw_retention_days:30,audit_retention_days:30,recovery_retention_days:30},recent_runs:[{local_date:"2026-09-11",state:"pending"},{local_date:"2026-09-10",state:"pending"}]}}));
  const selection={connection_id:"local",provider:"Local",model:"test-small",profile:"max_tokens"};
  const base={model_selection:selection,operation_type:"manual",reference_mode:"configured",state:"succeeded",total_groups:15};
  await page.route("**/api/v2/settings/generation/history",route=>route.fulfill({json:{attempts:[{...base,elapsed_ms:60000},{...base,elapsed_ms:120000},{...base,elapsed_ms:500,total_groups:0},{...base,state:"failed",elapsed_ms:10000},{...base,model_selection:null,elapsed_ms:500}]}}));
}

test("Compact Dashboard shows honest status and bounded model samples on mobile", async ({page})=>{
  await mockDashboard(page);await page.setViewportSize({width:390,height:844});await openDaily(page);
  await openOverview(page);
  await expect(page.locator("#dashboard-panel")).toBeVisible();
  await expect(page.locator("#dashboard-preparation")).toContainText("Off");
  await expect(page.locator("#dashboard-preparation")).toContainText("2 saved pending");
  await expect(page.locator("#dashboard-review")).toContainText("Ready for review");
  await expect(page.locator("#dashboard-review")).not.toContainText("Oct 15");
  await expect(page.locator("#dashboard-models")).toContainText("test-small");
  await expect(page.locator("#dashboard-models")).toContainText("1.5 min");
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBe(true);
  await page.locator("#dashboard-preparation-settings").click();
  await expect(page.locator("#automation-runs")).toContainText("outside catch-up window");
});

test("Dashboard navigation preserves draft edits and delayed reads cannot replace the current route", async ({page})=>{
  await mockDashboard(page);await openDaily(page);
  await page.locator("#edit-draft").click();
  const field=page.locator("#candidate textarea").first();
  await field.fill("Unsaved dashboard round-trip text");
  let release;const gate=new Promise(resolve=>release=resolve);
  await page.route("**/api/v2/settings/generation/history",async route=>{await gate;await route.fulfill({json:{attempts:[]}});});
  await openOverview(page);await expect(page).toHaveURL(/settings\?section=overview/);
  await homeLink(page).click();release();
  await expect(page.locator("#daily-panel")).toBeVisible();
  await expect(field).toHaveValue("Unsaved dashboard round-trip text");
  await expect(page).not.toHaveURL(/settings\?section=overview/);
  await page.goBack();await expect(page.locator("#dashboard-panel")).toBeVisible();
});

test("Dashboard partial failures stay isolated and Refresh recovers",async({page})=>{
  await mockDashboard(page);let fail=true;
  await page.route("**/api/v2/settings/generation/history",route=>fail?route.fulfill({status:503,json:{error:"History unavailable"}}):route.fulfill({json:{attempts:[]}}));
  await openDaily(page);await openOverview(page);
  await expect(page.locator("#dashboard-models-status")).toContainText("Could not refresh");
  await expect(page.locator("#dashboard-review")).toContainText("Ready for review");
  fail=false;await page.locator("#dashboard-refresh").click();
  await expect(page.locator("#dashboard-models-status")).toBeHidden();
  await expect(page.locator("#dashboard-models")).toContainText("No completed attempts");
});


test("Compact overview does not present off, expired or already drafted records as an executable queue", async ({page}) => {
  await mockDashboard(page);
  await page.route("**/api/v2/daily/overview",route=>route.fulfill({json:{today:"2026-10-15",timezone:"Europe/Stockholm",days:[{local_date:"2026-10-14",status:"scheduled",schedule_state:"pending",revision_number:1,event_count:3},{local_date:"2026-10-13",status:"scheduled",schedule_state:"pending",revision_number:null,event_count:2}]}}));
  await openDaily(page);await openOverview(page);
  await expect(page.locator("#dashboard-preparation")).toContainText("Off");
  await expect(page.locator("#dashboard-review")).toContainText("Paused");
  await expect(page.locator("#dashboard-review")).not.toContainText("Scheduled");
  await page.reload();await expect(page.locator("#dashboard-panel")).toBeVisible();
});


test("Compact scheduled labels mark cached automation settings as last known", async ({page})=>{
  await mockDashboard(page);let failed=false;
  await page.route("**/api/v2/daily/overview",route=>route.fulfill({json:{today:"2026-10-15",timezone:"Europe/Stockholm",days:[{local_date:"2026-10-14",status:"scheduled",schedule_state:"pending",event_count:2}]}}));
  await page.route("**/api/v2/settings/automation",route=>failed?route.fulfill({status:503,json:{error:"unavailable"}}):route.fulfill({json:{saved:true,settings:{enabled:true,generation_time:"00:15",catch_up_days:30},recent_runs:[]}}));
  await openDaily(page);await openOverview(page);
  await expect(page.locator("#dashboard-review")).toContainText("Waiting for automatic preparation");
  failed=true;await page.locator("#dashboard-refresh").click();
  await expect(page.locator("#dashboard-review-status")).toContainText("Could not refresh automation");
  await expect(page.locator("#dashboard-review")).toContainText("Last known: Waiting");
});


test("Daily offers a human summary only with an eligible saved model", async ({page}) => {
  await mockDaily(page);
  const settings = generationSettingsFixture();
  settings.default = null;
  await mockGenerationSettings(page, settings);
  await openDaily(page);
  await expect(page.locator("#generation-preparation-mode")).toHaveValue("source_based");
  settings.default = {connection_id:"cloud", model:"remote"};
  await page.reload();
  await expect(page.locator("#generation-preparation-mode")).toHaveValue("source_based");
  settings.connections.find(item => item.id === "cloud").consent = true;
  await page.reload();
  await expect(page.locator("#generation-preparation-mode")).toHaveValue("semantic");
  await expect(page.locator("#generation-model-notice")).toContainText("sent to this service");
});

test("Source preparation omits models and keeps historical mode distinct", async ({page}) => {
  await mockDaily(page); await mockGenerationSettings(page);
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({json:{...dailyResponse(), revision_preparation_mode:"semantic", generation_provenance:{provider:"Local",connection_id:"environment",model:"small"}}}));
  const bodies=[];
  await page.route("**/api/v2/daily/2026-09-08/generate",route=>{bodies.push(route.request().postDataJSON());return route.fulfill({status:503,json:{error:"Unavailable"}});});
  await openDaily(page);
  await expect(page.locator("#generation-preparation-mode")).toHaveValue("semantic");
  await showDraftOptions(page);
  await page.locator("#generation-preparation-mode").selectOption("source_based");
  await expect(page.locator("#generation-preparation-mode")).toHaveValue("source_based");
  await expect(page.locator("#next-generation-model")).toContainText("No AI model is used");
  await expect(page.locator("#generation-model-notice")).toContainText("Lists today's reported work");
  await expect(page.locator("#generation-preparation-mode option[value=semantic]")).toHaveText("AI summary");
  await expect(page.locator("#draft-generation-model")).toContainText("AI summary");
  await expect(page.locator("#generation-model-change")).toBeHidden();
  await page.locator("#generate").click();
  await expect.poll(()=>bodies[0]).toEqual({replace_edited:false,preparation_mode:"source_based"});
  await page.locator("#generation-preparation-mode").selectOption("semantic");
  await expect(page.locator("#generation-model-change")).toBeVisible();
  await expect(page.locator("#generation-model-notice")).toContainText("Done and Pending topics");
  await page.locator("#generate").click();
  await expect.poll(()=>bodies[1]).toMatchObject({preparation_mode:"semantic",connection_id:"environment",model:"small"});
});

test("A failed semantic retry can explicitly switch to source preparation", async ({page}) => {
  await mockDaily(page); await mockGenerationSettings(page);
  const attempt={id:"failed_mode",state:"failed",local_date:"2026-09-08",model_selection:{preparation_mode:"semantic",connection_id:"environment",model:"large"},error:"Unavailable"};
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:{...dailyResponse(),generation_attempt:attempt}}));
  const bodies=[];
  await page.route("**/api/v2/daily/2026-09-08/generate",route=>{bodies.push(route.request().postDataJSON());return route.fulfill({status:503,json:{error:"Unavailable"}});});
  await openDaily(page);
  await expect(page.locator("#generation-preparation-mode")).toHaveValue("semantic");
  await page.locator("#retry-generation").click();
  await expect.poll(()=>bodies[0]).toMatchObject({preparation_mode:"semantic",model:"large"});
  await showDraftOptions(page);
  await page.locator("#generation-preparation-mode").selectOption("source_based");
  await page.locator("#retry-generation").click();
  await expect.poll(()=>bodies[1]).toEqual({replace_edited:false,preparation_mode:"source_based"});
  await page.reload();
  await expect(page.locator("#generation-preparation-mode")).toHaveValue("semantic");
});


test("Untouched partial-expiry amendment omits failed semantic mode and model", async ({page}) => {
  await mockDaily(page); await mockGenerationSettings(page);
  const data=dailyResponse();
  data.current_snapshot={id:"partly_retained"};
  data.expired_evidence_count=1;
  data.revision_preparation_mode="semantic";
  data.generation_attempt={id:"previous_failed_semantic",state:"failed",local_date:"2026-09-08",model_selection:{preparation_mode:"semantic",connection_id:"environment",model:"large"},error:"Unavailable"};
  await page.route("**/api/v2/daily/2026-09-08",route=>route.fulfill({json:data}));
  const bodies=[];
  await page.route("**/api/v2/daily/2026-09-08/generate",route=>{bodies.push(route.request().postDataJSON());return route.fulfill({status:503,json:{error:"Unavailable"}});});
  await openDaily(page);
  await expect(page.locator("#generation-preparation-mode")).toHaveValue("semantic");
  await page.locator("#generate").click();
  await expect.poll(()=>bodies[0]).toEqual({replace_edited:false});
  // A deliberate model choice on the restored semantic mode remains explicit.
  await showDraftOptions(page);
  await page.locator("#generation-model-change").click();
  await page.locator("#generation-model-picker").selectOption({label:"Local / small"});
  await page.locator("#generate").click();
  await expect.poll(()=>bodies[1]).toEqual({replace_edited:false,preparation_mode:"semantic",connection_id:"environment",model:"small"});
});

test("Editorial recap is short, editable and keeps supporting reports", async ({ page }) => {
  await mockDaily(page);
  const data = dailyResponse();
  data.current_revision.origin = "structured_edit";
  data.current_revision.content.open_questions = ["Confirm outstanding provider acceptance."];
  const fact = text => ({ text, evidence_event_ids: ["evt_1"] });
  data.current_revision.content.recap = {
    summary: fact("The Daily review is ready locally. Provider acceptance still needs checking."),
    topics: [{ title: "Daily review", done: fact("Built and checked the review flow."), pending: fact("Check live provider acceptance.") }]
  };
  data.preview_markdown = "The Daily review is ready locally. Provider acceptance still needs checking.\n\n### Daily review\n\n- **Done:** Built and checked the review flow.\n- **Pending:** Check live provider acceptance.";
  const originalWork = structuredClone(data.current_revision.content.workstreams);
  let saved;
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await page.route("**/api/v2/daily/2026-09-08/candidate", route => {
    saved = route.request().postDataJSON();
    data.current_revision.content = saved.content;
    data.current_revision.id = "revision_2";
    return route.fulfill({ json: { id: "revision_2" } });
  });
  await openDaily(page);
  const support = page.locator(".supporting-activity");
  await expect(support).not.toHaveAttribute("open", "");
  await expect(page.getByText("Built a predictable Daily review.", { exact: true })).toBeHidden();
  await expect(page.getByText("Confirm outstanding provider acceptance.", { exact: true })).toBeHidden();
  await support.locator(":scope > summary").click();
  await expect(page.getByText("Confirm outstanding provider acceptance.", { exact: true })).toBeVisible();
  await support.locator(":scope > summary").click();
  await expect(page.locator("#readable-draft")).toContainText("Check live provider acceptance.");
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async text => { window.copiedDraft = text; } } }));
  await page.getByRole("button", { name: "Copy summary", exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.copiedDraft)).toBe(data.preview_markdown);
  await page.getByRole("button", { name: "Edit draft", exact: true }).click();
  await expect(page.getByLabel("Workstream 1 title")).toBeDisabled();
  await page.getByLabel("Day summary", { exact: true }).fill("Reviewed the local Daily flow; live acceptance remains pending.");
  page.once("dialog", dialog => dialog.dismiss());
  await page.getByRole("button", { name: "Next day", exact: true }).click();
  await expect(page.getByLabel("Day summary", { exact: true })).toHaveValue("Reviewed the local Daily flow; live acceptance remains pending.");
  await page.getByRole("button", { name: "Save edits", exact: true }).click();
  await expect.poll(() => saved?.content.recap.summary.text).toBe("Reviewed the local Daily flow; live acceptance remains pending.");
  expect(saved.expected_revision_id).toBe("revision_1");
  expect(saved.content.workstreams).toEqual(originalWork);
  await page.reload();
  await expect(page.locator("#readable-draft")).toContainText("Reviewed the local Daily flow; live acceptance remains pending.");
  await page.getByRole("button", { name: "Edit draft", exact: true }).click();
  await page.getByLabel("Day summary", { exact: true }).fill("Unsaved recap");
  page.once("dialog", dialog => dialog.accept());
  await page.getByRole("button", { name: "Cancel editing", exact: true }).click();
  await expect(page.locator("#readable-draft")).toContainText("Reviewed the local Daily flow; live acceptance remains pending.");
});

test("Owner can add and remove an evidence-linked short recap", async ({ page }) => {
  await mockDaily(page);
  const data = dailyResponse();
  let saved;
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await page.route("**/api/v2/daily/2026-09-08/candidate", route => {
    saved = route.request().postDataJSON();
    data.current_revision.content = saved.content;
    data.current_revision.id = "revision_2";
    return route.fulfill({ json: { id: "revision_2" } });
  });
  await openDaily(page);
  await page.getByRole("button", { name: "Edit draft", exact: true }).click();
  await page.getByRole("button", { name: "Add short recap", exact: true }).click();
  await page.getByLabel("Day summary", { exact: true }).fill("Improved the Daily review flow.");
  await page.getByLabel("Day summary supporting reports", { exact: true }).selectOption(["evt_1"]);
  await page.getByLabel("Topic 1 title", { exact: true }).fill("Daily review");
  await page.getByLabel("Done for topic 1", { exact: true }).fill("Implemented the review flow.");
  await page.getByLabel("Done for topic 1 supporting reports", { exact: true }).selectOption(["evt_1"]);
  await page.getByRole("button", { name: "Save edits", exact: true }).click();
  await expect.poll(() => saved?.content.recap.topics[0].done.evidence_event_ids).toEqual(["evt_1"]);
  await page.getByRole("button", { name: "Edit draft", exact: true }).click();
  await page.getByRole("button", { name: "Remove recap", exact: true }).click();
  await expect(page.getByLabel("Workstream 1 title")).toBeEnabled();
  await page.getByRole("button", { name: "Save edits", exact: true }).click();
  await expect.poll(() => saved?.content.recap).toBeUndefined();
});

test("Omitting one cited source hides whole editorial prose without splicing", async ({ page }) => {
  await mockDaily(page);
  const data = dailyResponse();
  data.current_snapshot_evidence.push({ event_id: "evt_2", disposition: "omit" });
  data.current_revision.content.workstreams[0].evidence_event_ids.push("evt_2");
  data.current_revision.content.recap = {
    summary: { text: "Mixed-source summary must disappear entirely.", evidence_event_ids: ["evt_1", "evt_2"] },
    topics: [{ title: "Review", done: { text: "Kept supported outcome.", evidence_event_ids: ["evt_1"] }, pending: { text: "Omitted pending interpretation.", evidence_event_ids: ["evt_2"] } }]
  };
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await openDaily(page);
  const draft = page.locator("#readable-draft");
  await expect(draft).not.toContainText("Mixed-source summary must disappear entirely.");
  await expect(draft).not.toContainText("Omitted pending interpretation.");
  await expect(draft).toContainText("Kept supported outcome.");
  await expect(draft).toContainText("Some recap text is hidden");
});

test("Server-ordered recap preserves citations and only guards actual edits", async ({ page }) => {
  await mockDaily(page);
  const data = dailyResponse();
  data.current_revision.origin = "structured_edit";
  data.current_revision.content.workstreams[0].evidence_event_ids.push("evt_2");
  data.current_snapshot_evidence.push({ event_id: "evt_2", disposition: "include" });
  // serde_json sorts object keys, including nested facts and topics.
  data.current_revision.content.recap = {
    summary: { evidence_event_ids: ["evt_2", "evt_1"], text: "Both reported changes are retained." },
    topics: [{
      done: { evidence_event_ids: ["evt_2", "evt_1"], text: "Reviewed the changes." },
      pending: { evidence_event_ids: ["evt_1"], text: "Check live acceptance." },
      title: "Review"
    }]
  };
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  let dialogs = 0;
  page.on("dialog", dialog => { dialogs++; return dialog.dismiss(); });
  await openDaily(page);
  await page.getByRole("button", { name: "Next day", exact: true }).click();
  await expect(page.getByLabel("Daily log date")).toHaveValue("2026-09-09");
  expect(dialogs).toBe(0);
  await page.getByRole("button", { name: "Previous day", exact: true }).click();
  await expect(page.getByLabel("Day summary", { exact: true })).toHaveValue("Both reported changes are retained.");
  await page.getByRole("button", { name: "Edit draft", exact: true }).click();
  await page.getByLabel("Day summary", { exact: true }).fill("An unsaved recap edit.");
  await page.getByRole("button", { name: "Next day", exact: true }).click();
  await expect(page.getByLabel("Daily log date")).toHaveValue("2026-09-08");
  await expect(page.getByLabel("Day summary", { exact: true })).toHaveValue("An unsaved recap edit.");
  expect(dialogs).toBe(1);
});


test("Editorial recap keeps reviewed references visible only for visible citations", async ({ page }) => {
  await mockDaily(page);
  const data = dailyResponse();
  const work = data.current_revision.content.workstreams[0];
  work.evidence_event_ids = ["evt_1"];
  work.canonical_links = ["[[Daily product]]", "[[Shared]]", "[[bad\nlink]]", "not a link", "[[ ]]", "[[<img src=x onerror=alert(1)>]]"];
  data.current_revision.content.workstreams.push(
    { ...structuredClone(work), id: "second", evidence_event_ids: ["evt_2"], canonical_links: ["[[Other product]]", "[[Shared]]"] },
    { ...structuredClone(work), id: "pending", evidence_event_ids: ["evt_3"], canonical_links: ["[[Pending product]]", "[[Shared]]"] },
    { ...structuredClone(work), id: "uncited", evidence_event_ids: ["evt_4"], canonical_links: ["[[Uncited product]]"] },
  );
  data.current_revision.content.recap = {
    summary: { text: "A mixed summary.", evidence_event_ids: ["evt_1", "evt_2"] },
    topics: [{ title: "Work", done: { text: "Delivered.", evidence_event_ids: ["evt_1"] }, pending: { text: "Pending acceptance.", evidence_event_ids: ["evt_3"] } }],
  };
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await openDaily(page);
  const related = page.locator("#readable-draft > .recap-related");
  await expect(related).toBeVisible();
  await expect(related).toHaveText("Related: [[Daily product]] · [[Shared]] · [[<img src=x onerror=alert(1)>]] · [[Other product]] · [[Pending product]]");
  await expect(related.locator("img")).toHaveCount(0);
  await expect(page.locator(".supporting-activity")).not.toHaveAttribute("open", "");
  data.current_snapshot_evidence.push({ event_id: "evt_2", disposition: "omit" });
  await page.reload();
  await expect(related).toHaveText("Related: [[Daily product]] · [[Shared]] · [[<img src=x onerror=alert(1)>]] · [[Pending product]]");
  await expect(page.locator("#readable-draft")).not.toContainText("A mixed summary.");
  data.current_snapshot_evidence.push({ event_id: "evt_1", disposition: "omit" }, { event_id: "evt_3", disposition: "superseded_by" });
  await page.reload();
  await expect(related).toHaveCount(0);
});

test("Product KB captures original evidence and reviews the exact revision before canonical confirmation", async ({ page }) => {
  const requests = await mockDaily(page);
  const candidate = {
    id: "kb_1", workspace_id: "workspace_fixture", producer_source: "codex/test",
    source_event_id: "submission_1", source_event_digest: "source-digest", candidate_hash: "candidate-hash",
    evidence_available: true, superseded: false, review: null,
    submission: { title: "Accepted <img src=x onerror=alert(1)> plan", summary: "Planning completed; implementation remains pending.", product: "Alpha", modules: ["Capture"], plan_id: "plan_1", plan_revision: "r1", claims: [{ kind: "accepted", text: "Owner accepted the capture plan", reported_acceptance: { actor: "owner", source: "conversation", at: "2026-10-19T12:00:00Z" } }], decisions: ["Separate capture from Daily"], constraints: ["Owner review required"], questions: [] }
  };
  let captured = false;
  const mutations = [];
  const preview = { operation_id: "promotion_1", preview_hash: "preview-hash", destination_path: "Products/Alpha.md", previous_block: "Previous <b>KB</b>", next_block: "New <script>KB</script>", state: "prepared" };
  await page.route("**/api/v2/knowledge/**", async route => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    const body = request.method() === "POST" ? request.postDataJSON() : null;
    if (body) mutations.push({ path, body, csrf: request.headers()["x-csrf-token"] });
    if (path === "/api/v2/knowledge/submissions") return route.fulfill({ json: { events: [{ id: "submission_1", source: "codex/test", message: "Task planning completed", metadata: { knowledge_submission: candidate.submission } }], considered_count: 500, limit: 500, truncated: true } });
    if (path === "/api/v2/knowledge/candidates" && body) { captured = true; return route.fulfill({ json: { candidate } }); }
    if (path === "/api/v2/knowledge/candidates") return route.fulfill({ json: { candidates: captured ? [candidate] : [], truncated: false } });
    if (path === "/api/v2/knowledge/candidates/kb_1/review") { candidate.review = { ...body, actor: "owner" }; return route.fulfill({ json: { review: candidate.review } }); }
    if (path.endsWith("/promotion/preview")) return route.fulfill({ json: preview });
    if (path.endsWith("/confirm")) return route.fulfill({ json: { state: "finalized" } });
    if (path === "/api/v2/knowledge/promotions") return route.fulfill({ json: { operations: [] } });
    if (path === "/api/v2/knowledge/candidates/kb_1") return route.fulfill({ json: { candidate } });
    return route.fallback();
  });
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);
  const kb = page.locator("#product-kb-submissions");
  await expect(kb).toBeVisible();
  await expect(kb).toContainText("Older submissions are not included");
  await kb.getByRole("button", { name: "Capture submission", exact: true }).click();
  await expect(kb).toContainText("Awaiting owner review");
  await expect(kb.getByRole("button", { name: "Preview KB update" })).toHaveCount(0);
  await expect(kb.locator("img, script")).toHaveCount(0);
  await kb.getByLabel("Review reason").fill("Compared exact original plan");
  await kb.getByRole("button", { name: "Accept exact revision" }).click();
  await kb.getByLabel("Canonical note path").fill("Products/Alpha.md");
  await kb.getByRole("button", { name: "Preview KB update" }).click();
  await expect(kb.locator("pre").filter({ hasText: "Previous <b>KB</b>" })).toBeVisible();
  await expect(kb.locator("pre").filter({ hasText: "New <script>KB</script>" })).toBeVisible();
  expect(mutations.filter(item => item.path.endsWith("/confirm"))).toHaveLength(0);
  await kb.getByRole("button", { name: "Confirm KB update" }).click();
  await expect(kb).toContainText("Canonical KB update confirmed");
  expect(mutations.find(item => item.path.endsWith("/review")).body).toEqual({ expected_candidate_hash: "candidate-hash", disposition: "accept", reason: "Compared exact original plan" });
  expect(mutations.find(item => item.path.endsWith("/confirm")).body).toEqual({ preview_hash: "preview-hash" });
  expect(mutations.every(item => item.csrf === "csrf_fixture")).toBe(true);
  expect(requests.some(item => item.path.endsWith("/generate") || item.path.endsWith("/apply"))).toBe(false);
});

test("Product KB recovers a pending canonical operation and retries the same confirmation", async ({ page }) => {
  await mockDaily(page);
  const preview = { operation_id: "durable_1", preview_hash: "durable-preview", destination_path: "Products/Alpha.md", previous_block: "Old block", next_block: "Reviewed block", state: "prepared" };
  let confirms = 0;
  const confirmed = [];
  await page.route("**/api/v2/knowledge/promotions**", async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith("/confirm")) {
      confirms++;
      confirmed.push({ path, body: route.request().postDataJSON() });
      return route.fulfill({ status: confirms === 1 ? 503 : 200, json: confirms === 1 ? { error: "Write interrupted; retry this operation" } : { state: "finalized" } });
    }
    return route.fulfill({ json: path.endsWith("durable_1") ? preview : { operations: [preview] } });
  });
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);
  const kb = page.locator("#product-kb-submissions");
  await kb.getByRole("button", { name: /Products\/Alpha.md · prepared · durable_1/ }).click();
  await expect(kb.locator("pre").filter({ hasText: "Reviewed block" })).toBeVisible();
  await kb.getByRole("button", { name: "Confirm KB update" }).click();
  await expect(kb).toContainText("Write interrupted; retry this operation");
  await kb.getByRole("button", { name: "Confirm KB update" }).click();
  await expect(kb).toContainText("Canonical KB update confirmed");
  expect(confirmed).toHaveLength(2);
  expect(confirmed[0]).toEqual(confirmed[1]);
});

test("Product KB discards unfinished previews and confirms only prepared or writing operations", async ({ page }) => {
  await mockDaily(page);
  const states = ["prepared", "writing", "conflict", "cancelled", "finalized"];
  let operations = states.map(state => ({ operation_id: `operation_${state}`, preview_hash: `hash_${state}`, destination_path: "Products/Alpha.md", previous_block: "Exact old block", next_block: "Exact new block", state }));
  const deleted = [];
  const confirmed = [];
  await page.route("**/api/v2/knowledge/promotions**", async route => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    const operation = operations.find(item => path.endsWith(item.operation_id));
    if (request.method() === "DELETE") {
      deleted.push({ path, csrf: request.headers()["x-csrf-token"] });
      operations = operations.filter(item => item.operation_id !== operation.operation_id);
      return route.fulfill({ json: { ...operation, state: "cancelled" } });
    }
    if (path.endsWith("/confirm")) confirmed.push(path);
    return route.fulfill({ json: operation || { operations } });
  });
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);
  const kb = page.locator("#product-kb-submissions");
  for (const state of states) {
    await kb.getByRole("button", { name: `Products/Alpha.md · ${state} · operation_${state}`, exact: true }).click();
    await expect(kb.locator("pre").filter({ hasText: "Exact new block" })).toBeVisible();
    const confirm = kb.getByRole("button", { name: "Confirm KB update", exact: true });
    if (["prepared", "writing"].includes(state)) await expect(confirm).toBeEnabled();
    else await expect(confirm).toBeDisabled();
    const discard = kb.getByRole("button", { name: "Discard KB preview", exact: true });
    if (["cancelled", "finalized"].includes(state)) await expect(discard).toHaveCount(0);
    else {
      await discard.click();
      await expect(kb).toContainText("KB preview discarded.");
      await expect(confirm).toHaveCount(0);
    }
  }
  expect(deleted.map(item => item.path)).toEqual(["prepared", "writing", "conflict"].map(state => `/api/v2/knowledge/promotions/operation_${state}`));
  expect(deleted.every(item => item.csrf === "csrf_fixture")).toBe(true);
  expect(confirmed).toEqual([]);
});

test("Product KB suggests ordinary activity and freezes owner attribution before review", async ({ page }) => {
  await mockDaily(page);
  const submission = { schema_version: 1, submission_key: "activity_1", plan_id: "activity_1", plan_revision: "1", title: "Reported activity", summary: "Original producer report.", product: "", modules: [], claims: [{ kind: "reported", text: "Likely cause found; implementation and verification pending." }] };
  const event = { id: "ordinary_1", source: "codex/test", message: submission.claims[0].text, metadata: { event_type: "complete", repo: "not-a-product", outcome: "Investigation complete; unverified" } };
  const suggestion = { event, suggestion_hash: "original-hash", submission, capture_issue: null, captured_candidate_id: null };
  const candidate = { id: "kb_ordinary", source_event_id: event.id, producer_source: event.source, source_event_digest: "digest", candidate_hash: "frozen-hash", evidence_available: true, superseded: false, review: null, submission };
  const captures = [];
  await page.route("**/api/v2/knowledge/**", async route => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (path === "/api/v2/knowledge/suggestions") return route.fulfill({ json: { suggestions: [suggestion], limit: 100, truncated: true } });
    if (path.endsWith("/ordinary_1/capture")) {
      const body = request.postDataJSON();
      captures.push({ body, csrf: request.headers()["x-csrf-token"] });
      candidate.submission = { ...submission, product: body.product, modules: body.modules };
      suggestion.captured_candidate_id = candidate.id;
      return route.fulfill({ json: { candidate } });
    }
    if (path === "/api/v2/knowledge/candidates") return route.fulfill({ json: { candidates: captures.length ? [candidate] : [] } });
    if (path === "/api/v2/knowledge/submissions") return route.fulfill({ json: { events: [], considered_count: 0, limit: 100, truncated: false } });
    if (path === "/api/v2/knowledge/promotions") return route.fulfill({ json: { operations: [] } });
    return route.fallback();
  });
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);
  const kb = page.locator("#product-kb-submissions");
  await expect(kb).toContainText("Producer-reported activity, not independent verification");
  await expect(kb).toContainText("New note creation is not supported");
  await expect(kb.getByLabel("Confirmed product for ordinary_1")).toHaveValue("");
  await kb.getByLabel("Confirmed product for ordinary_1").fill("Alpha");
  await kb.getByLabel("Confirmed modules for ordinary_1").fill("Capture, Review");
  await kb.getByRole("button", { name: "Capture activity suggestion", exact: true }).click();
  await expect(kb).toContainText("Awaiting owner review");
  await expect(kb).toContainText("kind: reported");
  await expect(kb).toContainText("verification pending");
  await expect(kb.getByRole("button", { name: "Preview KB update" })).toHaveCount(0);
  await expect(kb.getByRole("button", { name: "Capture activity suggestion" })).toHaveCount(0);
  expect(captures).toEqual([{ body: { expected_suggestion_hash: "original-hash", product: "Alpha", modules: ["Capture", "Review"] }, csrf: "csrf_fixture" }]);
});

test("Product KB keeps oversized reports actionable without enabling incomplete capture", async ({ page }) => {
  await mockDaily(page);
  const full = "Qualification retained. ".repeat(300);
  await page.route("**/api/v2/knowledge/**", route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith("/suggestions")) return route.fulfill({ json: { suggestions: [{ event: { id: "large", source: "codex/test", message: full, metadata: {} }, submission: { title: "repo: log-inbox · task_id: oversized-report", summary: full, product: "Log Inbox", modules: ["knowledge"], claims: [{ kind: "reported", text: full }] }, capture_issue: "Submit a bounded knowledge_submission retaining all relevant qualifications." }], limit: 100, truncated: false } });
    return route.fallback();
  });
  await openDaily(page);
  await settingsLink(page).click();
  await openReference(page);
  const kb = page.locator("#product-kb-submissions");
  await expect(kb).toContainText("retaining all relevant qualifications");
  await expect(kb.getByRole("button", { name: "Capture activity suggestion" })).toBeDisabled();
  await kb.getByText("Original activity and suggested claims", { exact: true }).click();
  await expect(kb.locator("details > p")).toHaveText(full.trim());
});

test("Daily draft starts calm: one action, options and activity collapsed, signals folded away", async ({ page }) => {
  await mockDaily(page);
  const data = dailyResponse();
  data.current_revision = null;
  data.automated_evidence.events = [
    { id: "work_1", source: "claude-code/fedora", timestamp: "2026-09-08T09:00:00Z", message: "Claude Code turn completed: Fixed the export timeout; tests pass.", metadata: { event_type: "complete", repo: "alpha", branch: "fix/export" } },
    { id: "sig_1", source: "claude-code/fedora", timestamp: "2026-09-08T08:59:00Z", message: "Claude Code session started", metadata: { event_type: "start" } },
    { id: "sig_2", source: "claude-code/fedora", timestamp: "2026-09-08T09:01:00Z", message: "Claude Code turn completed", metadata: { event_type: "complete" } },
  ];
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await openDaily(page);
  await expect(page.locator("#generate")).toBeVisible();
  await expect(page.locator(".draft-safety")).toContainText("Markdown changes only after you confirm Apply for this day.");
  await expect(page.locator("#draft-options")).not.toHaveAttribute("open", "");
  await expect(page.locator("#activity-details")).not.toHaveAttribute("open", "");
  await expect(page.locator("#evidence-count")).toHaveText("1 work update · 2 session signals");
  await showActivity(page);
  await expect(page.locator("#evidence .signal-group")).not.toHaveAttribute("open", "");
  await expect(page.locator("#evidence .evidence-group .evidence-item")).toHaveCount(1);
  await expect(page.locator("#evidence .evidence-group .evidence-item .evidence-meta").last()).toHaveText("repo: alpha · branch: fix/export");
  await page.getByLabel("Search automated activity").fill("session started");
  await expect(page.locator("#evidence .signal-group")).toHaveAttribute("open", "");
});

test("A signal-only day explains a thin AI summary before spending a model call", async ({ page }) => {
  await mockDaily(page); await mockGenerationSettings(page);
  const data = dailyResponse();
  data.current_revision = null;
  data.automated_evidence.events = [
    { id: "sig_1", source: "claude-code/fedora", timestamp: "2026-09-08T08:59:00Z", message: "Claude Code session started", metadata: { event_type: "start" } },
    { id: "sig_2", source: "claude-code/fedora", timestamp: "2026-09-08T09:01:00Z", message: "Claude Code turn completed", metadata: { event_type: "complete" } },
  ];
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  const bodies = [];
  await page.route("**/api/v2/daily/2026-09-08/generate", route => { bodies.push(route.request().postDataJSON()); return route.fulfill({ status: 503, json: { error: "Unavailable" } }); });
  await openDaily(page);
  await expect(page.locator("#generation-preparation-mode")).toHaveValue("semantic");
  await page.locator("#generate").click();
  await expect(page.locator("#signal-precheck")).toBeVisible();
  await expect(page.locator("#signal-precheck-record")).toBeFocused();
  expect(bodies).toHaveLength(0);
  await page.getByRole("button", { name: "Create anyway", exact: true }).click();
  await expect.poll(() => bodies.length).toBe(1);
  await expect(page.locator("#signal-precheck")).toBeHidden();
});

test("A failed draft is calm, offers the activity list first and keeps diagnostics collapsed", async ({ page }) => {
  await mockDaily(page);
  const attempt = { id: "failed_calm", local_date: "2026-09-08", state: "failed", stage: "complete", failure_code: "model_content_invalid", error: "Daily model output contained an invalid or empty factual workstream. Retry with another tested model. No existing draft was replaced.", started_at: "2026-09-08T07:25:00Z", finished_at: "2026-09-08T07:25:03Z", model_selection: { preparation_mode: "semantic", connection_name: "Local", model: "small" } };
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: { ...dailyResponse(), current_revision: null, generation_attempt: attempt } }));
  await openDaily(page);
  await expect(page.locator("#generation-status")).toHaveClass(/error/);
  await expect(page.locator("#generation-status")).toHaveAttribute("role", "alert");
  await expect(page.locator("#generation-heading")).toHaveText("Couldn't write a summary this time.");
  await expect(page.locator("#generation-heading")).toBeFocused();
  await expect(page.locator("#generation-message")).toHaveText("Your notes, activity and earlier draft are unchanged.");
  await expect(page.locator("#generation-message")).not.toContainText("tested model");
  await expect(page.locator("#use-activity-record")).toHaveClass(/primary/);
  await expect(page.getByRole("button", { name: "Try again", exact: true })).toHaveCount(1);
  await expect(page.locator("#draft-card .draft-start")).toBeHidden();
  await expect(page.locator("#generation-error")).not.toHaveAttribute("open", "");
  await showFailureDetails(page);
  await expect(page.locator("#generation-error-text")).toContainText("Code: model_content_invalid");
  await expect(page.locator("#generation-error-text")).toContainText("Model: Local / small");
});

test("Connect an agent gives ready commands per agent with the chosen address and a connection check", async ({ page }) => {
  const requests = await mockDaily(page);
  await page.addInitScript(() => localStorage.removeItem("logInbox.agentAddress"));
  await openDaily(page);
  await settingsLink(page).click();
  await expect(page.getByRole("tab", { name: "Claude Code" })).toHaveAttribute("aria-selected", "true");
  await expect(page.locator("#agent-connect-status")).toContainText("Connected · last event 2 min ago from claude-code/fedora");
  await expect(page.locator("#agent-connect-steps")).toContainText("log-inbox http://127.0.0.1:8787/mcp");
  await expect(page.locator("#agent-connect-steps")).toContainText(`curl -fsSL http://daily.log-inbox.test/assets/claude-code-log-inbox.py`);
  await expect(page.locator("#agent-connect-steps")).not.toContainText("{{");
  await expect(page.locator("#agent-connect-steps .agent-connect-step")).toHaveCount(4);
  await expect(page.locator("#agent-connect-steps button")).toHaveCount(3);
  await page.locator("#agent-connect-address").fill("http://10.0.2.2:8787/");
  await expect(page.locator("#agent-connect-steps")).toContainText("log-inbox http://10.0.2.2:8787/mcp");
  await page.getByRole("tab", { name: "Codex" }).click();
  await expect(page.locator("#agent-connect-status")).toContainText("No events from Codex yet");
  await expect(page.locator("#agent-connect-steps")).toContainText("--url http://10.0.2.2:8787/mcp --bearer-token-env-var LOG_INBOX_API_KEY");
  const before = requests.filter(request => request.path === "/api/v2/settings/agent-connections").length;
  await page.getByRole("button", { name: "Check connection" }).click();
  await expect.poll(() => requests.filter(request => request.path === "/api/v2/settings/agent-connections").length).toBe(before + 1);
});

// ---- Daily: date count, inline note line, Activity grouped by Space ----

const spaceNodes = [
  { id: 2, parent_id: null, kind: "product", name: "Sweet CRM", origin: "written", aliases: [], last_activity: "2026-09-08" },
  { id: 3, parent_id: 2, kind: "feature", name: "Onboarding", origin: "written", aliases: [], last_activity: "2026-09-08" },
];
const placed = (id, message, path) => ({ id, source: "codex/fedora", timestamp: "2026-09-08T09:00:00Z", message, metadata: {}, space_path: path });
const crm = [{ id: 2, name: "Sweet CRM" }, { id: 3, name: "Onboarding" }];

async function mockNotesDay(page, extra = {}) {
  await mockDaily(page);
  const data = dailyResponse();
  data.current_revision = null;
  data.current_snapshot_evidence = [];
  data.manual_entries = [];
  data.owner_notes = [];
  Object.assign(data, extra);
  await page.route("**/api/v2/space", route => route.fulfill({ json: { nodes: spaceNodes } }));
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  return data;
}

test("Daily date bar counts agent reports and notes", async ({ page }) => {
  await mockNotesDay(page, {
    automated_evidence: { events: [placed("a", "One", crm), placed("b", "Two", null), { id: "s", source: "codex/fedora", timestamp: "2026-09-08T08:00:00Z", message: "Session started", metadata: { event_type: "start" } }], returned_count: 3, truncated: false, limit: 500 },
    owner_notes: [{ id: "n1", text: "thought", minutes: null, path: null, space_path: null }],
    manual_entries: [{ id: "old", text: "Older words", references: [], created_at: "2026-09-08T08:00:00Z", updated_at: "2026-09-08T08:00:00Z" }],
  });
  await openDaily(page);
  await expect(page.locator("#day-count")).toHaveText("2 agent reports · 2 notes");
  await expect(page.locator("#previous-day")).toBeVisible();
  await expect(page.locator("#today")).toBeVisible();
});

test("Daily quick add: optional duration, combobox, warning, list, edit and delete", async ({ page }) => {
  const data = await mockNotesDay(page, {
    manual_entries: [{ id: "old", text: "Older words", references: [], created_at: "2026-09-08T08:00:00Z", updated_at: "2026-09-08T08:00:00Z" }],
  });
  const posts = [];
  const puts = [];
  const putPaths = [];
  const deletes = [];
  let seq = 0;
  await page.route("**/api/v2/manual-entries**", route => {
    const request = route.request();
    if (request.method() === "POST" || request.method() === "PUT") {
      const body = request.postDataJSON();
      (request.method() === "PUT" ? puts : posts).push(body);
      const id = `evt_${++seq}`;
      if (request.method() === "PUT") {
        putPaths.push(new URL(request.url()).pathname);
        data.owner_notes = data.owner_notes.filter(note => !request.url().endsWith(note.id));
      }
      const match = body.line.match(/^\[([^\]]*)\]\s*(.*?)\s*(?:(\d+)m)?$/);
      data.owner_notes.push({ id, text: match ? match[2] : body.line, minutes: match?.[3] ? Number(match[3]) : null, path: match ? match[1].split(" › ") : null, space_path: match ? crm : null });
      return route.fulfill({ json: { event_id: id, entry: {} } });
    }
    deletes.push(new URL(request.url()).pathname);
    data.owner_notes = data.owner_notes.filter(note => !request.url().endsWith(note.id));
    return route.fulfill({ json: { deleted: true } });
  });
  await openDaily(page);
  await expect(page.locator("#notes-card")).toContainText("Press n to jump here");
  await expect(page.locator("#manual-list .manual-item[data-kind=older]")).toContainText("older note");
  await expect(page.locator("#manual-list .manual-item[data-kind=older] .note-hours")).toHaveText("note");

  // n focuses the line, but not while typing elsewhere.
  await page.locator("#day-title").click();
  await page.keyboard.press("n");
  const line = page.locator("#note-quick-add input");
  await expect(line).toBeFocused();

  // Same combobox: products suggested, Tab accepts.
  await line.pressSequentially("[Sw");
  await expect(page.getByRole("option", { name: /Sweet CRM/ })).toBeVisible();
  await line.press("Tab");
  await expect(line).toHaveValue("[Sweet CRM › ");
  await line.pressSequentially("Onb");
  await line.press("Tab");
  await expect(line).toHaveValue("[Sweet CRM › Onboarding] ");

  // A bare trailing number is not a duration.
  await line.pressSequentially("customer call 45");
  await expect(page.locator("#note-quick-add .qn-preview")).toContainText("Use 45m or 45h");
  await line.press("Escape");
  await line.pressSequentially("m");
  await expect(page.locator("#note-quick-add .qn-preview")).toContainText("= 45m");
  await line.press("Enter");
  await expect.poll(() => posts.length).toBe(1);
  expect(posts[0]).toEqual({ line: "[Sweet CRM › Onboarding] customer call 45m", date: "2026-09-08", note: true });
  const timed = page.locator(".manual-item[data-kind=note]").first();
  await expect(timed.locator(".note-hours")).toHaveText("45m");
  await expect(timed).toContainText("Sweet CRM › Onboarding");
  await expect(timed).toContainText("customer call");
  await expect(page.locator("#manual-list .also")).toContainText("On your time report");
  await expect(page.locator("#manual-list .also a")).toHaveAttribute("href", /^\/time-report\?week=\d{4}-W\d+$/);

  // A note without a duration is allowed.
  await line.fill("just a thought");
  await expect(page.locator("#note-quick-add .qn-preview")).toContainText("Note, no hours");
  await line.press("Enter");
  await expect.poll(() => posts.length).toBe(2);
  await expect(page.locator(".manual-item[data-kind=note]").nth(1).locator(".note-hours")).toHaveText("note");

  // Edit is one PUT that replaces the note on the server; no client-side delete.
  await page.locator(".manual-item[data-kind=note]").first().getByRole("button", { name: "Edit" }).click();
  await expect(line).toHaveValue("[Sweet CRM › Onboarding] customer call 45m");
  await line.fill("[Sweet CRM › Onboarding] customer call 60m");
  await line.press("Enter");
  await expect.poll(() => putPaths).toEqual(["/api/v2/manual-entries/evt_1"]);
  expect(puts[0].line).toContain("60m");
  expect(deletes).toEqual([]);
  await expect(page.locator(".manual-item[data-kind=note] .note-hours").first()).toHaveText("note");

  // Delete a note.
  await page.locator(".manual-item[data-kind=note]").first().getByRole("button", { name: "Delete" }).click();
  await expect.poll(() => deletes.length).toBe(1);
});

test("Daily activity is grouped by Space page, collapsible, with Other last", async ({ page }) => {
  await mockNotesDay(page, {
    automated_evidence: { events: [
      placed("o1", "Unplaced session work", null),
      placed("c1", "Reworked intro call flow", crm),
      placed("c2", "Fixed the contact import", crm),
      placed("l1", "Ingest API review", [{ id: 9, name: "Log Inbox" }]),
    ], returned_count: 4, truncated: false, limit: 500 },
  });
  await openDaily(page);
  await expect(page.locator("#activity-card")).toContainText("This is what your summary and Space are built from.");
  await page.locator("#activity-details").evaluate(node => { node.open = true; });
  const titles = page.locator("#evidence .evidence-group-title");
  await expect(titles).toHaveText(["Log Inbox", "Sweet CRM › Onboarding", "Other · not placed yet"]);
  await expect(page.locator("#evidence .evidence-group").nth(1)).toContainText("2 reports");
  await expect(page.getByRole("link", { name: "Open in Space ›" })).toHaveCount(2);
  await expect(page.getByRole("link", { name: "Open in Space ›" }).nth(1)).toHaveAttribute("href", "/space?node=3");
  // Other has no Space link; collapse hides its reports.
  const other = page.locator("#evidence .evidence-group").nth(2);
  await expect(other.getByRole("link")).toHaveCount(0);
  await expect(other.locator(".evidence-item")).toBeVisible();
  await other.getByRole("button", { name: /Other/ }).click();
  await expect(other.locator(".evidence-item")).toBeHidden();
  // Search still works and opens the group holding a match.
  await page.getByLabel("Search automated activity").fill("Unplaced");
  await expect(other.locator(".evidence-item")).toBeVisible();
  await expect(page.locator("#evidence .evidence-group:visible")).toHaveCount(1);
});


test("Settings section history preserves dirty forms and cancelled Back restores the route", async ({ page }) => {
  await mockDaily(page);
  await openDaily(page);
  await settingsLink(page).click();
  await settingsSection(page, "sync");
  await page.getByLabel("Daily folder").fill("Keep this journal");
  await settingsSection(page, "draft");
  await page.getByLabel("Preparation time").fill("06:45");
  await page.goBack();
  await expect(page).toHaveURL(/settings\?section=sync$/);
  await expect(page.getByLabel("Daily folder")).toHaveValue("Keep this journal");
  await page.goForward();
  await expect(page).toHaveURL(/settings\?section=draft$/);
  await expect(page.getByLabel("Preparation time")).toHaveValue("06:45");
  await page.goBack();
  await page.goBack();
  await expect(page).toHaveURL(/settings\?section=agents$/);
  const dismissed = new Promise(resolve => page.once("dialog", async dialog => { await dialog.dismiss(); resolve(); }));
  await page.evaluate(() => history.back());
  await dismissed;
  await expect(page).toHaveURL(/settings\?section=agents$/);
  await settingsSection(page, "sync");
  await expect(page.getByLabel("Daily folder")).toHaveValue("Keep this journal");
});


test("Sign-in keeps the selected Settings destination and loads its real values", async ({ page }) => {
  const requests = await mockDaily(page);
  await page.goto("http://daily.log-inbox.test/settings?section=draft");
  await expect(page.locator("#settings-context")).toHaveText("Daily draft");
  await expect(page.locator(".settings-layout")).toBeHidden();
  await page.locator('[data-settings-link="sync"]').click();
  await expect(page).toHaveURL(/settings\?section=sync$/);
  expect(requests.filter(request => request.path.startsWith("/api/") && !["/api/v2/auth/session", "/api/v2/activity/latest"].includes(request.path))).toEqual([]);
  await page.getByLabel("Owner secret").fill("fixture owner secret");
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.locator(".settings-layout")).toBeVisible();
  await expect(page).toHaveURL(/settings\?section=sync$/);
  await expect(page.getByLabel("Daily folder")).toHaveValue("Work Log");
  await expect(page.locator('[data-settings-link="sync"]')).not.toContainText("Unsaved");
});


for (const path of ["/", "/?focus=note", "/?date=2026-09-07"]) {
  test(`Signed-out Daily preserves ${path} and resumes its destination on sign-in`, async ({ page }) => {
    await mockDaily(page);
    await page.goto(`http://daily.log-inbox.test${path}`);
    await expect(page.getByLabel("Owner secret")).toBeVisible();
    await expect(page).toHaveURL(`http://daily.log-inbox.test${path}`);
    await page.getByLabel("Owner secret").fill("fixture owner secret");
    await page.getByRole("button", { name: "Sign in" }).click();
    await expect(page.locator("#day")).toHaveValue(path.includes("2026-09-07") ? "2026-09-07" : "2026-09-08");
    if (path.includes("focus")) await expect(page.locator("#note-quick-add input")).toBeFocused();
  });
}


test("Expired Daily session hides protected Settings and stops reads while signed out", async ({ page }) => {
  const requests = await mockDaily(page);
  await openDaily(page);
  await settingsLink(page).click();
  await settingsSection(page, "sync");
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ status: 401, json: { error: "Sign in required" } }));
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await expect(page.getByLabel("Owner secret")).toBeVisible();
  await expect(page.locator(".settings-layout")).toBeHidden();
  await expect(page.locator("#settings-page-notice")).toBeHidden();
  await expect(page.locator("#daily-app")).toBeHidden();
  const count = requests.length;
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await page.waitForTimeout(100);
  expect(requests.length).toBe(count);
});

 test("extended exact source projection retains Unicode and exclusion bounds", () => {
  const text = "界".repeat(429) + " but acceptance remains pending";
  const fact = {text, evidence_event_ids:["source"], source_clauses:[{text,evidence_event_id:"source"}]};
  expect(reviewedFactText(fact,new Set())).toBe(text);
  expect(reviewedFactText(fact,new Set(["source"]))).toBeNull();
  const oversized = "界".repeat(2049);
  expect(reviewedFactText({...fact,text:oversized,source_clauses:[{text:oversized,evidence_event_id:"source"}]},new Set())).toBeNull();
});

for (const width of [1440, 390]) {
  test(`Daily explicit review and exports use the saved server projection at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    const requests = await mockDaily(page);
    const data = dailyResponse();
    data.current_revision.content_hash = "content_fixture";
    data.review_projection_hash = "projection_fixture";
    data.current_revision_reviewed = false;
    await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
    let reviewBody;
    await page.route("**/api/v2/daily/2026-09-08/review", async route => {
      reviewBody = route.request().postDataJSON();
      data.current_revision_reviewed = true;
      await route.fulfill({ json: { reviewed: true } });
    });
    await page.addInitScript(() => Object.defineProperty(navigator, "clipboard", { value: { writeText: async text => { window.copiedSummary = text; } } }));
    await openDaily(page);
    await page.getByRole("button", { name: "Copy summary", exact: true }).click();
    await expect.poll(() => page.evaluate(() => window.copiedSummary)).toBe(data.preview_markdown);
    const downloadPromise = page.waitForEvent("download");
    await page.getByRole("button", { name: "Download Markdown", exact: true }).click();
    const download = await downloadPromise;
    expect(download.suggestedFilename()).toBe("daily-2026-09-08.md");
    expect(reviewBody).toBeUndefined();
    const review = page.getByRole("button", { name: "Mark as reviewed", exact: true });
    await review.focus();
    await page.keyboard.press("Enter");
    await expect(page.locator("#mark-reviewed")).toHaveText("Reviewed");
    expect(reviewBody).toEqual({ expected_revision_id: "revision_1", expected_revision_content_hash: "content_fixture", expected_review_projection_hash: "projection_fixture" });
    expect(requests.some(r => r.path.endsWith("/apply"))).toBe(false);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  });
}

test("Daily stale review refreshes without approving a newer revision", async ({ page }) => {
  await mockDaily(page);
  let data = dailyResponse();
  data.current_revision.content_hash = "first_hash";
  data.review_projection_hash = "first_projection";
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await page.route("**/api/v2/daily/2026-09-08/review", async route => {
    data = dailyResponse("2026-09-08", { revisionId: "revision_2" });
    data.current_revision.revision_number = 2;
    data.reviewed_revision = { revision_id: "revision_1", revision_number: 1, reviewed_at: "2026-09-08T10:00:00Z" };
    data.reviewed_preview_markdown = "Previously reviewed summary";
    await route.fulfill({ status: 409, json: { error: "Projection changed" } });
  });
  await openDaily(page);
  await page.getByRole("button", { name: "Mark as reviewed", exact: true }).click();
  await expect(page.locator("#notice")).toContainText("Inspect the refreshed summary");
  await expect(page.locator("#status")).toContainText("Not reviewed");
  await page.locator("#previous-review summary").click();
  await expect(page.locator("#previous-review-markdown")).toHaveText("Previously reviewed summary");
  await expect(page.locator("#mark-reviewed")).toBeEnabled();
});

for (const staleField of ["revision", "projection"]) {
  test(`Apply refuses a server-side ${staleField} change before showing confirmation`, async ({ page }) => {
    await mockDaily(page);
    const data = dailyResponse();
    data.current_revision.content_hash = "a".repeat(64);
    data.review_projection_hash = "b".repeat(64);
    let changed = false;
    await page.route("**/api/v2/daily/2026-09-08", route => {
      const fresh = structuredClone(data);
      if (changed) {
        if (staleField === "revision") fresh.current_revision.id = "revision_2";
        else fresh.review_projection_hash = "c".repeat(64);
      }
      return route.fulfill({ json: fresh });
    });
    await page.route("**/api/v2/daily/2026-09-08/apply-preview", route => {
      changed = true;
      return route.fulfill({ json: { revision_id: "revision_1", revision_content_hash: "a".repeat(64), review_projection_hash: "b".repeat(64) } });
    });
    await openDaily(page);
    await page.locator("#review-apply").click();
    await expect(page.locator("#notice")).toContainText("Inspect it again before Apply");
    await expect(page.locator("#apply-dialog")).toBeHidden();
  });
}

test("A review in flight holds the selected day until its response completes", async ({ page }) => {
  await mockDaily(page);
  const data = dailyResponse();
  data.current_revision.content_hash = "a".repeat(64);
  data.review_projection_hash = "b".repeat(64);
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  let finish;
  const response = new Promise(resolve => { finish = resolve; });
  await page.route("**/api/v2/daily/2026-09-08/review", async route => { await response; await route.fulfill({ json: { reviewed: true } }); });
  await openDaily(page);
  await page.locator("#mark-reviewed").click();
  await page.locator("#next-day").click();
  await expect(page.locator("#day")).toHaveValue("2026-09-08");
  await expect(page.locator("#notice")).toContainText("Please wait");
  finish();
  await expect(page.locator("#notice")).toContainText("marked as reviewed");
});


test("A stale review keeps edits typed while its response was pending and guards reload", async ({ page }) => {
  await mockDaily(page);
  let data = dailyResponse();
  data.current_revision.content_hash = "a".repeat(64);
  data.review_projection_hash = "b".repeat(64);
  let reads = 0;
  await page.route("**/api/v2/daily/2026-09-08", route => { reads++; return route.fulfill({ json: data }); });
  let finish;
  const pending = new Promise(resolve => { finish = resolve; });
  await page.route("**/api/v2/daily/2026-09-08/review", async route => {
    await pending;
    await route.fulfill({ status: 409, json: { error: "Projection changed" } });
  });
  await openDaily(page);
  await page.locator("#mark-reviewed").click();
  await page.getByRole("button", { name: "Edit draft", exact: true }).click();
  await page.getByLabel("Workstream 1 title").fill("Keep this owner correction");
  data = dailyResponse("2026-09-08", { revisionId: "revision_2" });
  const readsBeforeResponse = reads;
  finish();
  await expect(page.locator("#notice")).toContainText("Your pending edits are retained");
  expect(reads).toBe(readsBeforeResponse);
  await expect(page.getByLabel("Workstream 1 title")).toHaveValue("Keep this owner correction");
  await expect(page.locator("#status")).toContainText("Revision 1");
  expect(await page.evaluate(() => {
    const event = new Event("beforeunload", { cancelable: true });
    dispatchEvent(event);
    return event.defaultPrevented;
  })).toBe(true);
  await expect(page.locator("#copy-draft")).toBeDisabled();
  expect(await page.evaluate(() => Object.keys(sessionStorage).filter(key => key.includes("reviewConflict")))).toEqual([]);
});

test("Mixed late updates retain individual Undo in rebuilt comparison and Activity", async ({ page }) => {
  await mockDaily(page);
  let data = dailyResponse("2026-09-08", { lateEvidence: true });
  data.automated_evidence.events.push({ id: "evt_other", source: "codex/fixture", timestamp: "2026-09-08T11:00:00Z", message: "Optional deployment follow-up." });
  data.new_event_ids = ["evt_late", "evt_other"];
  data.new_evidence_count = 2;
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await page.route("**/api/v2/daily/2026-09-08/late-evidence", route => {
    expect(route.request().postDataJSON().event_ids).toEqual(["evt_other"]);
    data.active_late_evidence_deferrals = [{ event_id: "evt_other", revision_id: "revision_1", available: true }];
    data.new_event_ids = ["evt_late"];
    return route.fulfill({ json: {} });
  });
  await page.route("**/api/v2/daily/2026-09-08/generate", route => {
    data.current_revision.id = "revision_2";
    data.current_revision.revision_number = 2;
    data.preview_markdown = "Updated summary includes selected late deployment evidence.";
    data.new_event_ids = [];
    data.new_evidence_count = 0;
    data.candidate_freshness = "current";
    return route.fulfill({ json: {} });
  });
  let undone;
  await page.route("**/api/v2/daily/2026-09-08/late-evidence/evt_other", route => {
    undone = { method: route.request().method(), body: route.request().postDataJSON() };
    data.active_late_evidence_deferrals = [];
    data.new_event_ids = ["evt_other"];
    data.candidate_freshness = "update_available";
    return route.fulfill({ json: {} });
  });
  await openDaily(page);
  await page.locator("#updates-review").click();
  await page.getByRole("checkbox", { name: /Optional deployment follow-up/ }).uncheck();
  await page.getByRole("button", { name: "Update summary with 1", exact: true }).click();
  const comparison = page.locator("#rebuild-dialog");
  await expect(comparison).toBeVisible();
  await expect(comparison.locator("#rebuild-skipped-list")).toContainText("Optional deployment follow-up");
  await page.getByRole("button", { name: "Inspect later", exact: true }).click();
  await showActivity(page);
  await expect(page.locator("#evidence").getByRole("button", { name: "Undo skip", exact: true })).toBeVisible();
  await page.locator("#mark-reviewed").click();
  await expect(comparison).toBeVisible();
  await comparison.getByRole("button", { name: "Undo skip", exact: true }).click();
  await expect(comparison).toBeHidden();
  expect(undone).toEqual({ method: "DELETE", body: { expected_revision_id: "revision_2" } });
  await expect(page.locator("#updates-notice")).toContainText("1 update arrived");
  await expect(page.locator("#status")).toContainText("Not reviewed");
});


test("A saved evidence omission refreshes rebuilt comparison identity before acceptance", async ({ page }) => {
  await mockDaily(page);
  const data = dailyResponse("2026-09-08", { lateEvidence: true });
  data.review_projection_hash = "a".repeat(64);
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  await page.route("**/api/v2/daily/2026-09-08/generate", route => {
    data.current_revision.id = "revision_2";
    data.current_revision.revision_number = 2;
    data.new_event_ids = [];
    data.new_evidence_count = 0;
    data.candidate_freshness = "current";
    data.preview_markdown = "Rebuilt summary before omission";
    return route.fulfill({ json: {} });
  });
  await page.route("**/api/v2/daily/2026-09-08/evidence", route => {
    data.review_projection_hash = "b".repeat(64);
    data.preview_markdown = "Rebuilt summary with saved omission";
    data.current_snapshot_evidence[0].disposition = "omit";
    return route.fulfill({ json: {} });
  });
  await page.route("**/api/v2/daily/2026-09-08/apply-preview", route => route.fulfill({ json: {
    revision_id: "revision_2", review_projection_hash: data.review_projection_hash,
    destination_path: data.destination_path, block_id: "fixture", previous_block: null, next_block: data.preview_markdown,
  } }));
  await openDaily(page);
  await page.locator("#updates-review").click();
  await page.getByRole("button", { name: "Update summary with 1", exact: true }).click();
  await expect(page.locator("#rebuild-dialog")).toBeVisible();
  await page.getByRole("button", { name: "Inspect later", exact: true }).click();
  await showActivity(page);
  await page.getByLabel(/Evidence decision:/).first().selectOption("omit");
  await page.getByRole("button", { name: "Apply all", exact: true }).click();
  await expect(page.locator("#notice")).toContainText("Applied 1 evidence decision");
  await page.locator("#review-apply").click();
  await expect(page.locator("#rebuild-dialog")).toBeVisible();
  await expect(page.locator("#rebuild-after")).toHaveText("Rebuilt summary with saved omission");
  await expect(page.locator("#apply-dialog")).toBeHidden();
  await page.getByRole("button", { name: "Accept updated summary", exact: true }).click();
  await expect(page.locator("#apply-dialog")).toBeVisible();
});

test("Only verified file conflicts allow a fresh Apply preview and confirmation", async ({ page }) => {
  const requests = await mockDaily(page);
  const operation = { id: "apply_fixture", state: "reconciliation_required", can_retry: true, can_preview_again: false };
  const data = dailyResponse("2026-09-08", { applyStatus: operation });
  await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
  let verifications = 0;
  await page.route("**/api/v2/daily/2026-09-08/apply/apply_fixture/retry", route => {
    operation.can_preview_again = ++verifications === 1;
    return route.fulfill({ json: { operation } });
  });
  let confirmed = 0;
  await page.route("**/api/v2/daily/2026-09-08/apply", route => {
    confirmed++;
    operation.can_preview_again = false;
    return route.fulfill({ status: 409, json: { error: "File changed again; verify before a fresh preview." } });
  });
  await openDaily(page);
  await expect(page.locator("#review-apply")).toBeDisabled();
  expect(requests.some(r => r.path.endsWith("/apply-preview"))).toBe(false);
  await page.locator("#retry-apply").click();
  await expect(page.locator("#review-apply")).toBeEnabled();
  await expect(page.locator("#apply-attention-detail")).toContainText("file conflict was verified");
  await page.locator("#review-apply").click();
  await expect(page.locator("#apply-dialog")).toBeVisible();
  expect(confirmed).toBe(0);
  await page.locator("#confirm-apply").click();
  await expect(page.locator("#notice")).toContainText("File changed again");
  expect(confirmed).toBe(1);
  await expect(page.locator("#apply-dialog")).toBeHidden();
  await expect(page.locator("#review-apply")).toBeDisabled();
  // The next day read reflects the newly unknown file state.
  await page.locator("#retry-apply").click();
  await expect(page.locator("#retry-apply")).toBeVisible();
  await expect(page.locator("#review-apply")).toBeDisabled();
});

for (const mobile of [false, true]) {
  for (const status of ["partial", "complete", "unknown", "empty", "non-recap"]) {
    test(`Recap citation coverage ${status} ${mobile ? "mobile" : "desktop"}`, async ({ page }) => {
      if (mobile) await page.setViewportSize({ width: 390, height: 844 });
      await mockDaily(page);
      const data = dailyResponse();
      const fact = { text: "Synthetic recap", evidence_event_ids: ["evt_1"] };
      if (status !== "non-recap") data.current_revision.content.recap = { summary: fact, topics: [] };
      if (status === "partial" || status === "complete" || status === "empty") data.recap_coverage = {
        status: status === "empty" ? "complete" : status, required_report_count: status === "empty" ? 0 : 10, cited_required_report_count: status === "empty" ? 0 : status === "partial" ? 1 : 10,
        missed_report_count: status === "partial" ? 9 : 0,
        missed_report_ids: status === "partial" ? ["evt_2"] : []
      };
      data.automated_evidence.events.push({ id: "evt_2", source: "synthetic", message: "Missed synthetic report " + "x".repeat(500), timestamp: "2026-09-08T10:00:00Z" });
      data.reviewed_revision = { revision_number: 0, reviewed_at: "2026-09-08T08:00:00Z" };
      data.reviewed_recap_coverage = status === "non-recap" ? null : { status: "unknown" };
      data.reviewed_preview_markdown = "Earlier reviewed Markdown";
      await page.route("**/api/v2/daily/2026-09-08", route => route.fulfill({ json: data }));
      await openDaily(page);
      const warning = page.locator("#recap-coverage");
      if (status === "non-recap") {
        await expect(warning).toBeHidden();
        await expect(page.locator("#export-recap-coverage")).toBeHidden();
      } else {
        await expect(warning).toContainText((status === "unknown" || status === "empty") ? "Citation coverage unknown" : `${status === "partial" ? "Partial" : "Complete"} citation coverage`);
        await expect(page.locator("#export-recap-coverage")).toBeVisible();
      }
      await page.locator("#previous-review > summary").click();
      if (status === "non-recap") await expect(page.locator("#reviewed-recap-coverage")).toBeHidden();
      else await expect(page.locator("#reviewed-recap-coverage")).toContainText("Citation coverage unknown");
      if (status === "complete") await expect(warning).not.toContainText("0 not cited");
      if (status === "empty") await expect(warning).not.toContainText("0 of 0");
      await expect(page.locator("#previous-review-markdown")).toHaveText("Earlier reviewed Markdown");
      await expect(page.locator("#status")).toContainText("Not reviewed");
      if (status === "partial") {
        await expect(warning).toContainText("1 of 10 required reports cited · 9 not cited");
        await page.locator("#edit-draft").click();
        await page.getByLabel("Day summary", { exact: true }).fill("Unsaved synthetic edit");
        await warning.getByText("Inspect reports not cited", { exact: true }).click();
        await expect(warning).toContainText("Missed synthetic report");
        await expect(page.getByLabel("Day summary", { exact: true })).toHaveValue("Unsaved synthetic edit");
        page.once("dialog", dialog => dialog.accept());
        await page.locator("#edit-draft").click();
        await page.route("**/api/v2/daily/2026-09-08/apply-preview", route => route.fulfill({ json: {
          revision_id: data.current_revision.id, revision_content_hash: data.current_revision.content_hash,
          destination_path: data.destination_path, block_id: "synthetic", previous_block: "Old", next_block: data.preview_markdown
        } }));
        await page.getByRole("button", { name: "Review & save", exact: true }).click();
        await expect(page.locator("#apply-recap-coverage")).toContainText("Partial citation coverage");
        await page.locator("#apply-recap-coverage summary").click();
        await expect(page.locator("#apply-recap-coverage")).toContainText("Missed synthetic report");
        await expect(page.locator("#apply-after-raw")).toHaveText(data.preview_markdown);
        await page.locator("#cancel-apply").click();
        await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async text => { window.coverageCopy = text; } } }));
        await page.locator("#copy-draft").click();
        expect(await page.evaluate(() => window.coverageCopy)).toBe(data.preview_markdown);
      }
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    });
  }
}
