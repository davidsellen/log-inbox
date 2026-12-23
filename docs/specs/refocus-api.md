# Refocused Dashboard API

Status: active Daily interface.

All routes use exact configured Host/Origin boundaries. Error responses have `{ "error": "..." }`.

The Daily server exposes only the authenticated v2 Daily/settings/migration routes, health endpoint, and static root assets. Removed browser-vault, proposal/consolidation, and Daily-service `/mcp` routes have no runtime aliases. The separate collector exposes the ingestion-only MCP endpoint.

## Compact Dashboard browser route

`/?view=dashboard` selects the authenticated browser overview without changing the selected Daily date. Existing guarded navigation handles Back/Forward and preserves in-memory Daily edits. The view reuses `GET /api/v2/daily/overview`, `GET /api/v2/settings/automation`, and `GET /api/v2/settings/generation/history`; it adds no endpoint or mutation. Refresh is explicit, with workspace-local snapshot time and per-section unavailable/last-known feedback. Scheduler records remain historical data; effective paused/out-of-window labels do not update their stored state.

## Activity-record creation

`POST /api/v2/daily/{date}/activity-record` requires `draft:generate`, an authenticated session, and CSRF. It accepts no record content and returns `201` with the created proposal revision. The server groups the day's original events without a model or Knowledge lookup, preserving manual-note IDs. An active generation, existing draft, dismissed day, empty day, or known expired snapshot evidence returns `409`; more than 500 events returns `422` rather than a partial record. Creation uses the generation guard and an expected-empty-current-revision transaction check. It writes app state only; preview and Apply remain unchanged.

## Authentication endpoints

### `POST /api/v2/auth/login`

Body: `{ "owner_secret": "...", "remember_me": true|false }`. Requires an allowed Host and Origin. Returns an `HttpOnly`, `SameSite=Strict` session cookie plus an in-memory CSRF token. Remembered sessions last up to 30 days; other sessions last up to eight hours. The cookie is `Secure` when the validated login request uses an HTTPS origin, which keeps explicitly allowed HTTP and HTTPS deployments independent.

### `GET /api/v2/auth/session`

Requires the session cookie and `logs:read`. Returns the granted scopes, absolute expiry, and a stable session-bound CSRF token so reload restores mutation access without invalidating another open tab. The restore token is domain-separated from the opaque cookie; the original login token remains accepted for that session. Neither the owner secret nor CSRF tokens are placed in persistent browser storage.

### `POST /api/v2/auth/logout`

Requires the session cookie, an allowed Host/Origin, and the matching `X-CSRF-Token`. Revokes the server-side session and expires the cookie.

## Workspace settings

The host or Compose configuration mounts one Markdown workspace at `LOG_INBOX_WORKSPACE_DIR` (default `/workspace`). A browser cannot mount a directory from the device on which it happens to be open; the service inspects the server-side mount without writing marker files and derives a replacement-sensitive binding from its canonical identity.

### `GET /api/v2/settings/workspace`

Requires `logs:read`. Returns the configured server path, the active stable profile when present, and whether its reviewed binding still matches the mounted directory. The profile field `markdown_sync_enabled` records whether Daily can offer Apply. A local profile with sync off still supports Daily, Space and Time report.

### `POST /api/v2/settings/workspace/preview`

Requires `settings:write` and CSRF. Validates an IANA timezone, relative daily root, supported date-token pattern, optional existing Markdown template, and link style. It rejects traversal, protected editor/Git locations, symlinks, and non-Markdown targets. The response contains the normalized settings, an example resolved destination, and a digest binding the reviewed values to the current mount. It saves nothing.

First-run local setup sends `markdown_sync_enabled: false`. Preview binds this choice to the settings digest. Omitting the field preserves the current setting or uses the historical enabled default for a first profile. Local setup cannot turn off an existing Markdown destination.

### `PUT /api/v2/settings/workspace`

Requires `settings:write`, CSRF, and the exact preview digest. It activates the first workspace profile or updates the active profile in place using its expected ID and timestamp, preserving the stable workspace ID. Existing days retain their frozen timezone and destination. A replaced mount or stale settings editor returns `409 Conflict` and must be reviewed again.

