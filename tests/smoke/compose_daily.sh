#!/bin/sh
set -eu

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH= cd -- "$script_dir/../.." && pwd)
cd "$repo_root"

require_command() {
  command -v "$1" >/dev/null 2>&1 || {
    printf 'required command is missing: %s\n' "$1" >&2
    exit 1
  }
}

for command_name in chown curl docker head jq mktemp sha256sum stat; do
  require_command "$command_name"
done

smoke_root=$(mktemp -d "${TMPDIR:-/tmp}/log-inbox-compose-smoke.XXXXXX")
project="log-inbox-smoke-$$"
export LOG_INBOX_SMOKE_UID="${LOG_INBOX_SMOKE_UID:-$(stat -c %u "$repo_root")}"
export LOG_INBOX_SMOKE_GID="${LOG_INBOX_SMOKE_GID:-$(stat -c %g "$repo_root")}"
export LOG_INBOX_SMOKE_DATA_DIR="$smoke_root/data"
export LOG_INBOX_SMOKE_WORKSPACE_DIR="$smoke_root/workspace"
compose="docker compose -p $project -f docker-compose.smoke.yml"
mkdir -p "$LOG_INBOX_SMOKE_DATA_DIR" "$LOG_INBOX_SMOKE_WORKSPACE_DIR/Journal" "$LOG_INBOX_SMOKE_WORKSPACE_DIR/Products"

cleanup() {
  status=$?
  trap - EXIT INT TERM
  if [ "$status" -ne 0 ]; then
    $compose logs --no-color >&2 || true
  fi
  $compose down --volumes --remove-orphans >/dev/null 2>&1 || true
  rm -rf "$smoke_root"
  exit "$status"
}
trap cleanup EXIT INT TERM

local_date=$(date -u +%F)
target="$LOG_INBOX_SMOKE_WORKSPACE_DIR/Journal/$local_date.md"
printf '%s\n' '---' 'title: Existing owner note' '---' '' 'Owner content before the managed block.' >"$target"
kb_target="$LOG_INBOX_SMOKE_WORKSPACE_DIR/Products/Smoke.md"
printf '%s\n' '---' 'title: Synthetic product reference' '---' '' 'Owner product prose must survive.' '' '<!-- log-inbox:daily:smoke-existing:begin -->' 'Existing Daily block must survive byte for byte.' '<!-- log-inbox:daily:smoke-existing:end -->' '' >"$kb_target"
kb_original_bytes=$(stat -c %s "$kb_target")
kb_original_hash=$(sha256sum "$kb_target" | awk '{print $1}')
chown -R "$LOG_INBOX_SMOKE_UID:$LOG_INBOX_SMOKE_GID" "$smoke_root"

$compose up --build --detach --wait
collector_port=$($compose port collector 8787 | awk -F: 'END {print $NF}')
daily_port=$($compose port daily 8788 | awk -F: 'END {print $NF}')
collector_url="http://127.0.0.1:$collector_port"
daily_url="http://127.0.0.1:$daily_port"
daily_headers="Host: 127.0.0.1:8788"
origin_header="Origin: http://127.0.0.1:8788"
cookie_jar="$smoke_root/cookies"

event_body=$(jq -n --arg timestamp "$(date -u +%Y-%m-%dT%H:%M:%SZ)" '{jsonrpc:"2.0",id:1,method:"tools/call",params:{name:"log_activity",arguments:{source:"smoke/compose",level:"info",timestamp:$timestamp,message:"Completed the live Compose smoke workflow.",metadata:{task_id:"compose-smoke",event_type:"complete",status:"succeeded",repo:"log-inbox",outcome:"Local preparation and reviewed Apply verified; external provider acceptance remains unverified.",tests:["live Compose smoke"]}},_meta:{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{name:"compose-smoke",version:"1.0"},"io.modelcontextprotocol/clientCapabilities":{}}}}')
curl -fsS --max-time 10 "$collector_url/mcp" \
  -H 'Authorization: Bearer smoke-ingest-key' \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -H 'MCP-Protocol-Version: 2026-07-28' \
  -H 'Mcp-Method: tools/call' \
  -H 'Mcp-Name: log_activity' \
  --data-binary "$event_body" | jq -e '.result.structuredContent.status == "stored"' >/dev/null

