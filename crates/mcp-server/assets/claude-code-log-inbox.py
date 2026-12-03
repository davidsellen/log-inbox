#!/usr/bin/env python3
"""Claude Code lifecycle hook -> Log Inbox ingest API (POST /v1/logs)."""
import json, os, socket, subprocess, sys, urllib.error, urllib.request
from datetime import datetime, timezone

ERR_LOG = os.path.expanduser("~/.claude/hooks/log-inbox.err")


def fail(msg):
    try:
        with open(ERR_LOG, "a") as f:
            f.write(f"{datetime.now(timezone.utc).isoformat()} {msg}\n")
    except Exception:
        pass
    sys.exit(0)  # never block the session


try:
    data = json.load(sys.stdin)
except Exception as e:
    fail(f"bad hook input: {e}")

sid = data.get("session_id")
event = data.get("hook_event_name")
events = {
    "SessionStart": ("start", "in_progress", "Claude Code session started"),
    "Stop": ("complete", "succeeded", "Claude Code turn completed"),
    "SessionEnd": ("session_end", "succeeded", "Claude Code session ended"),
}
if not sid or event not in events:
    sys.exit(0)

# Per-session sequence counter
seq_file = f"/tmp/log-inbox-{sid}.seq"
try:
    seq = int(open(seq_file).read()) + 1
except Exception:
    seq = 1
try:
    open(seq_file, "w").write(str(seq))
except Exception:
    pass

etype, status, msg = events[event]
host = os.environ.get("LOG_INBOX_HOST_ID") or socket.gethostname()
cwd = data.get("cwd") or os.getcwd()

metadata = {
    "task_id": sid,
    "session_id": sid,
    "sequence": seq,
    "event_type": etype,
    "status": status,
    "agent": data.get("agent_type") or "claude-code",
    "host": host,
    "project": os.path.basename(cwd.rstrip("/")) or cwd,
}
EXCERPT_CHARS = 400


def last_assistant_text(data):
    text = data.get("last_assistant_message")
    if isinstance(text, str) and text.strip():
        return text
    path = data.get("transcript_path")
    if not path:
        return None
    with open(os.path.expanduser(path), "rb") as f:
        f.seek(0, os.SEEK_END)
        f.seek(max(0, f.tell() - 512 * 1024))
        lines = f.read().decode("utf-8", "replace").splitlines()[1:]
    for line in reversed(lines):
        try:
            entry = json.loads(line)
        except Exception:
            continue
        if entry.get("type") == "user" and not entry.get("isMeta"):
            content = entry.get("message", {}).get("content")
            # A real user prompt (not a tool result) marks the start of this turn.
            if isinstance(content, str) or (
                isinstance(content, list)
                and any(b.get("type") == "text" for b in content if isinstance(b, dict))
            ):
                return None
        if entry.get("type") != "assistant":
            continue
        content = entry.get("message", {}).get("content")
        if isinstance(content, list):
            parts = [b.get("text", "") for b in content
                     if isinstance(b, dict) and b.get("type") == "text"]
            if any(p.strip() for p in parts):
                return "\n".join(parts)
    return None


def bounded_excerpt(text):
    import re
    text = re.sub(r"```.*?(```|$)", " ", text, flags=re.S)  # fenced code
    text = re.sub(r"`[^`\n]{40,}`", " ", text)  # long inline code
    text = re.sub(r"[#*>|]+", " ", text)  # markdown markup
    text = " ".join(text.split())
    if len(text) > EXCERPT_CHARS:
        text = text[:EXCERPT_CHARS].rsplit(" ", 1)[0].rstrip(",;:") + " …"
    return text or None


if event == "Stop":
    try:
        excerpt = bounded_excerpt(last_assistant_text(data) or "")
        if excerpt:
            msg = f"{msg}: {excerpt}"
    except Exception as e:
        try:
            with open(ERR_LOG, "a") as f:
                f.write(f"{datetime.now(timezone.utc).isoformat()} excerpt skipped: {e}\n")
        except Exception:
            pass
if event == "SessionStart" and data.get("source"):
    metadata["start_reason"] = data["source"]
if event == "SessionEnd" and data.get("reason"):
    metadata["end_reason"] = data["reason"]
try:
    toplevel = subprocess.run(
        ["git", "-C", cwd, "rev-parse", "--show-toplevel"],
        capture_output=True, text=True, timeout=2,
    ).stdout.strip()
    if toplevel:
        metadata["repo"] = os.path.basename(toplevel.rstrip("/"))
except Exception:
    pass
try:
    branch = subprocess.run(
        ["git", "-C", cwd, "rev-parse", "--abbrev-ref", "HEAD"],
        capture_output=True, text=True, timeout=2,
    ).stdout.strip()
    if branch:
        metadata["branch"] = branch
except Exception:
    pass

payload = {
    "source": f"claude-code/{host}",
    "level": "info",
    "message": msg,
    "metadata": metadata,
}

url = os.environ.get("LOG_INBOX_EVENT_URL", "http://127.0.0.1:8787/v1/logs")
headers = {"Content-Type": "application/json"}
token = os.environ.get("LOG_INBOX_API_KEY") or os.environ.get("LOG_INBOX_API_KEYS", "")
token = token.split(",")[0].strip()
if token:
    headers["Authorization"] = f"Bearer {token}"

try:
    req = urllib.request.Request(url, json.dumps(payload).encode(), headers, method="POST")
    urllib.request.urlopen(req, timeout=3).read()
except urllib.error.HTTPError as e:
    fail(f"{event} -> {url}: HTTP {e.code} {e.read()[:300]!r}")
except Exception as e:
    fail(f"{event} -> {url}: {e}")