When sync is off, Daily Apply preview, confirmation and retry return `409 Conflict`. Enabling sync requires an explicit destination preview and save with `markdown_sync_enabled: true`. Saving never applies a draft.

## Dashboard navigation and history

The dashboard no longer displays a recent-day list or exposes its count setting. The existing dashboard-preference endpoint and overview limit remain supported for API compatibility; no stored preferences are deleted.

`GET /api/v2/settings/dashboard` requires `logs:read` and an active reviewed workspace. Returns `{ "recent_days": 10 }` by default. `PUT` accepts the same shape with 7, 10, 14 or 30, requires `settings:write` and CSRF, and saves only workspace-scoped app preferences. Invalid values return 400; no scheduling, retention or Markdown behaviour changes. Explicit saves use last-write-wins semantics for this display-only setting.

`GET /api/v2/settings/agent-connections` requires `logs:read` and a matching profile. Alongside setup instructions, `latest_report` returns the most recently received non-manual report or null. Use the event timestamp in the workspace timezone to open the corresponding day. Receiving a report does not prove that every configured agent is connected. Setup instructions refer to the ingest credential by variable name.

`GET /api/v2/settings/agent-guidance` requires `logs:read` and returns the workspace's recommended metadata fields, the supported field catalog, a copyable instruction snippet, and bounded coverage grouped by source for up to 500 events from the last 30 days. Coverage is advisory; missing values never block ingestion or Daily generation. `PUT` requires `settings:write` and CSRF and saves a unique subset of supported fields to the active workspace. Log Inbox does not edit agent-local instruction files.

`GET /api/v2/history/search?q=...&cursor=...` requires `logs:read`. The trimmed literal query must contain 1–200 characters. Matching uses Unicode lowercasing without stemming or query syntax. Search covers retained manual notes, automated messages/sources and readable current-draft text, not metadata or prior revisions. Dates use frozen Daily intervals where present and the active timezone for unmaterialized days. No rail lookback applies.

The response is `{ "matches": [{ "local_date", "kind", "id", "target", "excerpt" }], "next_cursor": null|string }`. Kinds are `note`, `activity`, `draft`; draft IDs identify the revision and `target` identifies its workstream (empty for open questions). Other kinds use the item ID and an empty target. Results sort by descending local date, then kind/ID/target for stable continuation. Responses contain at most 20 matching days and 200 items; continue with the returned opaque cursor and the same query. A large day can span pages. Reads reflect live retained data rather than a frozen search snapshot; deletions are excluded on the next search. Malformed queries/cursors return 400.

`GET /api/v2/daily/{date}/activity/{id}` requires `logs:read`. It returns one retained event only if it belongs to the effective Daily interval, allowing exact navigation beyond the 500-event preview. Missing or out-of-day events return 404. It never changes inclusion or review state.

`PUT|DELETE /api/v2/daily/{date}/evidence/{event_id}/metadata` requires `review:write` and CSRF. PUT saves a workspace-scoped overlay for the selected event's `task_id`, otherwise `session_id`, otherwise that event alone. DELETE removes that field's overlay for the same scope. The daily evidence response preserves received `metadata` and adds `effective_metadata`; overlays inform future generation but never rewrite ingested events or existing revisions. Overlays are anchored to retained evidence and expire with that source event.

Search runs on a blocking worker, without holding application writer/generation locks. Excerpts are bounded and must be rendered as text. Search is not a model call and does not index workspace files. Query parameters are API request data, not browser navigation URLs; deployment request logging should avoid retaining query content.

## Knowledge collections

Knowledge collections are optional, named sets of Markdown source folders. They configure context boundaries only: creating, changing, pausing, or removing a collection never creates, moves, edits, or deletes workspace files. Daily generation remains useful without any collection.

### `GET /api/v2/knowledge/collections`

Requires `knowledge:read`. Returns at most eight collection definitions for the active workspace. It never returns Markdown content.

### `POST /api/v2/knowledge/collections/preview`