login=$(curl -fsS --max-time 10 "$daily_url/api/v2/auth/login" \
  -H "$daily_headers" -H "$origin_header" -H 'Content-Type: application/json' \
  -c "$cookie_jar" \
  --data-binary '{"owner_secret":"smoke-owner-secret-at-least-20-bytes"}')
csrf=$(printf '%s' "$login" | jq -er '.csrf_token')

settings=$(jq -n '{timezone:"UTC",daily_root:"Journal",daily_pattern:"{date}.md",template_path:null,link_style:"markdown"}')
preview=$(curl -fsS --max-time 10 "$daily_url/api/v2/settings/workspace/preview" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$settings")
save=$(jq -n --argjson settings "$settings" --arg digest "$(printf '%s' "$preview" | jq -er '.preview_digest')" '{settings:$settings,preview_digest:$digest,expected_profile_id:null,expected_updated_at:null}')
curl -fsS --max-time 10 -X PUT "$daily_url/api/v2/settings/workspace" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$save" >/dev/null

# Retain preference API compatibility even though the day-list UI is removed.
# History search needs no model call or Markdown write.
curl -fsS --max-time 10 -X PUT "$daily_url/api/v2/settings/dashboard" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary '{"recent_days":30}' | jq -e '.recent_days == 30' >/dev/null
curl -fsS --max-time 10 "$daily_url/api/v2/daily/overview" -H "$daily_headers" -b "$cookie_jar" \
  | jq -e '.recent_days == 30' >/dev/null
curl -fsS --max-time 10 --get "$daily_url/api/v2/history/search" --data-urlencode 'q=Compose smoke' \
  -H "$daily_headers" -b "$cookie_jar" | jq -e '.matches | any(.kind == "activity")' >/dev/null
curl -fsS --max-time 10 "$daily_url/assets/daily-history.js" -H "$daily_headers" >/dev/null

# Default source preparation must work with the configured provider unavailable.
$compose stop fake-llm >/dev/null
generate_body="$smoke_root/generate.json"
generate_status=$(curl -sS --max-time 20 -o "$generate_body" -w '%{http_code}' "$daily_url/api/v2/daily/$local_date/generate" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary '{}')
if [ "$generate_status" -lt 200 ] || [ "$generate_status" -ge 300 ]; then
  printf 'Daily generation failed with HTTP %s: ' "$generate_status" >&2
  jq -c . "$generate_body" >&2 || sed -n '1,20p' "$generate_body" >&2
  exit 1
fi
test "$generate_status" -eq 202
generation_id=$(jq -er '.attempt.id' "$generate_body")
attempt=1
while [ "$attempt" -le 30 ]; do
  day=$(curl -fsS --max-time 10 "$daily_url/api/v2/daily/$local_date" -H "$daily_headers" -b "$cookie_jar")
  generation_state=$(printf '%s' "$day" | jq -r '.generation_attempt.state')
  if [ "$generation_state" = succeeded ]; then
    test "$(printf '%s' "$day" | jq -r '.generation_attempt.id')" = "$generation_id"
    break
  fi
  if [ "$generation_state" != running ] || [ "$attempt" -eq 30 ]; then
    printf 'Daily generation did not complete: %s\n' "$generation_state" >&2
    printf '%s' "$day" | jq '.generation_attempt' >&2
    exit 1
  fi
  sleep 1
  attempt=$((attempt + 1))
done
revision_id=$(printf '%s' "$day" | jq -er '.current_revision.id')
printf '%s' "$day" | jq -e '.generation_provenance.preparation_mode == "source_based" and .generation_provenance.model == null and .revision_preparation_mode == "source_based"' >/dev/null
event_id=$(printf '%s' "$day" | jq -er '.current_snapshot.event_ids[0]')
decision=$(jq -n --arg revision "$revision_id" '{expected_revision_id:$revision,disposition:"include",related_event_id:null,reason:"Compose smoke evidence"}')
curl -fsS --max-time 10 -X PUT "$daily_url/api/v2/daily/$local_date/evidence/$event_id" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$decision" >/dev/null

# Review the exact projection after evidence choices, without touching the file.
before_review=$(sha256sum "$target")
selected=$(curl -fsS --max-time 10 "$daily_url/api/v2/daily/$local_date" -H "$daily_headers" -b "$cookie_jar")
review=$(printf '%s' "$selected" | jq -e '{expected_revision_id:.current_revision.id,expected_revision_content_hash:.current_revision.content_hash,expected_review_projection_hash:.review_projection_hash} | select(all(.[]; type == "string" and length > 0))')
for attempt_number in 1 2; do
  curl -fsS --max-time 10 "$daily_url/api/v2/daily/$local_date/review" \
    -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
    -b "$cookie_jar" --data-binary "$review" >/dev/null
done
reviewed=$(curl -fsS --max-time 10 "$daily_url/api/v2/daily/$local_date" -H "$daily_headers" -b "$cookie_jar")
printf '%s' "$reviewed" | jq -e --arg revision "$revision_id" '.reviewed_revision.revision_id == $revision and .reviewed_preview_markdown == .preview_markdown and .current_revision_reviewed and .day.review_status != "applied"' >/dev/null
test "$before_review" = "$(sha256sum "$target")"
printf 'Daily review and repeat confirmation preserved the existing note\n'

apply_preview=$(curl -fsS --max-time 10 "$daily_url/api/v2/daily/$local_date/apply-preview" -H "$daily_headers" -b "$cookie_jar")
apply=$(printf '%s' "$apply_preview" | jq '{expected_revision_id:.revision_id,expected_revision_content_hash:.revision_content_hash,expected_review_projection_hash:.review_projection_hash,destination_path:.destination_path,expected_old_block_hash:.expected_old_block_hash,intended_new_block_hash:.intended_new_block_hash,expected_target_exists:.expected_target_exists,expected_original_content_hash:.expected_original_content_hash,expected_updated_content_hash:.updated_content_hash}')
printf '%s' "$apply" | jq -e '.expected_review_projection_hash | length == 64' >/dev/null
stale_apply=$(printf '%s' "$apply" | jq '.expected_review_projection_hash = ("0" * 64)')
test "$(curl -sS --max-time 10 -o /dev/null -w '%{http_code}' "$daily_url/api/v2/daily/$local_date/apply" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$stale_apply")" = 409
test "$before_review" = "$(sha256sum "$target")"
curl -fsS --max-time 10 "$daily_url/api/v2/daily/$local_date/apply" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$apply" | jq -e '.operation.state == "finalized"' >/dev/null

