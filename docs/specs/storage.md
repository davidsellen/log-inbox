# Storage Model

## Default

SQLite is the authoritative store.

SQLite gives enough structure for filtering, review state, retention cleanup, and source counts without operating a separate database service.

Schema changes are recorded in `schema_migrations` and applied transactionally in version order. Reopening a database is idempotent. Cross-cutover operations use a separate `migration_journal`; adding the table does not by itself authorize or perform a product migration.

Before a cutover, the service creates a new destination with SQLite's online backup API so the source WAL is included consistently. A backup is accepted only after `PRAGMA integrity_check`, schema-version verification, and event-count comparison. Existing backup files are never overwritten.

## Tables

### workspace_profiles

Migration 39 adds `markdown_sync_enabled` to the stable profile. Existing rows default to enabled, preserving their previously configured destinations. First-run local setup saves the profile and disabled flag in one transaction. This flag controls Daily Markdown writes, independently of profile readiness. It leaves frozen day destinations, revisions and Apply journals unchanged.

### Daily summary reviews

Migration 40 adds `daily_revision_reviews` for the reviewed revision,
content hash, evidence and note choices, rendered summary, report content
and review time. Retention protects reviewed revisions independently of Apply.
Time report uses the latest approved content for eligible descriptions,
keeping the normal attribution and override rules.

`daily_apply_review_material` freezes the approved summary with the Apply
intent. Successful journal finalization records review in the same transaction.
A pending or failed operation does not confer review. Operations created
before migration 40 have no review material. Their recovery or idempotent
replay preserves the original operation without granting a new review. The
owner can still mark the saved summary reviewed explicitly.

### log_events

| Column | Purpose |
|---|---|
| `id` | Stable event ID |
| `received_at` | Collector receive time |
| `timestamp` | Producer event time |
| `source` | Stable producer/source name |
| `level` | Trace, debug, info, warn, error, fatal, or unknown |
| `message` | Main log text |
| `metadata_json` | Structured producer metadata |
| `fingerprint` | Optional duplicate/correlation key |
| `truncated` | Whether content from a legacy event was truncated |

### review_state

| Column | Purpose |
|---|---|
| `event_id` | Reviewed event |
| `reviewed_at` | Time reviewed |
| `reviewed_by` | Tool or user identifier |
| `note` | Short note or vault reference |

## Retention

Retention is a workspace policy stored with Daily automation settings. Defaults are displayed but cleanup does not begin until the owner explicitly saves the policy. The Daily service runs bounded maintenance at startup and at most hourly; the collector only ingests and never deletes on startup.

Raw events expire from `received_at`, while snapshot IDs, digests, ordering, and review decisions referenced by a retained revision survive with their live reference cleared. Imported manual entries also retain provenance after their original raw event expires. Expired sessions, terminal schedule runs, reopened dismissal records, superseded unreferenced proposal revisions, their orphan snapshots, and validated imported artifact copies use the separately configured audit window. Finalized Apply operations keep their target, hashes, and operation identity, but their rollback bytes/path and temporary filename are scrubbed after the recovery window. The same recovery window removes only exact completed-cutover backups named in the migration journal. Active dismissals, current revisions, manual entries, unparseable migration artifacts, and unfinished Apply recovery material are preserved.

## Legacy Proposal State

`proposal_state` and `daily_consolidation_jobs` remain readable only as migration-era schema. The refocused runtime does not stage per-task proposals or run legacy consolidation jobs; Daily evidence snapshots, revisions, and schedule runs own the active workflow.

Accepted redacted content is stored completely. Ingestion rejects values above the API limits rather than accepting partial evidence. LLM prompt projections have smaller independent limits and never overwrite stored content.