Requires `knowledge:read` and CSRF. The body contains a label, purpose, one to eight relative include roots, up to 32 relative exclusions, and whether the collection is enabled. The server normalizes and validates paths, rejects traversal, protected metadata, symlinks, exclusions outside the selected roots, and selections over 2,000 Markdown files. Missing roots are explicitly returned for review and contribute no notes; preview and save never create them. The response contains counts and a digest bound to the normalized definition and reviewed workspace mount, but no filenames or note contents. Nothing is saved.

### `POST /api/v2/knowledge/collections`

Requires `settings:write`, CSRF, and the exact preview digest. It creates the reviewed definition and returns `201 Created`. A workspace can have at most eight collections, with labels unique without regard to ASCII case.

### `PUT|DELETE /api/v2/knowledge/collections/{id}`

Requires `settings:write`, CSRF, and the exact current `updated_at`. PUT also requires a fresh matching preview digest. Stale, missing, cross-workspace, or concurrently changed definitions return `409 Conflict`. DELETE removes only the collection definition.

### `GET /api/v2/knowledge/folders?query=...&limit=...`

Requires `knowledge:read`. This is a bounded folder-only typeahead for collection fields, not a vault browser: queries contain 2–100 characters, return at most 20 relative safe directory paths, and never expose filenames or Markdown content.

### `GET /api/v2/knowledge/review?limit=...`

Requires both `knowledge:read` and `logs:read`. It evaluates at most the 500 most recent retained events against enabled collections, saved mappings, and ignored names. The response returns at most 100 curated durable identities, saved mapping status, ignored names, bounded counts, and sanitized diagnostics. Source, branch, task/session, event messages, note bodies, complete catalog metadata, migration provenance, and resolver error text are not returned. If collection resolution is unavailable, names are not guessed, `review_status` is `unavailable`, and `diagnostics.resolution_error_code` identifies the bounded recovery category when known.

### `GET /api/v2/knowledge/notes?query=...&limit=...`

Requires `knowledge:read`. This is a bounded note-only typeahead for canonical mappings, not a file browser. It searches title, safe relative path, and aliases within enabled collections and returns at most 20 title/path options without aliases, references, frontmatter, or body content.

### `POST /api/v2/knowledge/mappings`

Requires `settings:write` and CSRF. It saves one exact durable identity to one existing note selected from an enabled collection. New UI mappings intentionally expose one field/value selector; imported multi-selector and legacy `contains` mappings remain readable and deterministic but are not created by this endpoint. Duplicate selectors conflict. The response explicitly states that the change affects new or regenerated candidates only.

### `PUT|DELETE /api/v2/knowledge/mappings/{id}`

Requires `settings:write`, CSRF, and the exact current `updated_at`. PUT replaces the reviewed single exact selector, target, and enabled state; editing an imported mapping clears its migration provenance. DELETE removes only the mapping. Stale, missing, cross-workspace, duplicate, or out-of-collection targets fail without changing the current Daily candidate or Markdown.

### `POST /api/v2/knowledge/ignored` and `DELETE /api/v2/knowledge/ignored/{id}`

Requires `settings:write` and CSRF. POST hides one reviewed durable field/value from the curated names list; it does not suppress evidence or model input. DELETE makes the name eligible for review again. Both operations affect no Markdown and do not rewrite a current candidate.

### `GET /api/v2/daily/{YYYY-MM-DD}/context`

Requires both `logs:read` and `knowledge:read`. It returns the immutable Knowledge provenance for the current Daily revision, grouped by its workstream IDs, plus a live status: `current`, `changed`, `invalid`, `unavailable`, or `none`. Each note states whether its frozen link is still attached to the current structured revision. For a locally generated bounded-context revision, it also returns only the exact excerpt frozen and sent for that note; link-only revisions expose no note text. The detail never returns other note content, aliases, frontmatter, selectors, collection roots, or event messages.

