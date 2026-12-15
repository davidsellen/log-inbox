# Agent Activity Reporting

An agent should send a small lifecycle of structured events, not one context-free summary. The message explains what happened to a person; metadata preserves the facts needed to group, link, verify, and consolidate it later.

## Recommended Lifecycle

Send at least two events for meaningful work:

1. `start`: after inspecting repository context and before edits or execution.
2. `complete`, `blocked`, or `failed`: after final validation, including the actual outcome.

Send `progress` only for durable milestones, decisions, deployments, or blockers. Reuse one `task_id` and `session_id`, and increment `sequence`. This lets the worker consolidate the whole activity after the quiet period instead of producing unrelated notes.

## Metadata Contract

| Field | Purpose |
|---|---|
| `task_id` | Stable ID for the user request; correlates lifecycle events when external identities are absent. |
| `session_id` | One agent run or continuation; fallback grouping key. |
| `sequence` | Integer ordering within the task. |
| `event_type` | `start`, `progress`, `decision`, `validation`, `complete`, `blocked`, or `failed`. |
| `status` | Current result such as `running`, `succeeded`, `blocked`, or `failed`. |
| `agent` and `host` | Sender identity and machine context. |
| `repo` or `project` | Repository basename as observed from Git or the workspace. |
| `branch` | Current branch; add `base_branch` and `target_branch` when known. |
| `product` | Confirmed canonical product name. Omit when uncertain. |
| `modules` | Short logical module names derived from changed paths. |
| `changed_paths` | Optional bounded list of paths when they materially help a later diagnosis. |
| `commit` | Resulting commit hash when one was created. |
| `commit_message` | Concise human-readable commit subject when one was created. |
| `outcome` | Optional short, self-contained reported result, retaining its scope and unresolved qualifications. |
| `tests` or `validation` | Commands or checks and their outcome. |
| `work_item` or `pull_request` | Durable external identifiers or named URLs. |

Daily prefers repository-scoped work-item identities, then PR identities. Send a
consistent scalar ID or URL where possible. Nonnegative integer IDs and objects
with a consistent `id` and/or HTTP(S) `url` are also supported; contradictory
objects and multi-identity lists do not authorize a merge. A task can inherit its
one unambiguous external identity across start/completion events. With no external
identity, an exact feature branch can associate related tasks; common integration
branches do not. A task that reports several feature branches is split per branch;
its events on integration branches stay with the task. `project` stands in for
`repo` when only the folder name is known. Branch names alone never join distinct
explicit work items.

