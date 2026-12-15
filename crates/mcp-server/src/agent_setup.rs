//! Ready-to-copy setup steps for connecting an agent to Log Inbox.
//!
//! Steps keep `{{INGEST_URL}}` and `{{DASHBOARD_URL}}` placeholders so the
//! dashboard can fill in the address the owner chooses. Commands only ever name
//! the `LOG_INBOX_API_KEY` environment variable, never a key value.

use serde_json::{Value, json};

const REPORTING_RULES: &str = include_str!("../assets/agent-setup/reporting-rules.md");

/// Which agent a source belongs to, by the `<agent>/<host>` source convention.
fn agent_for_source(source: &str) -> &'static str {
    if source.starts_with("claude-code/") || source.starts_with("claude/") {
        "claude_code"
    } else if source.starts_with("codex/") {
        "codex"
    } else {
        "other"
    }
}

/// The reporting rules with the owner's recommended fields filled in.
///
/// `known` is the Space tree as `(product, features)`; it becomes the
/// "Known products/features" list so agents reuse the exact names.
pub fn reporting_rules(fields: &[String], known: &[(String, Vec<String>)]) -> String {
    let fields = if fields.is_empty() {
        "`repo`, `branch`, `modules`".to_owned()
    } else {
        fields
            .iter()
            .map(|field| format!("`{field}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let known_list = if known.is_empty() {
        "- None yet. Send the names as they are; they will appear in Space.".to_owned()
    } else {
        known
            .iter()
            .map(|(product, features)| {
                if features.is_empty() {
                    format!("- {product}")
                } else {
                    format!("- {product}: {}", features.join(", "))
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    REPORTING_RULES
        .replace("{{FIELDS}}", &fields)
        .replace("{{KNOWN}}", &known_list)
}

fn step(title: &str, note: &str, code: &str) -> Value {
    json!({"title": title, "note": note, "code": code})
}

/// Setup steps per agent plus when each agent last reported.
/// `last_seen` is `(source, received_at)`, newest first.
pub fn agent_connections(
    fields: &[String],
    last_seen: &[(String, String)],
    public_ingest_url: Option<&str>,
    known: &[(String, Vec<String>)],
) -> Value {
    let rules = reporting_rules(fields, known);
    let key_step = step(
        "Make the API key available",
        "Add one of the server's LOG_INBOX_API_KEYS to your shell profile (for example ~/.bashrc), then open a new terminal.",
        "export LOG_INBOX_API_KEY=\"<your Log Inbox API key>\"",
    );
    let hooks = r#"{
  "hooks": {
    "SessionStart": [{ "hooks": [{ "type": "command", "command": "~/.claude/hooks/log-inbox.py", "async": true }] }],
    "Stop": [{ "hooks": [{ "type": "command", "command": "~/.claude/hooks/log-inbox.py", "async": true }] }],
    "SessionEnd": [{ "hooks": [{ "type": "command", "command": "~/.claude/hooks/log-inbox.py", "async": true }] }]
  }
}"#;
    let claude = vec![
        key_step.clone(),
        step(
            "Register the Log Inbox tool",
            "Run once. Your shell fills in the key; Claude Code keeps it in your user configuration (~/.claude.json).",
            "claude mcp add --transport http --scope user log-inbox \\\n  {{INGEST_URL}}/mcp \\\n  --header \"Authorization: Bearer ${LOG_INBOX_API_KEY}\"",
        ),
        step(
            "Install the session hook",
            "Records each session start, each finished turn with a short excerpt of the outcome, and each session end. If Log Inbox is not at 127.0.0.1:8787, also set LOG_INBOX_EVENT_URL to {{INGEST_URL}}/v1/logs.",
            "mkdir -p ~/.claude/hooks && curl -fsSL {{DASHBOARD_URL}}/assets/claude-code-log-inbox.py \\\n  -o ~/.claude/hooks/log-inbox.py && chmod +x ~/.claude/hooks/log-inbox.py",
        ),
        step(
            "Turn the hook on in ~/.claude/settings.json",
            "Merge this into your settings; keep any hooks you already have.",
            hooks,
        ),
        step(
            "Add the reporting rules to CLAUDE.md",
            "Paste into ~/.claude/CLAUDE.md for every project, or into one project's CLAUDE.md.",
            &rules,
        ),
        step(
            "Restart Claude Code",
            "Open sessions pick up the tool and the hook after a restart. Then use Check connection.",
            "",
        ),
    ];
    let codex = vec![
        key_step,
        step(
            "Register the Log Inbox tool",
            "Run once. Codex reads the key from LOG_INBOX_API_KEY each time it starts; nothing secret is stored.",
            "codex mcp add log-inbox \\\n  --url {{INGEST_URL}}/mcp \\\n  --bearer-token-env-var LOG_INBOX_API_KEY",
        ),
        step(
            "Or add it to ~/.codex/config.toml",
            "Same result as the command above.",
            "[mcp_servers.log-inbox]\nurl = \"{{INGEST_URL}}/mcp\"\nbearer_token_env_var = \"LOG_INBOX_API_KEY\"",
        ),
        step(
            "Add the reporting rules to AGENTS.md",
            "Paste into ~/.codex/AGENTS.md for every repository, or into one repository's AGENTS.md.",
            &rules,
        ),
        step(
            "Restart Codex",
            "Existing sessions discover log_activity after a restart. Then use Check connection.",
            "",
        ),
    ];
    let other = vec![
        step(
            "Send an event over HTTP",
            "Any script or agent can post one JSON event. Read the key from the environment.",
            "curl -fsS {{INGEST_URL}}/v1/logs \\\n  -H \"Authorization: Bearer $LOG_INBOX_API_KEY\" \\\n  -H \"Content-Type: application/json\" \\\n  -d '{\"source\":\"my-agent/'\"$(hostname)\"'\",\"level\":\"info\",\n       \"message\":\"Fixed the export timeout; tests pass\",\n       \"metadata\":{\"task_id\":\"task-1\",\"sequence\":2,\n         \"event_type\":\"complete\",\"status\":\"succeeded\",\n         \"repo\":\"my-repo\",\"branch\":\"fix/export\"}}'",
        ),
        step(
            "PowerShell",
            "Build the event as a hashtable and let PowerShell serialize it.",
            "$event = @{ source = \"my-agent/$($env:COMPUTERNAME.ToLower())\"; level = \"info\"\n  message = \"Fixed the export timeout; tests pass\"\n  metadata = @{ task_id = \"task-1\"; sequence = 2; event_type = \"complete\"; status = \"succeeded\" } }\nInvoke-RestMethod -Method Post -Uri \"{{INGEST_URL}}/v1/logs\" `\n  -Headers @{ Authorization = \"Bearer $env:LOG_INBOX_API_KEY\" } `\n  -ContentType \"application/json\" -Body ($event | ConvertTo-Json -Depth 8 -Compress)",
        ),
        step(
            "Reporting rules for any agent",
            "Give these to an agent that can call MCP tools, adapted to its instructions file.",
            &rules,
        ),
    ];
    let seen = |agent: &str| {
        last_seen
            .iter()
            .find(|(source, _)| agent_for_source(source) == agent)
            .map(|(source, received_at)| json!({"source": source, "received_at": received_at}))
            .unwrap_or(Value::Null)
    };
    let mut addresses = vec![json!({"label": "This computer", "url": "http://127.0.0.1:8787"})];
    if let Some(url) = public_ingest_url
        .map(|url| url.trim().trim_end_matches('/'))
        .filter(|url| !url.is_empty() && *url != "http://127.0.0.1:8787")
    {
        addresses.push(json!({"label": "Configured public address", "url": url}));
    }
    json!({
        "addresses": addresses,
        "agents": [
            {"id": "claude_code", "label": "Claude Code", "last_seen": seen("claude_code"), "steps": claude,
             "footnote": "The hook records sessions automatically; the CLAUDE.md rules make Claude report real outcomes. Together they give the daily summary something to say."},
            {"id": "codex", "label": "Codex", "last_seen": seen("codex"), "steps": codex,
             "footnote": "Codex reports through the log_activity tool when the AGENTS.md rules ask it to."},
            {"id": "other", "label": "Other / scripts", "last_seen": seen("other"), "steps": other,
             "footnote": "An event needs at least source and message; metadata such as repo and branch groups it into workstreams."}
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_name_only_the_key_variable_and_keep_address_placeholders() {
        let seen = vec![
            ("codex/laptop".to_owned(), "2026-12-03T09:00:00Z".to_owned()),
            (
                "claude-code/fedora".to_owned(),
                "2026-12-03T08:00:00Z".to_owned(),
            ),
            (
                "claude/fedora".to_owned(),
                "2026-12-03T07:00:00Z".to_owned(),
            ),
        ];
        let value = agent_connections(
            &["repo".to_owned(), "branch".to_owned()],
            &seen,
            Some("http://10.0.2.2:8787/"),
            &[(
                "Sweet Next".to_owned(),
                vec!["Chat".to_owned(), "Nova Studio".to_owned()],
            )],
        );
        let text = value.to_string();
        assert!(text.contains("LOG_INBOX_API_KEY"));
        assert!(text.contains("{{INGEST_URL}}/mcp"));
        assert!(text.contains("{{DASHBOARD_URL}}/assets/claude-code-log-inbox.py"));
        assert!(text.contains("`repo`, `branch`"));
        assert!(!text.contains("{{FIELDS}}"));
        assert!(!text.contains("{{KNOWN}}"));
        assert!(text.contains("What agents send"));
        assert!(text.contains("Known products/features"));
        assert!(text.contains("Sweet Next: Chat, Nova Studio"));
        assert!(text.contains("Use these exact names; if something is new, send it as is."));
        let agents = value["agents"].as_array().unwrap();
        assert_eq!(agents[0]["last_seen"]["source"], "claude-code/fedora");
        assert_eq!(agents[1]["last_seen"]["source"], "codex/laptop");
        assert!(agents[2]["last_seen"].is_null());
        assert_eq!(value["addresses"][1]["url"], "http://10.0.2.2:8787");
        let local_only = agent_connections(&[], &[], Some("http://127.0.0.1:8787"), &[]);
        assert_eq!(local_only["addresses"].as_array().unwrap().len(), 1);
        assert!(
            local_only
                .to_string()
                .contains("`repo`, `branch`, `modules`")
        );
    }
}