`changed` is advisory: the reviewed candidate retains its frozen context until regeneration. It includes changes to an excerpt source's usable-content digest. `invalid` means a note used by the revision was removed from the enabled bounded catalog, so Apply preview and a new Apply are rejected until regeneration. Current fingerprints use collection/mapping revisions, catalog identity metadata, and used-note content digests—not retained event bodies—so normal raw-evidence expiry does not make context freshness unknowable.

### `POST /api/v2/daily/{YYYY-MM-DD}/context-comparisons`

Requires `draft:generate` and CSRF. Body contains the exact current `expected_revision_id`. The candidate must be current, unedited, unapplied, backed by live automated evidence, and have frozen Knowledge matches. The server serializes generation and creates two private validated arms from the same immutable evidence/manual IDs, active model fingerprint, and generation contract: one with the frozen Knowledge context and one without Knowledge. It persists a randomized A/B assignment and returns both rendered previews without revealing the assignment. Retrying the exact source revision returns the same comparison and makes no additional model call.

### `POST /api/v2/daily/{YYYY-MM-DD}/context-comparisons/{id}/decision`

Requires `review:write` and CSRF. Body contains the exact source `expected_revision_id`, categorical `usefulness` and `less_editing` values (`a`, `b`, `same`, or `neither`), `continue_with` (`a` or `b`), and an optional 300-byte note. A compare-and-swap rejects stale candidates or repeated decisions. One transaction records the decision, reveals which arm used Knowledge, and promotes the selected arm as a new immutable current revision with the correct context binding. It does not write Markdown.

## Daily read model

### `GET /api/v2/daily/{YYYY-MM-DD}`

Requires the session cookie and `logs:read`. The URL contains a calendar date, never browser-computed UTC bounds. The server returns:

- active workspace ID and frozen IANA timezone;
- server-resolved start/end instants, including DST-short or DST-long days;
- frozen destination for an existing day, otherwise a non-mutating path preview;
- bounded automated evidence and truncation state;
- trusted owner-authored manual entries stored outside ingest;
- frozen day state, current immutable proposal revision and its evidence snapshot when present;
- `generation_attempt`: the latest persisted attempt for this day, including its ID, operation type, state, stage, start/end times, timeout and safe failure detail;
- server-derived candidate freshness, separate new/expired evidence counts, and exact active late-evidence deferrals, so late evidence is never presented as part of an older current draft and raw retention is not mistaken for a new arrival;
- deterministic `preview_markdown` rendered from the structured current revision, trusted manual entries, and evidence dispositions.
- a deliberately limited `current_context_snapshot` status projection when exact Knowledge matching participated: snapshot identity/digest, resolver version, used/resolved counts, and non-sensitive diagnostic counts. Raw collection roots, note metadata, mappings, and source content are never returned by this logs-only route.

The endpoint never creates a day, snapshot, revision, folder, or Markdown file. Missing workspace review or a replaced mount is `409 Conflict`; malformed dates are `400 Bad Request`.

Snapshot evidence carries an `available` flag. Expired raw evidence remains represented by its immutable ID, digest, and review decision; it makes `evidence_complete` false but does not by itself make the candidate stale. Only a live automated event absent from the snapshot, or a changed trusted manual-entry set, requires regeneration.

### `GET /api/v2/daily/overview`

Requires the session cookie and `logs:read`. It returns profile-local `today`, the IANA timezone and server time, summary counts, and at most 1–31 recent meaningful day records. Today is always present; untouched empty past dates are omitted. The bounded discovery window is returned as `window_start` and is derived from the larger of configured catch-up and raw-retention days, capped at 90 calendar days.

Without an explicit `limit`, the endpoint uses the saved dashboard preference (default 10). `recent_days` reports the effective limit. The discovery window is at least that limit; summary counts describe only returned days, not all retained history. An explicit `limit` retains the existing 1–31 clamping behaviour.

Each day exposes independent generation, review, freshness, scheduling, new-evidence, and expired-evidence facts plus one display status. Counts are exact and do not load event messages. Apply state is considered only when it belongs to the exact current revision. A past day is missed only when it has unhandled automated evidence; manual-only days are shown as notes to review. Browser navigation uses the returned profile-local Today rather than the device calendar.