Schema-version-1 workstreams may retain optional `reported_history` inside the
existing immutable revision JSON; no database migration is required. Each entry
has `original_field` and a `fact` with one evidence ID and one matching source
clause. Coverage is validated over the union of concise highlights and history,
with the same snapshot membership and clause-map checks. History is read-only in
structured edits, survives raw-source expiry with its revision, and is suppressed
from the displayed history when its source is omitted, duplicate or superseded.
The stored audit remains immutable. Missing history in legacy JSON means empty.
New history is bounded separately; existing owner activity records retain their
prior contract. The evaluation harness uses the same pure evidence and frozen-link
validator as revision persistence before calling a candidate persistable.

## Knowledge Collections and Mappings

`knowledge_collections` stores workspace-scoped, reviewed include roots and exclusions with a semantic revision digest. Definitions never contain Markdown content and never create, move, or delete workspace files.

`context_mappings` stores workspace-scoped user-owned selectors and normalized canonical Markdown paths. All selectors in one mapping must match one evidence event. Exact mappings are preferred; legacy `contains` selectors remain explicit and deterministic. A missing, protected, ambiguous, or otherwise invalid reviewed target authorizes no fallback link. Mapping a repository or product can authorize a link, but only reviewed work-item or pull-request identities can merge otherwise distinct workstreams.

`ignored_context_identities` stores owner-reviewed names that the curated Knowledge queue should stop suggesting. Ignoring a name does not suppress its evidence or model input.

`context_snapshots` stores an immutable, size-bounded resolution record for one workspace day. It contains semantic collection/mapping revisions, a compact catalog-resolution digest, only the canonical notes actually resolved, resolution reasons, group aliases, and exact per-workstream link/evidence authorization. A bounded-context snapshot also retains only the exact opening excerpts sent to a verified local model; it never retains the full note catalog or full note bodies. `proposal_context_snapshots` immutably binds one proposal revision to one context snapshot; stale unreferenced snapshots expire with audit retention.

`context_comparisons` stores an opt-in blind pair generated from one exact evidence snapshot and model/contract fingerprint: one arm uses the frozen Knowledge context and one omits it. Arm identity is hidden while open. A single categorical decision records usefulness, expected editing burden, the selected arm, and an optional short note; selection atomically promotes that validated arm as a new immutable proposal revision. Comparisons never write Markdown.

Legacy `vault_link_rules`, semantic destination preferences, and catalog records are migration inputs only and have no runtime API or writer authority.

## Generation configuration (migration 27)

`generation_settings` stores a workspace-scoped JSON document for named compatible connections, encrypted optional credentials, tested per-model request profiles, endpoint-bound consent, environment-model tests and the saved default. Environment secrets remain outside SQLite. `generation_provenance` stores insert-once nonsecret model configuration by attempt, revision or comparison ID. Deletion triggers follow existing retention of those records.

Generated revision publication and its provenance are one SQLite transaction. Structured edits and manual-note amendments inherit generating-model provenance; comparison creation freezes its own model and promotion copies that model atomically. Legacy records remain readable without provenance. Additive migration preserves old workspace data; back up before upgrading and restore a matched old database/app for rollback. Master keys must be backed up separately from app storage; see [generation operations](../generation-models.md).

Generation timing history reads the existing durable `generation_attempts` and attempt-provenance records. It derives terminal elapsed milliseconds from stored start/finish timestamps and retains earlier runs when raw activity expires. The workspace-scoped history API returns a bounded recent window with allowlisted nonsecret provenance; it does not persist prompts or model responses or require an additional migration.

## Knowledge capture and canonical-write journal (migrations 28–29)

`knowledge_candidates` stores immutable workspace/producer/submission-key payloads, original event ID/digest and explicit predecessor identity. `knowledge_dispositions` stores one immutable exact-hash owner accept/reject decision per candidate. Raw expiry does not erase this audit, but blocks fresh authority. `knowledge_promotion_operations` freezes exact approval/target/configuration hashes and original/updated bytes separately from the Daily journal; no Daily status or log review mutation occurs on KB finalization. Unfinished recovery remains durable; candidates, dispositions and KB journals have no automatic pruning in this version. List operations omit recovery BLOBs. See the [capture and upgrade contract](knowledge-capture.md).