grep -F 'Owner content before the managed block.' "$target" >/dev/null
grep -F 'Completed the live Compose smoke workflow.' "$target" >/dev/null
grep -F 'Local preparation and reviewed Apply verified; external provider acceptance remains unverified.' "$target" >/dev/null
grep -F 'live Compose smoke' "$target" >/dev/null
# Each visible source clause must cite exactly the event used by extraction.
printf '%s' "$day" | jq -e --arg event "$event_id" '
  .current_revision.content.workstreams[0] as $stream |
  ($stream.outcome | length == 2) and
  ($stream.validation | length == 1) and
  ($stream.outcome | any(.text | contains("Completed the live Compose smoke workflow."))) and
  ($stream.outcome | any(.text | contains("Local preparation and reviewed Apply verified; external provider acceptance remains unverified."))) and
  ($stream.validation[0].text | contains("live Compose smoke")) and
  ($stream.outcome | all(.evidence_event_ids == [$event])) and
  ($stream.validation[0].evidence_event_ids == [$event]) and
  ($stream.reported_history | any(.original_field == "outcome" and (.fact.text | contains("external provider acceptance remains unverified")))) and
  ($stream.reported_history | any(.original_field == "validation" and (.fact.text | contains("[\"live Compose smoke\"]")))) and
  ($stream.reported_history | all(.fact.evidence_event_ids == [$event] and (.fact.source_clauses | length == 1)))
