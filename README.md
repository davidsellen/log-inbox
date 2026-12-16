# Log Inbox

Local-first software for turning selected engineering activity into reviewed daily records with optional Markdown sync.

## Goal

Log Inbox is a single-owner, self-hosted pipeline:

- Hosts and scripts send selected activity to the HTTP ingest API; configured coding agents can use the ingestion-only MCP tool.
- Log Inbox keeps the redacted evidence in SQLite and prepares one structured candidate per day.
- You add manual work and review or edit the draft. With Markdown sync enabled, inspect the exact change before you confirm Apply.

Daily review is the product. Knowledge context is optional. Log Inbox is not a vault manager, a Notion clone, or an automatic recorder of everything you do.

## Current status

The authenticated Daily workflow, stable workspace profile, immutable revisions, recent-day catch-up, scheduled candidate preparation, retention, optional bounded Knowledge context, exact managed-block preview, journaled Apply/recovery, and reviewed legacy-data cutover are implemented. The [roadmap](docs/roadmap.md) separates delivered behavior from the remaining pilot evidence and explicitly gated integration work.

Accepted plans and implementation results can also be submitted directly for owner-reviewed Product KB capture, independently of Daily generation. In **Space → Reference notes (older)**, capture a submission, accept its exact revision, then preview and confirm a separate canonical-note update. See [accepted-work KB capture](docs/specs/knowledge-capture.md).

Ordinary completion reports also appear under **Activity suggestions** without
a special producer payload. Confirm their product and modules when capturing them,
then use the same review and canonical-update flow. Suggestions are reported
activity, not independently verified knowledge. Canonical updates require an
existing eligible Reference note; this flow does not create new pages.

