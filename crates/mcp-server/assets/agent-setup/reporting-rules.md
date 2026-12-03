## Log Inbox activity reporting

- For meaningful work, call the `log-inbox` MCP server's `log_activity` tool once when work starts and once when it completes, fails or becomes blocked.
- If the tool is unavailable, continue the task and mention the missed report briefly. Do not fall back to shell commands, `curl` or direct HTTP.
- Log durable milestones only: plan chosen, validation result, blocker, commit, push, deployment or a handoff-worthy summary. Never log every command or file read.
- Reuse one stable `task_id` and `session_id` per task, and increment `sequence` with each event. Identify the machine with `LOG_INBOX_HOST_ID` or its hostname.
- Start with `event_type=start`, `status=running`. Finish with `event_type=complete` and `status=succeeded`, or the matching `blocked`/`failed` values.
- Include these fields when known: {{FIELDS}}. Leave out unknown values rather than guessing.
- Make the final message daily-note-ready: the outcome, the important decision or diagnosis, what was validated, any blocker or follow-up, and durable links.
- Never send secrets, source contents, full diffs, personal data or large command output.