`active_generation` identifies the service's current attempt, if any. `intake` reports today's receipt count, latest receipt time, and at most ten recent source identities with receipt times. Receipt time is deliberately independent of producer event time. This proves activity arrived; it does not claim a producer is continuously connected.

## Manual daily entries

### `POST /api/v2/daily/{YYYY-MM-DD}/manual`

Requires `review:write`, the session cookie, an allowed Host/Origin, and the matching `X-CSRF-Token`. Body:

```json
{
  "text": "Recorded the deployment trade-off.",
  "references": ["https://example.test/decisions/42"]
}
```

The server resolves the active workspace and calendar date, freezes the day destination if this is its first durable activity, and stores the owner-authored prose separately from automated ingest. Text is never sent through the model. References are bounded absolute HTTP(S) URLs. The route does not create or edit Markdown.

## Generate a candidate

### `POST /api/v2/daily/{YYYY-MM-DD}/generate`


Preparation accepts optional `preparation_mode: "source_based" | "semantic"`.
An ordinary request that omits the mode defaults to source-based preparation,
which makes no model requests and does not require provider configuration.
Explicit `connection_id`/`model` selections are rejected in source mode. Semantic
mode preserves provider resolution, consent and strict model validation; it does
not automatically fall back to source mode. Both modes preserve the existing
immutable evidence, edited-candidate, cancellation and explicit Apply contracts.
Attempts and revision provenance capture the mode. Daily reads expose
`revision_preparation_mode`; missing historical mode means semantic generation,
not a newly classified source record. Context adjustments and comparisons inherit
the displayed revision's captured mode. Safe expired-evidence manual amendments
retain historical content/provenance; an incompatible explicit mode change cannot
regenerate from partial evidence. Schedules default to source-based preparation.

Source-mode Knowledge snapshots contain reviewed navigation without note prose,
and preserve raw source identity groups rather than applying Knowledge aliases.
Both source-mode comparison arms use the same exact source ledger and mode. Source comparisons
need no model or provider consent and do not count as model performance samples.


The optional `reference_mode` is `configured` (default) or `none`. `none` is an explicit one-attempt recovery: it omits reference mappings, aliases, links and excerpts without changing collections or mappings. It cannot be combined with context exclusions. The day response's `revision_reference_mode` describes the current revision, not the latest attempted generation.

Attempts additionally expose `reference_mode`, `completed_groups`/`total_groups`, `failure_code` and `recovery_actions`. Counts advance only after validation; `stage=requesting_model_fallback` discloses sequential fallback. `reference_context_invalid` offers `retry_without_references`; transient failures offer `retry`. Technical detail remains bounded and redacted. Reference snapshots must pass the persistence validator before a model request begins.

Requires `draft:generate`, the session cookie, an allowed Host/Origin, and the matching `X-CSRF-Token`. The optional body is `{ "replace_edited": false }`. A context adjustment additionally supplies the exact current `expected_revision_id` and a bounded `context_exclusions` array of `{ "workstream_id", "note_path" }`; either both fields are present or neither is. Accepted generation returns `202 Accepted` with `{ "attempt": ... }`; read the day endpoint for its terminal state and resulting revision. Work survives browser refresh. A competing operation returns `409 Conflict` instead of waiting in an invisible queue.

The server freezes the day, rejects a truncated evidence set, creates an immutable evidence snapshot, and stores a schema-validated immutable proposal revision. An identical evidence/manual/context snapshot reuses the existing current revision instead of calling the model again. New manual entries are attached to the existing structured revision without discarding its edits or calling the model.

When new automated evidence exists and the current revision contains structured edits, generation refuses replacement unless `replace_edited` is explicitly true; this appears as a failed attempt after acceptance. The Daily UI asks for confirmation before sending that authorization. A successful replacement remains a new immutable `regenerated` revision; the edited revision is retained in history. A compare-and-swap also refuses to overwrite a revision edited while the model was responding.