The **Overview** in Settings (formerly the Dashboard) shows preparation status, recent days to review, and bounded model timing/outcome samples. Open it from Settings or `/settings?section=overview`; Daily remains the main review workflow. [Dashboard behavior](docs/specs/dashboard.md#compact-dashboard) explains inactive schedule records and comparison limits.

Compose mounts a workspace on the server. You can start with the default folder and keep Daily and Space in SQLite. A personal Markdown folder is optional. Only **Confirm Apply** writes a Daily record to Markdown, and it changes only the managed block.

## Run with Docker Compose

1. Copy the environment template and generate a private owner secret of at least 20 bytes:

   ```bash
   cp .env.example .env
   openssl rand -base64 32
   ```

2. Set `LOG_INBOX_OWNER_SECRET` to that value. On a new installation, set `LOG_INBOX_API_KEYS` to a separate private ingest key. Keep `LOG_INBOX_WORKSPACE_HOST_DIR=./data/vault` for local setup, or choose an existing workspace on the server. Preserve the current keys and mount on upgrades.

3. Start the stack:

   ```bash
   docker compose up --build
   ```

4. Open `http://127.0.0.1:8788/`, sign in and confirm your timezone in **Settings → Agents**. Confirming local setup saves a profile without creating a Markdown file. You can skip the guide and resume it from Agents. Daily needs a confirmed profile even if you skip the guide. Existing installations with a matching profile open as usual.

5. Connect an agent and check for its first report, or explore the example without saving it. Choose **Activity list** for a draft without a model. To write Daily records to Markdown later, review the destination under **Settings → Markdown sync**. The service needs write access to that folder. If a mount changed, review its binding before continuing.

The stack includes a private Ollama service and pulls `granite3.3:2b` by default. Its API is not published to the host. A first start can take several minutes while the model downloads.

## Send activity

The dashboard's Settings → Agents → **Connect an agent** has copy-ready setup for Claude Code, Codex and scripts, with your address filled in and a connection check. The commands below are the same.

Codex can use the authenticated MCP endpoint without a shell command:

```bash
codex mcp add log-inbox \
  --url http://127.0.0.1:8787/mcp \
  --bearer-token-env-var LOG_INBOX_API_KEY
```

Restart existing Codex sessions after registration so they discover `log_activity`. Keep `LOG_INBOX_API_KEY` in the Codex process environment; the registration stores only its variable name.

Other producers can send one bounded event to the HTTP collector:

```bash
curl -sS http://127.0.0.1:8787/v1/logs \
  -H "Authorization: Bearer $LOG_INBOX_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "source": "codex/workstation",
    "level": "info",
    "message": "Completed the reviewed Daily Apply workflow.",
    "metadata": {
      "task_id": "daily-apply",
      "session_id": "agent-session",
      "sequence": 2,
      "event_type": "complete",
      "status": "completed",
      "repo": "log-inbox",
      "branch": "main",
      "modules": ["daily", "writer"],
      "tests": ["cargo test --workspace"]
    }
  }'
```

Messages up to 1 MiB and metadata up to 512 KiB are accepted after secret redaction; larger payloads are rejected rather than silently truncated. Send conclusions and validation, not source code, full diffs, secrets, or noisy command output. A copy-ready agent policy and fuller examples are in [Agent activity reporting](docs/agent-integration.md).

## Daily workflow

1. Choose the calendar date you want to review. The server resolves its exact interval using the saved timezone; changing the selector loads only that day.
2. Add work that did not come from an agent under **My notes**. Those words remain separate and are never rewritten by the model.
3. **Human summary (Semantic)** prepares a plain-language paragraph and up to three **Done/Pending** topics using a tested model. It retains cited source reports underneath for review. Daily selects it when a saved default model is available with any required consent. **Source reports (no model)** selects original reports without writing a recap and remains available without a model. Scheduled preparation remains source-based.
4. Review the short recap against its supporting reports, correct it under **Edit draft**, and include or omit evidence as needed. Copy, Download and Apply use the recap; original reports stay collapsed in Daily. You can also add a recap manually to source-based drafts. Each save creates an immutable revision in SQLite and still does not touch Markdown. A model-authored recap is an interpretation requiring review, not independent verification.
5. Save any edits, then use **Copy summary** or **Download Markdown** to take the summary with you. **Preview Markdown** shows the exported text. Neither export marks the day reviewed.
6. Choose **Mark as reviewed** to finish the day in Log Inbox without writing a note. Time report prefers the reviewed version, even if a newer draft is in progress. Your manual time entries, edited hours and description overrides stay intact.
7. With Markdown sync enabled, choose **Review & save** to inspect the destination and the before/after preview. **Confirm Apply** writes just the managed block and marks that same revision reviewed on success. You can Apply a previously reviewed summary. Connecting a folder never writes earlier days automatically.

If an older date was missed, select it with the date controls or find its retained work through Search history and run the same flow. Optional scheduling prepares previous-day and catch-up candidates for review; it never auto-Applies Markdown. An explicitly saved retention policy is owned by the Daily service and never by the collector.

Use the [personal pilot guide](docs/pilot.md) when evaluating the workflow over real engineering days or comparing drafts with and without Knowledge context.

## Upgrading older installations

For an installation that used pending proposal or context files, map those sources only for the migration run:

```bash
docker compose -f docker-compose.yml -f docker-compose.migrate.yml up --build
```

The override accepts the three host paths documented in `.env.migration.example`; the ordinary deployment has only the app-data volume and one Markdown workspace mount. After saving workspace settings, Settings shows **Bring forward older Log Inbox data** when legacy state exists. Review the report before completing it. Cutover:

- creates and verifies a timestamped SQLite backup outside the Markdown workspace;
- imports valid link mappings, ignored identities, and old manual logs into workspace-scoped records;
- preserves legacy settings and every recognized proposal as exact bytes in app storage for recovery; malformed proposals remain until manually resolved, while validated imported copies follow the saved audit-retention window;
- removes obsolete preferences only in the same database transaction as their preservation;
- deletes only valid pending proposal files whose bytes still match the reviewed SHA-256 hash;
- never rewrites historical Markdown notes, guesses unresolved mappings, or deletes changed/unrecognized files.

The operation is journaled and idempotent. If interrupted, opening Settings exposes the same operation for safe completion. Its verified SQLite backup follows the separately disclosed recovery-retention window.
After it completes, restart with ordinary `docker compose up --build`; the migration mounts are no longer needed.

## Generation models

Source-based preparation is the default and uses no model. Select **Semantic** beside the preparation controls to request model grouping and selection. Use **Settings → Daily draft** to save tested local or cloud models and choose a default for that option. Daily can select another model for one attempt. Existing environment configuration remains available; external generation requires explicit activity-data consent, and reference-note excerpts stay local. See [Choosing generation models](docs/generation-models.md) for connection setup, optional encrypted API-key storage, and recovery.

## Configuration

The essential settings are:

- `LOG_INBOX_API_KEYS`: comma-separated ingest credentials.
- `LOG_INBOX_OWNER_SECRET`: private dashboard credential, at least 20 bytes.
- `LOG_INBOX_WORKSPACE_HOST_DIR`: workspace directory on the host, default `./data/vault`.
- `LOG_INBOX_WORKSPACE_DIR`: container mount path, normally `/workspace`.
- `LOG_INBOX_ALLOWED_HOSTS` and `LOG_INBOX_ALLOWED_ORIGINS`: exact dashboard request boundaries.
- Optional `LOG_INBOX_LLM_MASTER_KEY_FILE`: separately mounted encryption key for UI-managed provider credentials; no-key connections and environment API keys do not need it.
- `LOG_INBOX_LLM_BASE_URL`, `LOG_INBOX_LLM_MODEL`, `LOG_INBOX_LLM_CONTEXT_LENGTH` (default `32768`), `LOG_INBOX_LLM_REQUEST_TIMEOUT_SECONDS` (default `1200`), and optional `LOG_INBOX_LLM_API_KEY`: model connection used for optional Semantic preparation. Its context and timeout must accommodate the bounded evidence prompt and CPU inference time.

The collector and dashboard bind to loopback by default. Put them behind an authenticated secure route before allowing nonlocal access.

## Specs

- [Navigation standard](docs/navigation.md): header, rail, keys, URLs and notices
- [Glossary](docs/glossary.md)
- [Roadmap and delivery milestones](docs/roadmap.md)
- [Product brief](docs/specs/product-brief.md)
- [Architecture](docs/specs/architecture.md)
- [Ingest API](docs/specs/ingest-api.md)
- [MCP interface](docs/specs/mcp-tools.md)
- [Refocused API](docs/specs/refocus-api.md)
- [Daily domain](docs/specs/daily-domain.md)
- [Storage model](docs/specs/storage.md)
- [Docker deployment](docs/specs/docker.md)
- [Security and threat model](docs/specs/threat-model.md)
- [Vault writing policy](docs/specs/vault-policy.md)
- [Agent activity reporting](docs/agent-integration.md)

## License

Log Inbox is open-source software licensed under the [MIT License](LICENSE).

Plain-language definitions of the words used in the app are in [docs/glossary.md](docs/glossary.md); keep them in step with the UI.