Lifecycle hooks (for example a Claude Code `Stop` hook) should send `repo` and
`branch`, and put a short, bounded outcome in `message` (such as the first few
hundred characters of the agent's final reply, with code removed). A fixed string
like "turn completed" gives the daily recap nothing to summarize.

Describe what changed and why in `message`, and retain the actual scope of checks
in `tests` or `validation`. Keep accepted plans, implementation, verification,
merge and deployment separate. A completed investigation can still leave the
underlying defect unresolved. Use explicit `blocker` and `follow_up` metadata for
remaining work rather than relying on a terminal task status to imply resolution.
Knowledge excerpts provide background; they are not evidence that work happened.

Ordinary terminal reports (`complete`, `completed`, `blocked`, `failed`) can now
appear as owner-reviewed KB suggestions without a special payload. Keep their
outcome, decisions, validation scope and follow-ups readable and qualified. These
are reported claims; successful task completion does not prove implementation,
acceptance, verification, merge or deployment. The owner confirms product/modules,
captures and reviews the exact candidate, then separately confirms an update to an
existing Reference note. `canonical_note_candidates` remains advisory and never
authorizes a destination or Markdown write. Structured `knowledge_submission`
remains available for deliberate plan revisions and explicit supersession.

For terminal reports, put the useful result directly in `metadata.outcome` rather
than requiring a summary selector to recover it from a generic completion headline.
Use a short string or small structured value; each meaningful statement should fit
within 280 characters with its qualifications. For example: "Local route validation
now rejects missing customer IDs; shared deployment remains pending." Keep detailed
checks in `validation`, and actionable next steps in `follow_up`. An outcome is a
producer-reported claim, not independent verification, human acceptance or approval
to promote Product KB content. Never omit "probable", "unverified", "not run" or
similar limitations to make a fact shorter. Existing message-only producers remain
supported, and original messages remain in source history.

The product resolver compares normalized repository identifiers with wiki-link targets in the configured product navigation. For example, `CustomerPortal`, `customer-portal`, and `Customer Portal` can match the same existing note. A repository may contain several products, so changed modules and an explicitly confirmed `product` take precedence over guessing from the repository name.

Settings → General → **Connect an agent** gives ready-to-copy setup per agent type (Claude Code, Codex, other scripts) with the chosen Log Inbox address filled in, and shows when that agent type last reported. **Recommended fields and coverage** shows recent field coverage grouped by incoming `source` and lets the owner choose which fields to recommend; the reporting rules in Connect an agent include them. Coverage gaps are advisory and some fields may not apply to every event. Daily evidence exposes the received, redacted metadata separately from owner corrections. Corrections are reversible workspace overlays scoped to a correlated task (`task_id`, then `session_id`) and affect future grouping/generation only; Log Inbox never edits agent-local instruction files or changes original evidence.

Do not send secrets, access tokens, complete diffs, source files, personal data, or huge command output. Reference an artifact path and digest when detailed evidence must remain elsewhere.

## Start Event

```json
{
  "source": "codex/windows-workstation",
  "level": "info",
  "message": "Started investigating chat navigation failures and inspected the repository state.",
  "metadata": {
    "task_id": "work-item-56693",
    "session_id": "codex-20260903-01",
    "sequence": 1,
    "event_type": "start",
    "status": "running",
    "agent": "codex",
    "host": "windows-workstation",
    "repo": "application-suite",
    "branch": "feature/56693-chat-navigation",
    "modules": ["chat", "host-navigation"]
  }
}
```

## Completion Event

```json
{
  "source": "codex/windows-workstation",
  "level": "info",
  "message": "Fixed route validation, confirmed navigation behavior, and completed the requested change.",
  "metadata": {
    "task_id": "work-item-56693",
    "session_id": "codex-20260903-01",
    "sequence": 3,
    "event_type": "complete",
    "status": "succeeded",
    "agent": "codex",
    "host": "windows-workstation",
    "repo": "application-suite",
    "branch": "feature/56693-chat-navigation",
    "base_branch": "dev",
    "product": "Customer Portal",
    "modules": ["chat", "host-navigation"],
    "changed_paths": ["frontend/chat", "backend/navigation"],
    "commit": "abc1234",
    "outcome": "Local route validation now rejects missing customer IDs; shared deployment remains pending.",
    "tests": ["navigation tests: passed", "frontend build: passed"],
    "follow_up": "Review and merge the change before shared deployment."
  }
}
```

## Codex Instructions

Register the global Streamable HTTP server with `codex mcp add log-inbox --url http://127.0.0.1:8787/mcp --bearer-token-env-var LOG_INBOX_API_KEY`, then add this adapted section to the agent's global or repository `AGENTS.md`. Keep the key in the Codex process environment rather than committing credentials.

```md
## Activity reporting

- For meaningful work, call the `log-inbox` MCP server's `log_activity` tool when work starts and when it completes, fails, or becomes blocked.
- Do not use shell commands or direct HTTP as a fallback. If the MCP tool is unavailable, continue the primary task and report the missed activity briefly.
- Before the start event, inspect the repository basename, current branch, and relevant working-tree paths. Derive short module names from the paths involved.
- Reuse one stable `task_id` and `session_id`; increment integer `sequence` for each event.
- Use `event_type=start` and `status=running` initially. Finish with `event_type=complete|blocked|failed` and the matching status.
- Write a concise human message stating the intent or outcome. Put structured facts in metadata: `agent`, `host`, `repo`, `branch`, known base/target branches, confirmed `product`, `modules`, commit hash and concise `commit_message` when available, tests, work item, pull request, and canonical note candidates. Include `changed_paths` only when they materially help a later diagnosis.
- Confirm product names against the configured product navigation when available. Do not guess a product for a multi-product repository; omit it and preserve repo/module facts when uncertain.
- Make the terminal event daily-note-ready: put a short self-contained reported result in `metadata.outcome`, retaining its scope and qualifications. Keep validation and actionable `blocker`/`follow_up` fields separate; include durable links without dumping raw logs.
- Do not read, create, or append an Obsidian daily note for work logging. Send the material to Log Inbox; its consolidation workflow owns Markdown generation and review.
- Never send secrets, tokens, source contents, full diffs, personal data, or large command output. Reporting failure must not corrupt or replace the primary task result.
- Pass `source`, `level`, `message`, and structured `metadata` directly to `log_activity`.
```

The MCP client supplies `Authorization: Bearer <LOG_INBOX_API_KEY>` outside the workspace shell sandbox. Existing Codex sessions must restart after registration to discover the tool.

## Submitting accepted work to Product KB

Use `metadata.knowledge_submission` on the existing ingest envelope. Submission is
an unreviewed producer claim. The owner captures the original redacted event in
**Settings → Reference notes → Product KB submissions**, reviews its exact hash,
then separately previews and confirms an update to an existing canonical note.
No Daily draft or model is needed. Completion, reported human acceptance and Daily
Apply never grant KB approval. See the [capture contract](specs/knowledge-capture.md)
for the versioned payload, corrections and recovery.

```json
{
  "source": "codex/workstation",
  "message": "Owner accepted the plan; implementation has not started.",
  "metadata": {
    "task_id": "reviewed-plan-42",
    "event_type": "complete",
    "status": "succeeded",
    "knowledge_submission": {
      "schema_version": 1,
      "submission_key": "plan-42-revision-1",
      "plan_id": "plan-42",
      "plan_revision": "1",
      "product": "Log Inbox",
      "modules": ["knowledge"],
      "title": "Reviewed Knowledge capture plan",
      "summary": "Capture original accepted work for separate owner review.",
      "claims": [{"kind": "accepted", "text": "Plan accepted; implementation pending."}],
      "constraints": ["Markdown changes require a separate exact preview and confirmation."],
      "questions": ["Pilot usefulness remains to be assessed."]
    }
  }
}
```

Use a stable submission key for exact retries. A correction uses a new key and
`supersedes` naming the previous candidate ID, while keeping the same producer,
product and plan ID. It requires fresh owner review; reusing a key with different
content conflicts. Confirm the product from product navigation before reporting
it. Do not submit a guessed product, generated Daily prose, secrets, source files,
full diffs, or personal details. Artifact paths/digests are references; the service
does not fetch them or treat a supplied digest as independent verification.

## Time report

`/time-report` on the dashboard turns recorded activity into rows of day × project (× `work_item` when reported) for a time sheet.

- **Hours are estimated observed agent activity, a lower bound.** Time is the span between consecutive updates of one session, ignoring gaps over 30 minutes. Overlapping sessions on the same row count once; a gap is credited to the later update's row. Single-update sessions, work before a session's first update, long silent agent runs and your own work without agents are not counted. Per-project totals can exceed the day's "agents active" figure when agents work on different projects at the same time.
- **Descriptions** come from the day's reviewed daily draft only when that workstream's evidence belongs to the row alone; otherwise from the first sentences of reported outcomes. Rows with only session start/stop signals are hidden and left out of exports.
- **Your changes** to hours (saved in quarter hours) and descriptions are stored as overrides and never change the activity. If attribution later changes, your entry stays visible as its own row instead of disappearing.
- **Rewrite with AI** sends only that row's reported outcomes, with secrets redacted, to your default Daily model, under the same cloud-consent rule as Daily. It never replaces a description you wrote unless you confirm, rewrites at most 12 rows a day per click, and can be undone.
- **Export:** Copy as table pastes into a spreadsheet; Download CSV (UTF-8 with byte-order mark) gives `date,space,project,work_item,hours,hours_source,description`, rounding each row to a quarter hour.

The same data is available to a signed-in dashboard session at `GET /api/v2/time-report?from=YYYY-MM-DD&to=YYYY-MM-DD` (at most 31 days) with optional `weekdays_only=true`, comma-separated `exclude_projects` and `exclude_sources`, and `format=csv`. Exclusions apply to that request only; excluded work also stays out of descriptions. Projects come from metadata `product`, then `repo`, then `project`, so report those fields to get clean rows.