If source evidence from the current snapshot has expired, generation preserves that complete revision and refuses to replace it from a partial event set. Owner-authored manual notes can still be attached without a model call. The owner may explicitly leave each newly arrived event for later; active deferrals are excluded from regeneration and Apply freshness checks only for that exact revision and event digest.

Automated evidence always uses the strict structured evidence contract, even if an ingest producer claims `entry_kind=manual`. Semantic preparation additionally enforces the model response contract. Before preparation, enabled Knowledge collections are read through the workspace capability and used only for reviewed mappings or unique exact title, alias, and typed-reference matches. Source mode uses reviewed navigation and retains raw source groups; a local semantic endpoint may receive the bounded excerpts described in the Knowledge contract. In semantic mode, per-workstream exclusions suppress only excerpt text; canonical-link authorization and grouping remain unchanged. Omitted adjustment fields preserve the current revision's frozen exclusions. Stale or no-longer-resolvable explicit adjustments return `409 Conflict` instead of silently changing meaning. Knowledge resolution failures stop preparation with a bounded reference-context error and preserve the candidate; recovery may explicitly retry without references.

Manual-only days create a reviewable revision without an LLM. Failures after acceptance, including oversized input, missing evidence or unsafe grouping, and in semantic mode model absence, provider failure, invalid JSON or schema mismatch, appear on the attempt; raw log text is never substituted as a candidate. Generation changes SQLite review state only. It does not create a folder or Markdown file. The configured timeout bounds the whole attempt, not each workstream independently. Startup marks unfinished attempts interrupted and preserves existing revisions.

### `POST /api/v2/daily/{YYYY-MM-DD}/generation/{attempt_id}/cancel`

Requires `draft:generate`, the session cookie, an allowed Host/Origin and CSRF. Cancellation is bound to an exact attempt and date. It stops waiting for the model and prevents the cancelled attempt from publishing a revision; it cannot guarantee a remote provider stops computing. Once final persistence has begun, completion wins instead of falsely reporting cancellation. Cancelled scheduled work stays stopped until explicit retry.

## Daily recap coverage

The authenticated Daily read exposes `recap_coverage` for the current revision and `reviewed_recap_coverage` for the reviewed revision. Check that a recap exists before displaying its status. The reviewed field is null when there is no reviewed recap. The status is `complete` when every required report is cited and `partial` when citations are missing. Known results include `required_report_ids`, `cited_required_report_ids`, `missed_report_ids` and `retained_workstream_report_ids` with corresponding singular `_count` fields. These IDs refer to reports in the day’s snapshot. The required set covers at most ten material workstreams. Retention alone says nothing about which reports the short recap cites.

A status of `unknown` omits counts. This includes unavailable evidence, exclusions, altered metadata and a historical review whose original projection cannot be verified. Clients must not substitute coverage from a newer revision. Coverage conveys neither owner approval nor factual accuracy. Review and Apply continue to use the exact saved revision and evidence projection.

## Review a saved summary

### `POST /api/v2/daily/{YYYY-MM-DD}/review`

Requires an authenticated owner session, `review:write`, the allowed origin
and CSRF token. Send the values returned by the latest Daily read.

| Request field | Daily response field |
|---|---|
| `expected_revision_id` | `current_revision.id` |
| `expected_revision_content_hash` | `current_revision.content_hash` |
| `expected_review_projection_hash` | `review_projection_hash` |

The projection hash binds the summary to its evidence choices and notes.
A stale confirmation returns 409. Fetch the day again and let the owner
inspect the saved summary before another confirmation. Resolve new activity
by updating or skipping it. The review endpoint does not require Markdown
sync, initiate Apply or authorize a file write.

Daily exposes `current_revision_reviewed`, the latest `reviewed_revision`
and its frozen `reviewed_preview_markdown`. Use the current review flag for
the displayed revision and Apply history for file state. The day overview
can show `reviewed` when no action remains. A newer draft does not inherit
approval. Copy and download use `preview_markdown` without the file's
ownership comments. Successful Apply records review during finalization.

