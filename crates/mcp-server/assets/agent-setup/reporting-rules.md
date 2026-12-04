## Log Inbox activity reporting

- For meaningful work, call the `log-inbox` MCP server's `log_activity` tool once when work starts and once when it completes, fails or becomes blocked.
- If the tool is unavailable, continue the task and mention the missed report briefly. Do not fall back to shell commands, `curl` or direct HTTP.
- Log durable milestones only: plan chosen, validation result, blocker, commit, push, deployment or a handoff-worthy summary. Never log every command or file read.
- Reuse one stable `task_id` and `session_id` per task, and increment `sequence` with each event. Identify the machine with `LOG_INBOX_HOST_ID` or its hostname.
- Start with `event_type=start`, `status=running`. Finish with `event_type=complete` and `status=succeeded`, or the matching `blocked`/`failed` values.
- Include these fields when known: {{FIELDS}}. Leave out unknown values rather than guessing.
- Make the final message daily-note-ready: the outcome, the important decision or diagnosis, what was validated, any blocker or follow-up, and durable links.
- Never send secrets, source contents, full diffs, personal data or large command output.

### What agents send

Send these fields with every report. Only `outcome` is needed for the work to show up.

- `repo`: the repository folder name, for example `SweetNext`.
- `product`: the product the work belongs to, for example `Sweet Next`.
- `feature`: the part of the product being changed, for example `Nova Studio`.
- `work_item`: a ticket, issue or branch name, if there is one, for example `SN-214`.
- `outcome`: one plain sentence on what changed, for example `Export presets added`.
- `paths` (top-level changed folders) are sent automatically by the session hook; do not add them by hand.

### Known products/features

{{KNOWN}}

Use these exact names; if something is new, send it as is.