' >/dev/null
test "$(grep -c 'log-inbox:daily:.*:begin' "$target")" -eq 1
# A reviewed editorial recap replaces exported technical highlights while the
# exact source reports and previous revision remain recoverable in app storage.
curl -fsS --max-time 10 "$daily_url/assets/daily-recap.js" -H "$daily_headers" >/dev/null
recap_edit=$(printf '%s' "$day" | jq --arg event "$event_id" '{expected_revision_id:.current_revision.id,content:(.current_revision.content + {recap:{summary:{text:"The local Daily workflow is working. External provider acceptance remains unverified.",evidence_event_ids:[$event]},topics:[{title:"Daily preparation",done:{text:"Local preparation and reviewed Apply verified.",evidence_event_ids:[$event]},pending:{text:"External provider acceptance remains unverified.",evidence_event_ids:[$event]}}]}})}')
curl -fsS --max-time 10 -X PUT "$daily_url/api/v2/daily/$local_date/candidate" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$recap_edit" >/dev/null
recap_day=$(curl -fsS --max-time 10 "$daily_url/api/v2/daily/$local_date" -H "$daily_headers" -b "$cookie_jar")
test "$(printf '%s' "$recap_day" | jq -c '.current_revision.content.workstreams')" = "$(printf '%s' "$day" | jq -c '.current_revision.content.workstreams')"
printf '%s' "$recap_day" | jq -e '.current_revision.origin == "structured_edit" and (.preview_markdown | contains("**Done:**")) and (.preview_markdown | contains("**Pending:**")) and (.preview_markdown | contains("**Outcome:**") | not)' >/dev/null
printf '%s' "$recap_day" | jq -e --arg revision "$revision_id" '.reviewed_revision.revision_id == $revision and .current_revision.id != $revision and (.current_revision_reviewed | not)' >/dev/null
stale_status=$(curl -sS --max-time 10 -o "$smoke_root/stale-review.json" -w '%{http_code}' "$daily_url/api/v2/daily/$local_date/review" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$review")
test "$stale_status" = 409
apply_preview=$(curl -fsS --max-time 10 "$daily_url/api/v2/daily/$local_date/apply-preview" -H "$daily_headers" -b "$cookie_jar")
apply=$(printf '%s' "$apply_preview" | jq '{expected_revision_id:.revision_id,expected_revision_content_hash:.revision_content_hash,expected_review_projection_hash:.review_projection_hash,destination_path:.destination_path,expected_old_block_hash:.expected_old_block_hash,intended_new_block_hash:.intended_new_block_hash,expected_target_exists:.expected_target_exists,expected_original_content_hash:.expected_original_content_hash,expected_updated_content_hash:.updated_content_hash}')
curl -fsS --max-time 10 "$daily_url/api/v2/daily/$local_date/apply" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$apply" | jq -e '.operation.state == "finalized"' >/dev/null
curl -fsS --max-time 10 "$daily_url/api/v2/daily/$local_date" -H "$daily_headers" -b "$cookie_jar" |
  jq -e --arg revision "$(printf '%s' "$recap_day" | jq -r '.current_revision.id')" \
    '.current_revision_reviewed and .reviewed_revision.revision_id == $revision and .reviewed_preview_markdown == .preview_markdown and .day.review_status == "applied"' >/dev/null
grep -F 'The local Daily workflow is working.' "$target" >/dev/null
grep -F '**Pending:** External provider acceptance remains unverified.' "$target" >/dev/null
grep -F 'Owner content before the managed block.' "$target" >/dev/null
if grep -F '**Outcome:**' "$target" >/dev/null; then exit 1; fi
applied_hash=$(sha256sum "$target" | awk '{print $1}')
reported_history=$(printf '%s' "$day" | jq -c '[.current_revision.content.workstreams[].reported_history]')

# KB capture/promotion is a separate owner-reviewed flow. No Daily generation is
# requested for this later synthetic producer event or its canonical write.
collection=$(jq -n '{label:"Smoke product",purpose:"Disposable canonical write verification",roots:["Products"],exclusions:[],enabled:true}')
collection_preview=$(curl -fsS --max-time 10 "$daily_url/api/v2/knowledge/collections/preview" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$collection")
collection_save=$(printf '%s' "$collection_preview" | jq '{collection,preview_digest,expected_updated_at:null}')
curl -fsS --max-time 10 "$daily_url/api/v2/knowledge/collections" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$collection_save" | jq -e '.changes_saved == true' >/dev/null
kb_event_body=$(jq -n '{source:"smoke/knowledge",level:"info",message:"Synthetic accepted plan for disposable Compose smoke",metadata:{knowledge_submission:{schema_version:1,submission_key:"compose-kb-1",plan_id:"compose-product-plan",plan_revision:"r1",product:"Log Inbox",modules:["knowledge"],title:"Synthetic canonical capture",summary:"Capture a reviewed synthetic plan without inferring implementation.",claims:[{kind:"accepted",text:"Synthetic owner accepted this plan."}],constraints:["Synthetic fixture only; no deployment claim."]}}}')
kb_event=$(curl -fsS --max-time 10 "$collector_url/v1/logs" \
  -H 'Authorization: Bearer smoke-ingest-key' -H 'Content-Type: application/json' \
  --data-binary "$kb_event_body")
kb_event_id=$(printf '%s' "$kb_event" | jq -er 'select(.status == "stored") | .id')
kb_capture=$(jq -n --arg id "$kb_event_id" '{source_event_id:$id}')
kb_candidate=$(curl -fsS --max-time 10 "$daily_url/api/v2/knowledge/candidates" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$kb_capture")
kb_candidate_id=$(printf '%s' "$kb_candidate" | jq -er '.candidate.id')
kb_candidate_hash=$(printf '%s' "$kb_candidate" | jq -er '.candidate.candidate_hash')
printf '%s' "$kb_candidate" | jq -e --arg event "$kb_event_id" '.candidate.source_event_id == $event and .candidate.review == null and .candidate.evidence_available == true and (.candidate.submission.claims | length == 1) and .candidate.submission.claims[0].kind == "accepted"' >/dev/null
kb_review=$(jq -n --arg hash "$kb_candidate_hash" '{expected_candidate_hash:$hash,disposition:"accept",reason:"Owner review of exact synthetic Compose fixture"}')
curl -fsS --max-time 10 "$daily_url/api/v2/knowledge/candidates/$kb_candidate_id/review" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$kb_review" | jq -e '.review.disposition == "accept" and .review.actor == "owner"' >/dev/null
kb_preview_body=$(jq -n --arg hash "$kb_candidate_hash" '{candidate_hash:$hash,destination_path:"Products/Smoke.md"}')
kb_preview=$(curl -fsS --max-time 10 "$daily_url/api/v2/knowledge/candidates/$kb_candidate_id/promotion/preview" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$kb_preview_body")
# An external owner edit after preview must remain intact and block stale confirm.
printf '%s\n' 'Owner edit after canonical preview.' >>"$kb_target"
kb_stale_hash=$(sha256sum "$kb_target" | awk '{print $1}')
kb_stale_id=$(printf '%s' "$kb_preview" | jq -er '.operation_id')
kb_confirm=$(printf '%s' "$kb_preview" | jq '{preview_hash}')
kb_stale_status=$(curl -sS --max-time 10 -o "$smoke_root/kb-stale.json" -w '%{http_code}' "$daily_url/api/v2/knowledge/promotions/$kb_stale_id/confirm" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$kb_confirm")
test "$kb_stale_status" = 409
test "$(sha256sum "$kb_target" | awk '{print $1}')" = "$kb_stale_hash"
curl -fsS --max-time 10 -X DELETE "$daily_url/api/v2/knowledge/promotions/$kb_stale_id" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -b "$cookie_jar" \
  | jq -e '.state == "cancelled"' >/dev/null
kb_preview=$(curl -fsS --max-time 10 "$daily_url/api/v2/knowledge/candidates/$kb_candidate_id/promotion/preview" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$kb_preview_body")
kb_operation_id=$(printf '%s' "$kb_preview" | jq -er '.operation_id')
kb_confirm=$(printf '%s' "$kb_preview" | jq '{preview_hash}')
curl -fsS --max-time 10 "$daily_url/api/v2/knowledge/promotions/$kb_operation_id/confirm" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$kb_confirm" | jq -e '.state == "finalized"' >/dev/null
test "$(head -c "$kb_original_bytes" "$kb_target" | sha256sum | awk '{print $1}')" = "$kb_original_hash"
grep -F 'Owner edit after canonical preview.' "$kb_target" >/dev/null
grep -F 'Synthetic canonical capture' "$kb_target" >/dev/null
test "$(grep -c 'log-inbox:knowledge:.*:begin' "$kb_target")" -eq 1
test "$(sha256sum "$target" | awk '{print $1}')" = "$applied_hash"
kb_applied_hash=$(sha256sum "$kb_target" | awk '{print $1}')
printf 'Compose KB capture, exact owner review, stale-target rejection and canonical preservation passed\n'

$compose restart daily >/dev/null
daily_port=$($compose port daily 8788 | awk -F: 'END {print $NF}')
daily_url="http://127.0.0.1:$daily_port"
attempt=1
while [ "$attempt" -le 30 ]; do
  if curl -fsS --max-time 2 "$daily_url/health" -H "$daily_headers" >/dev/null 2>&1; then
    break
  fi
  if [ "$attempt" -eq 30 ]; then
    printf 'Daily service did not recover after restart\n' >&2
    $compose logs --no-color daily >&2 || true
    exit 1
  fi
  sleep 1
  attempt=$((attempt + 1))
done
test "$(sha256sum "$target" | awk '{print $1}')" = "$applied_hash"
restarted_day=$(curl -fsS --max-time 10 "$daily_url/api/v2/daily/$local_date" -H "$daily_headers" -b "$cookie_jar")
printf '%s' "$restarted_day" | jq -e '.apply_status.state == "finalized" and .day.review_status == "applied" and .reviewed_revision.revision_id == .current_revision.id and .reviewed_preview_markdown == .preview_markdown' >/dev/null
printf '%s' "$restarted_day" | jq -e '.current_revision.content.recap.summary.text == "The local Daily workflow is working. External provider acceptance remains unverified."' >/dev/null
test "$(printf '%s' "$restarted_day" | jq -c '[.current_revision.content.workstreams[].reported_history]')" = "$reported_history"

# Restart preserves both immutable approval and the finalized KB journal. Repeating
# the exact confirmation is idempotent and does not create a second block or day.
curl -fsS --max-time 10 "$daily_url/api/v2/knowledge/candidates/$kb_candidate_id" \
  -H "$daily_headers" -b "$cookie_jar" | jq -e --arg hash "$kb_candidate_hash" '.candidate.candidate_hash == $hash and .candidate.review.disposition == "accept"' >/dev/null
curl -fsS --max-time 10 "$daily_url/api/v2/knowledge/promotions/$kb_operation_id" \
  -H "$daily_headers" -b "$cookie_jar" | jq -e '.state == "finalized"' >/dev/null
curl -fsS --max-time 10 "$daily_url/api/v2/knowledge/promotions/$kb_operation_id/confirm" \
  -H "$daily_headers" -H "$origin_header" -H "X-CSRF-Token: $csrf" -H 'Content-Type: application/json' \
  -b "$cookie_jar" --data-binary "$kb_confirm" | jq -e '.state == "finalized"' >/dev/null
test "$(sha256sum "$kb_target" | awk '{print $1}')" = "$kb_applied_hash"
test "$(grep -c 'log-inbox:knowledge:.*:begin' "$kb_target")" -eq 1
printf '%s' "$restarted_day" | jq -e --arg attempt "$generation_id" --arg revision "$(printf '%s' "$recap_day" | jq -er '.current_revision.id')" '.generation_attempt.id == $attempt and .current_revision.id == $revision' >/dev/null
printf 'Compose KB restart and repeated-confirm smoke passed without another Daily generation\n'

printf 'Compose Daily smoke passed for %s\n' "$local_date"
curl -fsS --max-time 10 "$daily_url/api/v2/settings/dashboard" -H "$daily_headers" -b "$cookie_jar" \
  | jq -e '.recent_days == 30' >/dev/null
curl -fsS --max-time 10 --get "$daily_url/api/v2/history/search" --data-urlencode 'q=Completed the live Compose smoke workflow' \
  -H "$daily_headers" -b "$cookie_jar" | jq -e '.matches | any(.kind == "draft")' >/dev/null
printf 'Compose navigation preferences and history search smoke passed after restart\n'