Apply clients should echo `review_projection_hash` from the Apply preview
as `expected_review_projection_hash` alongside the revision and file guards.
This detects changes to evidence choices even on the same saved revision.
Existing clients may omit this field. Replaying a historical Apply does
not retroactively review a summary.

When `apply_status.can_preview_again` is true, recovery has verified a
changed destination. Show a fresh preview and require explicit confirmation.
Only a projection-bound confirmation for that exact file and day can
supersede the interrupted operation. A further edit requires verification
again. An unreadable or uncertain destination stays blocked. Superseded
journals remain in history and cannot be retried.

## Review evidence

### `PUT /api/v2/daily/{YYYY-MM-DD}/evidence/{event_id}`

Requires `review:write` and CSRF. Body names the exact `expected_revision_id`, a disposition (`include`, `omit`, `duplicate_of`, or `superseded_by`), an optional related event ID, and an optional bounded reason. Duplicate/superseded decisions require a different event from the same snapshot; include/omit decisions cannot name one. A stale revision ID returns `409 Conflict`.

### `DELETE /api/v2/daily/{YYYY-MM-DD}/evidence/{event_id}`

Requires `review:write` and CSRF. Body contains the exact `expected_revision_id`. It reopens the evidence by clearing its disposition and related decision fields. Both review routes return the complete ordered snapshot decision list. They do not rewrite the immutable candidate revision or Markdown.

### `POST|DELETE /api/v2/daily/{YYYY-MM-DD}/late-evidence/{event_id}`

Requires `review:write` and CSRF. POST explicitly leaves one live event that arrived after the named current revision for later; DELETE reopens that exact deferral. Snapshot evidence cannot be deferred through this route. A deferral never deletes or marks the event reviewed, never changes candidate content, and applies only while its bound revision remains current. Replacing the revision closes its deferrals and carries active ones onto the new revision unless its snapshot includes the event.

### `POST|DELETE /api/v2/daily/{YYYY-MM-DD}/late-evidence`

Requires `review:write` and CSRF. Body: `{expected_revision_id, event_ids}`. POST skips every listed event in one transaction or none (owner notes, snapshot evidence, events of another day or a stale revision are refused with `409`). DELETE undoes those exact skips, also all or none. A new revision carries active skips forward for events its snapshot does not include. `GET /api/v2/daily/{date}` returns `new_event_ids`, the agent events after the current snapshot that are not skipped; the overview's `new_evidence_count` uses the same rules (owner notes excluded, same 500-event window).

### `POST /api/v2/daily/{YYYY-MM-DD}/dismiss`

Requires `review:write` and CSRF. Body contains the exact `expected_revision_id`. It records a dismissal bound to that immutable revision and content hash, removes the day from review reminders, and writes or deletes no Markdown or evidence. Applied revisions cannot be dismissed. New evidence remains independently visible as Update available.

### `DELETE /api/v2/daily/{YYYY-MM-DD}/dismiss`

Requires `review:write` and CSRF. Body contains the exact current dismissed revision ID. It reopens only that dismissal and reports whether any snapshot evidence has expired. Reopening does not reconstruct expired raw evidence.

## Edit the structured candidate

### `PUT /api/v2/daily/{YYYY-MM-DD}/candidate`

Requires `review:write` and CSRF. Body contains the exact `expected_revision_id` and a complete `DailyRevisionContent` object. The storage boundary validates schema version, manual-entry ownership, unique workstreams, canonical-link shape, complete snapshot coverage, and evidence on every factual item. A successful edit creates a new immutable `structured_edit` revision; compare-and-swap prevents a stale editor from replacing a newer candidate. Arbitrary Markdown is not accepted by this route.

Structured candidates may add optional `recap` with shape
`{summary:{text,evidence_event_ids},topics:[{title,done?:{text,evidence_event_ids},pending?:{text,evidence_event_ids}}]}`.
This is editorial prose, authored by Semantic generation or explicit editing,
rather than an exact source quote.
The existing workstreams/history must remain unchanged while it is present.
Summary/topic/status bounds, snapshot citations and exclusion behavior follow the
[Daily domain contract](daily-domain.md). Removing the property removes the recap;
legacy requests without it retain their existing serialization. It does not
authorize Markdown Apply, model generation or Knowledge promotion.

Schema-version-1 workstreams may include `reported_history` entries containing
`original_field` and a source-owned `fact`. Legacy absence means empty. Clients must
retain the current history unchanged when saving titles or highlights; removing,
editing or injecting it returns a validation error. Highlights remain editable with
the existing provenance-map rules. Complete evidence coverage includes history,
while read-only source reports remain visibly separate from current actions. The
readable view applies evidence exclusions to both; Copy/preview/Apply export the
concise highlights without dumping source history into Markdown.

The Daily read model renders the final preview deterministically. Owner-authored manual prose remains verbatim and separate. Model-authored titles, facts, and questions are escaped as plain Markdown text; only validated server-owned canonical links are active. Facts supported solely by omitted, duplicate, or superseded evidence are absent from the preview.

## Generation configuration and provenance

All routes below use the current workspace, authenticated dashboard session, allowed host/origin and existing scopes. Mutations require `settings:write` plus CSRF. Discovery also requires `settings:write` and CSRF because it sends configured credentials to the selected endpoint. The browser uses POST so same-origin requests include the required Origin header; the legacy GET route remains for clients explicitly supplying Origin and CSRF.

| Route | Contract |
| --- | --- |
| `GET /api/v2/settings/generation` | `logs:read`; connections, tested models/profiles, saved default, and credential-storage availability; credentials excluded |
| `POST /api/v2/settings/generation/connections` | `{name,base_url,api_key?}`; returns `{id,saved}` |
| `PUT /api/v2/settings/generation/connections/{id}` | Same fields; omitted key preserves it, empty string clears it; environment endpoint/key read-only |
| `DELETE /api/v2/settings/generation/connections/{id}` | Rejects removal of default connection; keeps historical provenance |
| `PUT /api/v2/settings/generation/connections/{id}/consent` | `{consent:boolean}`; endpoint-bound permission for external activity, including scheduling when default |
| `POST /api/v2/settings/generation/connections/{id}/models` | Bounded discovery returning `{models:[model_id]}`; manual ID entry remains available |
| `POST /api/v2/settings/generation/connections/{id}/models/test` | `{model}`; synthetic production-contract validation, then persists tested profile |
| `PUT /api/v2/settings/generation/default` | `{connection_id,model}`; requires tested model and valid consent/credentials |

Semantic generation and semantic context-comparison start requests accept optional `connection_id` and `model` together; omitting both uses the saved default or initial environment connection. Invalid selections do not silently fall back. An accepted attempt freezes its configuration and exposes nonsecret `model_selection`. Daily reads expose `generation_provenance` for the displayed revision; missing legacy provenance is null. Reuse compares the captured model configuration as well as evidence/context. Manual-only records need no model request. Reference adjustments use the same selection contract.

Comparison retries return the existing immutable experiment; an explicitly conflicting model selection returns conflict. Both arms share the captured configuration and promoted revisions inherit that comparison's provenance. Excerpt-bearing comparisons remain local-only. Apply preview retains raw `previous_block`/`next_block` and hashes; readable marker hiding is presentation-only.

### Generation timing history

`GET /api/v2/settings/generation/history` requires existing `logs:read` authorization and returns at most 100 attempts scoped to the active workspace. Each row contains attempt ID/day/operation/state, timestamps, nullable terminal elapsed milliseconds, timeout, reference mode, workstream progress, failure code, inference-progress availability, and allowlisted nonsecret model provenance. Running/invalid timestamps have unknown duration; backward wall-clock intervals have unknown duration. No prompts, content, credentials, or raw errors are returned. Existing attempt records supply durable history without a schema migration.

## Accepted-work KB endpoints

The authenticated `/api/v2/knowledge/submissions`, `/candidates` and `/promotions` routes provide original-source capture, exact-hash owner review and a separate canonical-note preview/confirmation. [Knowledge capture API](knowledge-capture.md#api) is the authoritative request, scope and recovery contract. Existing Daily endpoints do not grant KB approval.
